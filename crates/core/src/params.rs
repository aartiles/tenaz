//! Run parameters. They are pinned in `run.json` at `init` and can be
//! overridden with `--set key=value`, using the task loop's camelCase names.

use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::task::frontmatter::{Value, parse_value};

/// The default of [`RunParams::past_reasoning_tokens`].
pub const PAST_REASONING_TOKENS: u64 = 8192;

/// The output limit of a reply when the run does not set
/// [`RunParams::max_output_tokens`] (ADR 0041).
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 16_384;

/// The name of [`RunParams::max_final_cycles`] in `run.json` and `--set`.
pub const MAX_FINAL_CYCLES: &str = "maxFinalCycles";

/// Tunable parameters of a run. Defaults are the task loop's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunParams {
    /// Fresh-context review of every task diff.
    pub review: bool,
    /// The orchestrator packs spec, map, card and notes into the prompt.
    pub briefing: bool,
    /// Build attempts per task before splitting.
    pub max_attempts: u32,
    /// `T007 -> T007a -> T007aa`, then block.
    pub max_split_depth: usize,
    /// Done tasks between replan sessions (0 disables).
    pub replan_every: u32,
    /// Default turns per session (a card may override).
    pub turn_budget: u32,
    /// A session at this multiple of its turn budget is stopped (ADR 0036).
    pub turn_abort: f64,
    /// A builder or bootstrap session that still writes files at its turn
    /// stop runs on, but is stopped at this multiple of its turn budget
    /// whatever it does (ADR 0044). At or below `turnAbort` it does not
    /// run on.
    pub turn_ceiling: f64,
    /// Past its turn stop, such a session is stopped once this many turns
    /// pass without a write tool call that succeeded on a project file
    /// outside `.tenaz/` (0: at the stop, as before).
    pub turn_write_window: u32,
    /// Fraction of the context window a session should stay under.
    pub context_budget: f64,
    /// The same tool call N times in a row: steer.
    pub loop_steer: u32,
    /// The same tool call N times in a row: abort.
    pub loop_abort: u32,
    /// Window of recent calls for the repeat rule.
    pub repeat_window: usize,
    /// The same call with the same result N times in the window: steer.
    pub repeat_steer: u32,
    /// The same call with the same result N times in the window: abort.
    pub repeat_abort: u32,
    /// Turns without a file change: steer.
    pub idle_steer: u32,
    /// Turns without a file change: abort.
    pub idle_abort: u32,
    /// Provider errors in one session: abort.
    pub provider_error_abort: u32,
    /// Sessions ended by engine errors are retried, uncounted, this many times.
    pub engine_retries: u32,
    /// First backoff; doubles per retry up to 15 minutes.
    pub engine_retry_base_sec: u64,
    /// When the engine reports its maximum context, later sessions are steered at this fraction of it.
    /// A held peak lifts the cap when this fraction of it is over the cap (ADR 0043).
    pub capacity_headroom: f64,
    /// A reported maximum below this is memory starvation: wait instead of shrinking the budget.
    pub context_floor: u64,
    /// Reruns after the context budget was lowered, before blocking.
    pub capacity_retries: u32,
    /// Seconds to wait before each of those reruns, while the engine frees
    /// the memory the failed request held (0 reruns at once).
    pub capacity_retry_wait_sec: u64,
    /// Sessions in a row held at a lowered context budget without a memory
    /// failure before it is raised halfway toward the largest model's
    /// budget; doubles after each raise that fails, up to four times as
    /// many. Held at the ceiling a failed raise set for two of those waits
    /// in a row (8 to 32 sessions by default), it is raised past it. 0
    /// keeps it lowered.
    pub capacity_recover_sessions: u32,
    /// The most seconds one session waits, in all, for a subscription
    /// agent's usage limit to reset before it is rerun (ADR 0054). A reset
    /// further off blocks the run. With none given, the session is tried
    /// again every `quota::PROBE_SEC` until its waits reach this. 0 always
    /// blocks.
    pub quota_wait_max_sec: u64,
    /// A single tool result above this (about 4 characters per token) gets a steer.
    pub big_output_tokens: usize,
    /// A session past this multiple of its context budget is stopped.
    pub context_abort: f64,
    /// Stopped sessions are continued by a fresh session, uncounted, this many times.
    pub context_continuations: u32,
    /// A session is steered to wrap up once, at the pace its context has
    /// grown so far, it would reach the stop within this many turns
    /// (0: steer only at the budget).
    pub context_steer_turns: u32,
    /// An attempt that used up its context continuations and still fails
    /// `verify` is split at once, when the split depth allows, instead of
    /// being retried against the same budget.
    pub context_split: bool,
    /// A builder's briefing shows only the spec requirements its card
    /// requires (the whole spec when the card names none the spec has).
    pub cited_spec: bool,
    /// Wall-clock limit of one session.
    pub session_minutes: u64,
    /// Time limit of one tool call. Past it the turn is stopped and the
    /// session told why; the second time ends the session. 0 turns it off.
    pub tool_minutes: u64,
    /// Time limit of one `verify` run.
    pub verify_timeout_sec: u64,
    /// The most a heavy job a builder declares may ask for (ADR 0010);
    /// 0 turns jobs off.
    pub job_minutes: u64,
    /// Job files one attempt may have, valid or not; one past them is
    /// removed unread and the attempt is judged.
    pub jobs_per_attempt: u32,
    /// Bootstrap sessions per step before the run blocks.
    pub max_bootstrap_attempts: u32,
    /// Final review cycles before the run completes with gaps.
    pub max_final_cycles: u32,
    /// A review diff larger than this is clipped, whatever the reviewer's
    /// budget.
    pub diff_limit_bytes: usize,
    /// The share of the reviewer's context budget its diff may take, at 3
    /// bytes per token, under `diffLimitBytes` (ADR 0012). 0 shows only
    /// the diff's stat.
    pub diff_share: f64,
    /// The `verify` summary shown to a model is clipped to this.
    pub verify_clip_bytes: usize,
    /// Handover notes are clipped to this.
    pub note_clip_bytes: usize,
    /// The repository map is clipped to this.
    pub map_clip_bytes: usize,
    /// A list of changed files (a diff's stat) is clipped to this.
    pub stat_clip_bytes: usize,
    /// Tokens the harness adds to a session's first request, its system
    /// prompt and tool schemas: a prompt must fit its budget with them.
    /// fx added about 6750 in the Digger 3D run (ADR 0012).
    pub harness_reserve_tokens: u64,
    /// Memory sampling period (0 disables).
    pub memory_sample_sec: u64,
    /// Desktop notifications when a run starts, waits on the engine, blocks, ends or crashes.
    pub notify: bool,
    /// The project had code before the run: `verify` is `.tenaz/verify`, a
    /// wrapper around the project's own tests, and the plan fits the change.
    /// Left unset, `init` sets it from whether the repository has commits.
    pub existing_project: Option<bool>,
    /// Let the coding agent also load the skills it finds by itself (its own
    /// skill folders, and with fx those of the folders above the project;
    /// `OpenCode` and Qwen Code run in a `HOME` of their own, so for them
    /// that is the project's skills).
    /// Off, Pi, `OpenCode` and Qwen Code see only the skills pinned with
    /// `init --skill`, if any, and fx's prompt lists no others, though fx
    /// 0.0.14 can still find and load them (see "Known gaps" in
    /// docs/COMPATIBILITY.md).
    pub agent_skills: bool,
    /// The engine proxy parses back tool-call arguments the engine sent as
    /// JSON text where the tool's schema accepts only an object, and logs
    /// each repair in `tool-repairs.jsonl` in the private folder.
    pub repair_tool_args: bool,
    /// The engine proxy sends the reasoning of every earlier assistant
    /// message. Off, it removes it as `past_reasoning_tokens` says
    /// (ADRs 0023, 0028).
    pub keep_past_reasoning: bool,
    /// The earlier reasoning the engine proxy keeps, in rough tokens (4
    /// bytes each): once more than this is kept before the newest
    /// assistant message, all of it goes in one step, so the engine's
    /// prefix cache breaks once per step rather than every turn
    /// (ADR 0028). 0 removes it every turn. Unused while
    /// `keep_past_reasoning` is on.
    pub past_reasoning_tokens: u64,
    /// Run the coding agent and `verify` in an OS sandbox (Seatbelt on macOS,
    /// Landlock on Linux): they can write only to the project, its git
    /// directory, the temporary directories, on macOS the per-user cache,
    /// and `sandboxAllowWrite`, and never to the git hooks and config or
    /// `.tenaz/run.json`.
    pub sandbox: bool,
    /// More directories a sandboxed run may write to, comma-separated
    /// (`~` is the home directory); the ones that do not exist are skipped.
    pub sandbox_allow_write: String,
    /// Directories a sandboxed run may not read, comma-separated.
    pub sandbox_deny_read: String,
    /// The sampling temperature the engine proxy puts in requests that
    /// carry none (fx sends none). Unset, the engine's own default applies,
    /// which differs between engines (0.8 in mlx-serve's app, for example).
    pub temperature: Option<f64>,
    /// The most tokens one reply may have, reasoning included, for every
    /// role and harness: the harness is configured with it and the engine
    /// proxy puts it in requests that carry no limit (ADR 0041). Unset,
    /// it is 16,384, and Pi keeps a `maxTokens` of the user's own Pi
    /// `models.json`. 0 is refused, in `--set` and in `run.json` alike.
    pub max_output_tokens: Option<NonZeroU64>,
}

impl Default for RunParams {
    fn default() -> Self {
        Self {
            review: true,
            briefing: true,
            max_attempts: 3,
            max_split_depth: 2,
            replan_every: 5,
            turn_budget: 40,
            turn_abort: 1.5,
            turn_ceiling: 2.0,
            turn_write_window: 5,
            context_budget: 0.65,
            loop_steer: 3,
            loop_abort: 5,
            repeat_window: 12,
            repeat_steer: 4,
            repeat_abort: 6,
            idle_steer: 12,
            idle_abort: 20,
            provider_error_abort: 3,
            engine_retries: 6,
            engine_retry_base_sec: 60,
            capacity_headroom: 0.8,
            context_floor: 32768,
            capacity_retries: 4,
            capacity_retry_wait_sec: 10,
            capacity_recover_sessions: 4,
            quota_wait_max_sec: 21_600,
            big_output_tokens: 8000,
            context_abort: 1.3,
            context_continuations: 3,
            context_steer_turns: 10,
            context_split: true,
            cited_spec: true,
            session_minutes: 90,
            tool_minutes: 10,
            verify_timeout_sec: 120,
            job_minutes: 60,
            jobs_per_attempt: 3,
            max_bootstrap_attempts: 3,
            max_final_cycles: 2,
            diff_limit_bytes: 40000,
            diff_share: 0.25,
            verify_clip_bytes: 4000,
            note_clip_bytes: 1500,
            map_clip_bytes: 8000,
            stat_clip_bytes: 8000,
            harness_reserve_tokens: 8192,
            memory_sample_sec: 30,
            notify: true,
            existing_project: None,
            temperature: None,
            agent_skills: false,
            repair_tool_args: true,
            keep_past_reasoning: false,
            past_reasoning_tokens: PAST_REASONING_TOKENS,
            sandbox: false,
            sandbox_allow_write: "~/.cargo/registry,~/.cargo/git,~/.npm,~/.cache,~/Library/Caches"
                .to_owned(),
            sandbox_deny_read: "~/.ssh,~/.aws,~/.gnupg".to_owned(),
            max_output_tokens: None,
        }
    }
}

/// An integral `f64` as `i64`, saturating at the ends of the range.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the cast saturates at the ends of the range, which is what this wants"
)]
fn integral(n: f64) -> i64 {
    n as i64
}

/// `budget` times `factor`, rounded up. The small offset drops float
/// error, so 50 turns at 1.1 are 55, not 56 (50 * 1.1 is
/// 55.000000000000007).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is whole after ceil, and the cast saturates: a negative product is 0 and one past u32::MAX is u32::MAX"
)]
fn turns_times(budget: u32, factor: f64) -> u32 {
    (f64::from(budget) * factor - 1e-9).ceil() as u32
}

/// A rejected `--set key=value`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParamError {
    #[error("unknown parameter {0}; known: {1}")]
    Unknown(String, String),
    #[error("parameter {key} does not accept {value}: {reason}")]
    BadValue {
        key: String,
        value: String,
        reason: String,
    },
    #[error("expected key=value, got {0}")]
    Syntax(String),
}

impl RunParams {
    /// The turn at which a session with `budget` turns is stopped:
    /// `turnAbort` times the budget, rounded up.
    pub fn turn_stop(&self, budget: u32) -> u32 {
        turns_times(budget, self.turn_abort)
    }

    /// The turn at which a session with `budget` turns that still writes
    /// files is stopped at the latest: `turnCeiling` times the budget,
    /// rounded up. `None` when no session runs past [`Self::turn_stop`]:
    /// `turnWriteWindow` is 0 or the ceiling is not past the stop.
    pub fn turn_extension(&self, budget: u32) -> Option<u32> {
        let ceiling = turns_times(budget, self.turn_ceiling);
        (self.turn_write_window > 0 && ceiling > self.turn_stop(budget)).then_some(ceiling)
    }

    /// The earlier reasoning the engine proxy keeps, in rough tokens, or
    /// `None` when it keeps all of it (`keepPastReasoning`, ADR 0028).
    pub fn past_reasoning_budget(&self) -> Option<u64> {
        (!self.keep_past_reasoning).then_some(self.past_reasoning_tokens)
    }

    /// The output limit of one reply: `maxOutputTokens`, or 16,384 when
    /// the run does not set it.
    pub fn output_limit(&self) -> u64 {
        self.max_output_tokens
            .map_or(DEFAULT_MAX_OUTPUT_TOKENS, NonZeroU64::get)
    }

    /// The `capacityHeadroom` share of `tokens`: what a lowering keeps of
    /// the engine's figure, and the share of a held peak that must pass the
    /// cap to lift it (ADR 0043).
    pub fn headroom_share(&self, tokens: u64) -> u64 {
        share_of(tokens, self.capacity_headroom)
    }

    /// The context budget of a session on a model with `context_window`
    /// tokens: `contextBudget` of it, in whole tokens, before any cap.
    pub fn budget_tokens(&self, context_window: u64) -> u64 {
        share_of(context_window, self.context_budget)
    }

    /// Builders may declare heavy jobs (ADR 0010): `jobMinutes` is not 0.
    pub fn jobs_on(&self) -> bool {
        self.job_minutes > 0
    }

    /// The pause before a rerun after the context budget was lowered.
    pub fn capacity_retry_wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.capacity_retry_wait_sec)
    }

    /// Where the `verify` executable is, relative to the project root.
    pub fn verify_path(&self) -> &'static str {
        if self.existing_project == Some(true) {
            ".tenaz/verify"
        } else {
            "verify"
        }
    }

    /// The parameter names, in declaration order.
    pub fn names() -> Vec<String> {
        match serde_json::to_value(Self::default()) {
            Ok(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// Applies one `key=value` override, parsed like a card value, and
    /// gives back the key it set.
    pub fn apply_override<'a>(&mut self, pair: &'a str) -> Result<&'a str, ParamError> {
        let (key, raw) = pair
            .split_once('=')
            .ok_or_else(|| ParamError::Syntax(pair.to_owned()))?;
        self.set(key, raw)?;
        Ok(key)
    }

    /// Sets one parameter from its textual value.
    pub fn set(&mut self, key: &str, raw: &str) -> Result<(), ParamError> {
        let Ok(serde_json::Value::Object(mut map)) = serde_json::to_value(&*self) else {
            return Err(ParamError::Syntax(key.to_owned()));
        };
        if !map.contains_key(key) {
            return Err(ParamError::Unknown(
                key.to_owned(),
                Self::names().join(", "),
            ));
        }
        let value = match parse_value(raw) {
            Value::Number(n) if n.fract() == 0.0 => serde_json::json!(integral(n)),
            Value::Number(n) => serde_json::json!(n),
            Value::Bool(b) => serde_json::json!(b),
            Value::Text(s) => serde_json::json!(s),
            Value::List(_) | Value::Map(_) => {
                return Err(ParamError::BadValue {
                    key: key.to_owned(),
                    value: raw.to_owned(),
                    reason: "a parameter is a number, a boolean or a string".to_owned(),
                });
            }
        };
        map.insert(key.to_owned(), value);
        let updated: Self =
            serde_json::from_value(serde_json::Value::Object(map)).map_err(|error| {
                ParamError::BadValue {
                    key: key.to_owned(),
                    value: raw.to_owned(),
                    reason: error.to_string(),
                }
            })?;
        *self = updated;
        Ok(())
    }
}

/// `fraction` of `tokens`, in whole tokens.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a token count times a fraction from 0 to 1 is far below 2^53 and floors to a u64 of 0 or more"
)]
fn share_of(tokens: u64, fraction: f64) -> u64 {
    (tokens as f64 * fraction).floor() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_final_cycles_is_the_name_of_its_parameter() {
        let mut params = RunParams::default();
        params.set(MAX_FINAL_CYCLES, "4").unwrap();
        assert_eq!(params.max_final_cycles, 4);
    }

    #[test]
    fn defaults_are_the_documented_ones() {
        let p = RunParams::default();
        assert_eq!(p.max_attempts, 3);
        assert_eq!(p.context_floor, 32768);
        assert!((p.context_abort - 1.3).abs() < f64::EPSILON);
        assert!((p.turn_abort - 1.5).abs() < f64::EPSILON);
        assert!((p.turn_ceiling - 2.0).abs() < f64::EPSILON);
        assert_eq!(p.turn_write_window, 5);
        assert!(p.notify);
    }

    /// A run.json from before `turnCeiling` loads with its default, so a
    /// resumed run lets a writing builder run on (ADR 0044).
    #[test]
    fn params_pinned_before_turn_ceiling_load_with_its_defaults() {
        let p: RunParams = serde_json::from_str(r#"{"turnAbort": 1.5}"#).unwrap();
        assert_eq!(p.turn_extension(40), Some(80));
        assert_eq!(p.turn_write_window, 5);
    }

    /// A ceiling at or before the stop, or a window of 0, lets no session
    /// run on.
    #[test]
    fn the_turn_extension_is_past_the_stop_or_none() {
        let mut p = RunParams::default();
        p.apply_override("turnCeiling=2.5").unwrap();
        assert_eq!(p.turn_extension(40), Some(100));
        p.apply_override("turnCeiling=1.5").unwrap();
        assert_eq!((p.turn_stop(40), p.turn_extension(40)), (60, None));
        p.apply_override("turnCeiling=1.2").unwrap();
        assert_eq!(p.turn_extension(40), None);
        p.apply_override("turnCeiling=2.0").unwrap();
        p.apply_override("turnWriteWindow=0").unwrap();
        assert_eq!(p.turn_extension(40), None);
    }

    /// A run.json from before `diffShare` and `harnessReserveTokens` loads
    /// with their defaults.
    #[test]
    fn params_pinned_before_adr_0012_load_with_its_defaults() {
        let p: RunParams = serde_json::from_str(r#"{"diffLimitBytes": 30000}"#).unwrap();
        assert_eq!(p.diff_limit_bytes, 30000);
        assert!((p.diff_share - 0.25).abs() < f64::EPSILON);
        assert_eq!(p.harness_reserve_tokens, 8192);
    }

    /// A run.json from before `turnAbort` loads with its default, so a
    /// resumed run stops sessions where it did.
    #[test]
    fn params_pinned_before_turn_abort_load_with_its_default() {
        let p: RunParams = serde_json::from_str(r#"{"turnBudget": 30}"#).unwrap();
        assert_eq!(p.turn_budget, 30);
        assert!((p.turn_abort - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn an_integral_turn_abort_override_loads_as_a_float() {
        let mut p = RunParams::default();
        p.apply_override("turnAbort=2").unwrap();
        assert!((p.turn_abort - 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn overrides_use_camel_case_keys() {
        let mut p = RunParams::default();
        p.apply_override("replanEvery=2").unwrap();
        p.apply_override("notify=false").unwrap();
        p.apply_override("contextBudget=0.5").unwrap();
        assert_eq!(p.replan_every, 2);
        assert!(!p.notify);
        assert!((p.context_budget - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn a_run_can_pin_its_temperature() {
        let mut p = RunParams::default();
        assert_eq!(p.temperature, None);
        p.apply_override("temperature=0").unwrap();
        assert_eq!(p.temperature, Some(0.0));
        p.apply_override("temperature=0.6").unwrap();
        assert_eq!(p.temperature, Some(0.6));
    }

    #[test]
    fn a_run_can_set_the_output_limit_of_a_reply() {
        let mut p = RunParams::default();
        assert_eq!(p.max_output_tokens, None);
        assert_eq!(p.output_limit(), 16_384);
        p.apply_override("maxOutputTokens=65536").unwrap();
        assert_eq!(p.max_output_tokens, NonZeroU64::new(65_536));
        assert_eq!(p.output_limit(), 65_536);
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["maxOutputTokens"], 65_536);
    }

    /// A run.json from before `maxOutputTokens` loads without it, so a
    /// resumed run keeps the limit it had.
    #[test]
    fn params_pinned_before_max_output_tokens_load_without_it() {
        let p: RunParams = serde_json::from_str("{}").unwrap();
        assert_eq!(p.max_output_tokens, None);
    }

    /// An output limit of 0 is refused, from `--set` and from run.json.
    #[test]
    fn an_output_limit_of_0_is_refused() {
        let mut p = RunParams::default();
        let error = p.apply_override("maxOutputTokens=0").unwrap_err();
        assert!(
            matches!(&error, ParamError::BadValue { key, .. } if key == "maxOutputTokens"),
            "{error}"
        );
        assert_eq!(p, RunParams::default());
        let pinned = serde_json::from_str::<RunParams>(r#"{"maxOutputTokens": 0}"#);
        assert!(pinned.is_err());
    }

    #[test]
    fn the_proxy_keeps_8192_tokens_of_past_reasoning_by_default() {
        assert_eq!(RunParams::default().past_reasoning_budget(), Some(8192));
    }

    #[test]
    fn a_run_can_remove_past_reasoning_every_turn() {
        let mut p = RunParams::default();
        p.apply_override("pastReasoningTokens=0").unwrap();
        assert_eq!(p.past_reasoning_budget(), Some(0));
    }

    #[test]
    fn keeping_past_reasoning_overrides_the_budget() {
        let mut p = RunParams::default();
        p.apply_override("pastReasoningTokens=100").unwrap();
        p.apply_override("keepPastReasoning=true").unwrap();
        assert_eq!(p.past_reasoning_budget(), None);
    }

    #[test]
    fn an_override_gives_back_the_key_it_set() {
        let mut p = RunParams::default();
        assert_eq!(p.apply_override("maxAttempts=5"), Ok("maxAttempts"));
    }

    #[test]
    fn unknown_key_lists_the_known_ones() {
        let mut p = RunParams::default();
        let error = p.apply_override("nope=1").unwrap_err();
        assert!(
            matches!(error, ParamError::Unknown(ref k, ref known) if k == "nope" && known.contains("maxAttempts"))
        );
    }

    #[test]
    fn wrong_type_is_rejected() {
        let mut p = RunParams::default();
        assert!(matches!(
            p.apply_override("maxAttempts=soon"),
            Err(ParamError::BadValue { .. })
        ));
        assert!(matches!(
            p.apply_override("maxAttempts"),
            Err(ParamError::Syntax(_))
        ));
        assert_eq!(p, RunParams::default());
    }

    #[test]
    fn an_existing_project_keeps_verify_under_tenaz() {
        let mut p = RunParams::default();
        assert_eq!(p.existing_project, None);
        assert_eq!(p.verify_path(), "verify");
        p.apply_override("existingProject=true").unwrap();
        assert_eq!(p.verify_path(), ".tenaz/verify");
        p.apply_override("existingProject=false").unwrap();
        assert_eq!(p.verify_path(), "verify");
    }

    #[test]
    fn the_sandbox_is_off_unless_asked_for() {
        let mut p = RunParams::default();
        assert!(!p.sandbox);
        p.apply_override("sandbox=true").unwrap();
        p.apply_override("sandboxAllowWrite=~/.m2,/opt/cache")
            .unwrap();
        assert!(p.sandbox);
        assert_eq!(p.sandbox_allow_write, "~/.m2,/opt/cache");
    }

    #[test]
    fn serializes_with_task_loop_names() {
        let json = serde_json::to_value(RunParams::default()).unwrap();
        assert_eq!(json["engineRetryBaseSec"], 60);
        assert_eq!(json["capacityRetryWaitSec"], 10);
        assert_eq!(json["quotaWaitMaxSec"], 21_600);
        assert_eq!(json["bigOutputTokens"], 8000);
    }
}
