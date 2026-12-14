//! `run.json` (the ledger: where the run is) and `journal.jsonl` (append-only
//! facts, one JSON object per line). Field names are kept stable so
//! scripts that read them (`jq` over the journal) keep working.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::metrics::EngineSummary;
use crate::params::RunParams;
use crate::role::Role;
use crate::session::{StopReason, Usage, WatchdogEvent};
use crate::spec::Coverage;
use crate::task::TaskId;

mod budget;
mod config;
mod current;
pub use budget::CapRaise;
pub use config::{ModelConfig, ServedBy};
pub use current::{AttemptJobs, CurrentTask, EarlierReview, StoppedAttempt, VerifyFailure};

/// Where the run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Phase {
    Bootstrap,
    Loop,
    Final,
    Complete,
    CompleteWithGaps,
    Blocked,
}

impl Phase {
    /// The run can continue from this phase.
    pub fn is_running(self) -> bool {
        matches!(self, Phase::Bootstrap | Phase::Loop | Phase::Final)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Bootstrap => "BOOTSTRAP",
            Phase::Loop => "LOOP",
            Phase::Final => "FINAL",
            Phase::Complete => "COMPLETE",
            Phase::CompleteWithGaps => "COMPLETE_WITH_GAPS",
            Phase::Blocked => "BLOCKED",
        }
    }
}

/// The bootstrap's step (ADR 0003): one session writes each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BootstrapStep {
    /// `.tenaz/spec.md` and `.tenaz/map.md`.
    #[default]
    Spec,
    /// A minimal `verify` and the bootstrap notes.
    Verify,
    /// The task cards.
    Tasks,
}

impl BootstrapStep {
    pub const COUNT: u32 = 3;

    /// 1, 2 or 3; the role prompt's `## Step N` section.
    pub fn number(self) -> u32 {
        match self {
            BootstrapStep::Spec => 1,
            BootstrapStep::Verify => 2,
            BootstrapStep::Tasks => 3,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            BootstrapStep::Spec => "spec and map",
            BootstrapStep::Verify => "verify",
            BootstrapStep::Tasks => "task cards",
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            BootstrapStep::Spec => Some(BootstrapStep::Verify),
            BootstrapStep::Verify => Some(BootstrapStep::Tasks),
            BootstrapStep::Tasks => None,
        }
    }
}

impl std::fmt::Display for BootstrapStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} of {} ({})", self.number(), Self::COUNT, self.title())
    }
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The agent harness a run is pinned to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HarnessKind {
    /// fx over ACP.
    Fx,
    /// Pi in RPC mode.
    Pi,
    /// `OpenCode` over ACP.
    OpenCode,
    /// Qwen Code over ACP.
    Qwen,
    /// `DeepSeek` Harness (`dsh`) over ACP.
    Dsh,
    /// Any other ACP agent: the user's command (`--acp-bin`, `--acp-args`).
    Acp,
    /// The scripted harness, which needs no agent and no engine.
    Fake,
    /// `OpenAI`'s Codex CLI over its ACP adapter, signed in by the user to
    /// their subscription: a role's harness only (ADR 0054).
    Codex,
}

impl HarnessKind {
    /// The real coding agents, in the order the setup wizard offers them.
    /// Not dsh: another program is called `dsh` too (a distributed shell),
    /// so a `dsh` on PATH is not taken for it.
    pub const AGENTS: [Self; 4] = [Self::Fx, Self::Pi, Self::OpenCode, Self::Qwen];

    /// Every kind: the names an unknown `--harness-for` value is told of,
    /// in this order. Parsing does not use it.
    pub const ALL: [Self; 8] = [
        Self::Fx,
        Self::Pi,
        Self::OpenCode,
        Self::Qwen,
        Self::Dsh,
        Self::Acp,
        Self::Fake,
        Self::Codex,
    ];

    /// Whether the agent talks to its vendor's own backend with the
    /// user's sign-in to a subscription (ADR 0054): it runs one role, never
    /// a whole run, and the proxy sees none of its requests, so its
    /// sessions are unmetered. Such a kind must be an ACP agent built by
    /// `tenaz_acp::agent::harness`, which runs it unmetered too.
    pub fn is_subscription(self) -> bool {
        match self {
            Self::Codex => true,
            Self::Fx
            | Self::Pi
            | Self::OpenCode
            | Self::Qwen
            | Self::Dsh
            | Self::Acp
            | Self::Fake => false,
        }
    }

    /// Whether the agent is given the user's own MCP servers (ADR 0032):
    /// Pi runs with `--no-mcp` and dsh is given no MCP server.
    pub fn takes_mcp_servers(self) -> bool {
        match self {
            Self::Pi | Self::Dsh => false,
            Self::Fx | Self::OpenCode | Self::Qwen | Self::Acp | Self::Fake | Self::Codex => true,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fx => "fx",
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
            Self::Qwen => "qwen",
            Self::Dsh => "dsh",
            Self::Acp => "acp",
            Self::Fake => "fake",
            Self::Codex => "codex",
        }
    }
}

/// The kind `as_str` names.
impl std::str::FromStr for HarnessKind {
    type Err = ();

    /// The kind `name` names in `run.json`, read as serde reads it, so
    /// every kind is known without a list to keep.
    fn from_str(name: &str) -> Result<Self, ()> {
        use serde::de::IntoDeserializer as _;
        let name: serde::de::value::StrDeserializer<'_, serde::de::value::Error> =
            name.into_deserializer();
        Self::deserialize(name).map_err(|_| ())
    }
}

impl fmt::Display for HarnessKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The API Tenaz loads and unloads the model through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineApi {
    /// The engine loads and unloads models over HTTP (`/v1/load-model` and
    /// `/v1/unload-model`), as Sushi and mlx-serve do. `sushi`, its first
    /// name, is still read.
    #[default]
    #[serde(rename = "load-api", alias = "sushi")]
    LoadApi,
    /// Any OpenAI-compatible engine, started and stopped by commands.
    Generic,
}

/// How `run` starts the engine, the harness and the media tools. Pinned at
/// `init` so that `run` needs no flags; a flag given to `run` replaces the
/// pinned value and is saved. A `run.json` written before this existed
/// reads as the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Launch {
    pub engine: EngineApi,
    /// Generic engine: the command line that starts it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_start: Option<String>,
    /// Generic engine: the command line that stops it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_stop: Option<String>,
    /// Talk to the engine directly instead of through the proxy.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_proxy: bool,
    /// The harness executable (`fx`, `pi` or a path); `None` is the
    /// harness's own name on `PATH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness_bin: Option<String>,
    /// Arguments that put fx in ACP mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fx_args: Option<Vec<String>>,
    /// Arguments that put the generic agent (`--harness acp`) in ACP mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_args: Option<Vec<String>>,
    /// The executables of the harnesses that run a role instead of the
    /// run's (ADR 0054), by kind; a kind missing here is its default
    /// program on `PATH` (for Codex, `codex-acp`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_bins: BTreeMap<HarnessKind, String>,
    /// `ComfyUI` base URL; enables the image tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comfyui: Option<String>,
    /// Image workflows by name: absolute paths to API-format workflow files.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub workflows: BTreeMap<String, String>,
    /// Base URL of an `OpenAI` Images API (`.../v1`); enables the image tool
    /// instead of `ComfyUI`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images_url: Option<String>,
    /// The image model to ask that API for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_model: Option<String>,
    /// Base URL of an image-to-3D API (`.../v1`, `POST /3d/generations`);
    /// enables the 3D tool (ADR 0020).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meshes_url: Option<String>,
    /// The 3D model to ask that API for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_model: Option<String>,
    /// Media job time limit, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_timeout_sec: Option<u64>,
    /// The user's own MCP servers by name, offered to the agent next to
    /// the media tools (ADR 0032).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: BTreeMap<String, String>,
    /// Keep one of the run's models loaded at a time and swap them before
    /// each session (ADR 0015).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub swap_models: bool,
}

/// Why a run on `engine` cannot `swap` its models (ADR 0015), when its
/// engine serves a role with its own model (`engine_role_models`) or does
/// not; `None` when it can, or does not ask to. A role on another endpoint
/// (ADR 0049) gives the engine no model to swap.
pub fn swap_refusal(
    engine: EngineApi,
    swap: bool,
    engine_role_models: bool,
) -> Option<&'static str> {
    if !swap {
        None
    } else if !engine_role_models {
        Some(
            "--swap-models needs a --model-for map for a role the engine serves, set at tenaz init: a run with one model on its engine has nothing to swap",
        )
    } else if engine == EngineApi::Generic {
        Some(
            "--swap-models needs --engine load-api: a generic engine starts and stops all its models together",
        )
    } else {
        None
    }
}

/// The engine preflight (a session that finishes, reasoning, prefix cache, a
/// tool call, vision).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preflight {
    pub at: String,
    pub ok: bool,
    pub settled: bool,
    pub reasoning: bool,
    pub cache: bool,
    /// Whether the engine's usage named its cached tokens at all; `None`
    /// without the engine proxy, when it saw no usage, and in preflights
    /// from before this check.
    /// An engine that does not report them passes with `cache` false: it
    /// may cache all the same (ADR 0007).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_reported: Option<bool>,
    /// The model ran a shell command through the harness's tool and
    /// reported its output; `None` in preflights from before this check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_answer: Option<String>,
    pub reasoning_chars: usize,
    pub second_turn_cache_read: u64,
    pub duration_ms: u64,
    pub engine_metrics: bool,
    pub engine: Option<EngineSummary>,
    /// What the engine answered to each preflight request it failed, as
    /// the harness reported it (fx: the status and message the engine
    /// proxy saw).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub engine_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted_weak: bool,
}

/// What the preflight's cache check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheCheck {
    /// The second answer read cached tokens.
    Reused,
    /// It read none, and the engine reports them (or nobody saw whether
    /// it does).
    NotReused,
    /// It read none, and the engine does not report them: unknown.
    NotReported,
}

impl CacheCheck {
    /// Only a cache that is reported and not reused fails (ADR 0007).
    pub fn passes(self) -> bool {
        self != CacheCheck::NotReused
    }
}

impl std::fmt::Display for CacheCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CacheCheck::Reused => "true",
            CacheCheck::NotReused => "false",
            CacheCheck::NotReported => "not reported",
        })
    }
}

impl Preflight {
    pub fn cache_check(&self) -> CacheCheck {
        match (self.cache, self.cache_reported) {
            (true, _) => CacheCheck::Reused,
            (false, Some(false)) => CacheCheck::NotReported,
            (false, _) => CacheCheck::NotReused,
        }
    }
}

/// A skill copied read-only into `.tenaz/skills/` and hashed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPin {
    pub name: String,
    pub source: String,
    pub sha256: String,
    pub files: usize,
}

/// The session running right now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inflight {
    pub label: String,
    pub role: Role,
    pub task: Option<TaskId>,
    pub started_at: String,
}

/// Where a run on an existing repository started, so `finish` can put the
/// result on top of it. Absent for new projects and for runs made before
/// it was recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The working tree `init` was pointed at.
    pub repo: String,
    /// The branch checked out there; `None` when HEAD was detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// The commit the run started from.
    pub base_commit: String,
    /// The branch the run commits to; `None` on a detached HEAD in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The worktree the run works in; `None` with `--in-place`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The commit `init` made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_commit: Option<String>,
}

/// `run.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    pub schema_version: u32,
    pub created_at: String,
    pub brief_sha256: String,
    pub templates_sha256: String,
    pub runner_version: String,
    pub config: ModelConfig,
    #[serde(default)]
    pub launch: Launch,
    pub params: RunParams,
    #[serde(default)]
    pub skills: Vec<SkillPin>,
    pub phase: Phase,
    pub session_seq: u32,
    /// The bootstrap step in progress; attempts count per step.
    #[serde(default)]
    pub bootstrap_step: BootstrapStep,
    pub bootstrap_attempts: u32,
    /// Bootstrap attempts in which every tool call the model made failed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bootstrap_tool_failures: u32,
    /// Bootstrap attempts not counted because they left fewer problems than
    /// the attempt before; at most `maxBootstrapAttempts` of them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bootstrap_uncounted: u32,
    /// Planner sessions run in a row to fix invalid task cards.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub card_repairs: u32,
    pub done_since_replan: u32,
    pub stuck_replanned: bool,
    pub final_cycles: u32,
    /// The final reviews the run may take in all, set by `tenaz run
    /// --reopen` (ADR 0053); `None` until then, when `maxFinalCycles` is
    /// the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_cycle_limit: Option<u32>,
    /// The tasks done when the last final review began; a final review
    /// that follows no new one ends the run with gaps (ADR 0053). `None`
    /// before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at_final_review: Option<BTreeSet<TaskId>>,
    pub current: Option<CurrentTask>,
    pub inflight: Option<Inflight>,
    pub preflight: Option<Preflight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_cap: Option<u64>,
    /// Sessions in a row the engine held at the lowered budget.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cap_clean_sessions: u32,
    /// Raises of the budget that the engine overflowed again.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cap_failed_raises: u32,
    /// The budget was raised, or lifted to a held peak (ADR 0043), and no
    /// session has overflowed since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cap_raised: bool,
    /// The highest budget a raise may reach: the headroom share of what the
    /// engine said it can hold when a raised budget overflowed it. Dropped
    /// when a raise is tried past it (ADR 0014), or a held peak lifts the
    /// budget past it (ADR 0043).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_ceiling: Option<u64>,
    /// Kept for readers older than `lower_effort_roles`, and always written
    /// as "`lower_effort_roles` is not empty": some role's next session is
    /// lowered, not necessarily the next session, and it stays set while a
    /// cut role does not run again. In a ledger from before that field it
    /// lowers the next session of any role.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lower_effort: bool,
    /// The roles whose last session was cut at the output limit. The next
    /// session of each, even for another task, runs at a lower reasoning
    /// effort and uses it up; sessions of other roles, such as the review
    /// of a cut builder's attempt, leave it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub lower_effort_roles: BTreeSet<Role>,
    /// Checks `./verify --all` passed when the last task was done; an
    /// attempt that leaves fewer fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed_checks: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_errors: Option<Vec<String>>,
    /// A pause stopped a session, or the wait before its rerun: the next
    /// session is told it continues that work. Cleared when a session is
    /// done, or a paused task review is taken back; a block or an error
    /// keeps it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_continuation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_before_block: Option<Phase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// Done tasks accepted on `verify` alone because no reviewer gave a
    /// verdict, and why; the final reviewer is told.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unreviewed: BTreeMap<TaskId, String>,
}

impl Ledger {
    pub const SCHEMA_VERSION: u32 = 1;

    /// Whether a session of `role` runs at a lower reasoning effort.
    pub fn lowers_effort_for(&self, role: Role) -> bool {
        if self.lower_effort_roles.is_empty() {
            self.lower_effort
        } else {
            self.lower_effort_roles.contains(&role)
        }
    }

    /// Notes how a session of `role` ended. A reply cut at the output limit
    /// lowers the effort of the next session of that role, which uses it
    /// up; a session of another role leaves it.
    pub fn note_output_limit(&mut self, role: Role, truncated: bool) {
        if truncated {
            self.lower_effort_roles.insert(role);
        } else {
            self.lower_effort_roles.remove(&role);
        }
        self.lower_effort = !self.lower_effort_roles.is_empty();
    }

    /// A fresh ledger at `init`.
    pub fn new(
        created_at: String,
        brief_sha256: String,
        templates_sha256: String,
        runner_version: String,
        config: ModelConfig,
        params: RunParams,
        skills: Vec<SkillPin>,
    ) -> Self {
        Self {
            schema_version: Self::SCHEMA_VERSION,
            created_at,
            brief_sha256,
            templates_sha256,
            runner_version,
            config,
            launch: Launch::default(),
            params,
            skills,
            phase: Phase::Bootstrap,
            session_seq: 0,
            bootstrap_step: BootstrapStep::Spec,
            bootstrap_attempts: 0,
            bootstrap_tool_failures: 0,
            bootstrap_uncounted: 0,
            card_repairs: 0,
            done_since_replan: 0,
            stuck_replanned: false,
            final_cycles: 0,
            final_cycle_limit: None,
            done_at_final_review: None,
            current: None,
            inflight: None,
            preflight: None,
            checkpoint: None,
            context_cap: None,
            cap_clean_sessions: 0,
            cap_failed_raises: 0,
            cap_raised: false,
            cap_ceiling: None,
            lower_effort: false,
            lower_effort_roles: BTreeSet::new(),
            passed_checks: None,
            last_errors: None,
            pending_continuation: false,
            paused_at: None,
            ended_at: None,
            phase_before_block: None,
            blocked_reason: None,
            last_error: None,
            origin: None,
            unreviewed: BTreeMap::new(),
        }
    }

    /// The final reviews the run may take: the limit the last `--reopen`
    /// set, else `maxFinalCycles` (ADR 0053).
    pub fn final_cycles_allowed(&self) -> u32 {
        self.final_cycle_limit
            .unwrap_or(self.params.max_final_cycles)
    }

    /// Whether a task in `done` was not done when the last final review
    /// began: always before the first.
    pub fn progressed_since_final_review(&self, done: &BTreeSet<TaskId>) -> bool {
        self.done_at_final_review
            .as_ref()
            .is_none_or(|before| !done.is_subset(before))
    }

    /// Lets the run take `granted` final reviews more than it has taken,
    /// or as many as it was already allowed if that is more: a reopen
    /// never lowers the limit (ADR 0053). Returns the new limit.
    pub fn reopen_final_cycles(&mut self, granted: NonZeroU32) -> u32 {
        let limit = self
            .final_cycles_allowed()
            .max(self.final_cycles.saturating_add(granted.get()));
        self.final_cycle_limit = Some(limit);
        limit
    }

    /// `003-builder-T007`.
    pub fn next_label(&mut self, role: Role, task: Option<&TaskId>) -> String {
        self.session_seq += 1;
        match task {
            Some(task) => format!("{:03}-{}-{task}", self.session_seq, role),
            None => format!("{:03}-{}", self.session_seq, role),
        }
    }
}

/// What a session record without `metered` means: the session is metered.
fn metered() -> bool {
    true
}

/// Whether `metered` is the default, which is not written.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes the field by reference"
)]
fn is_metered(metered: &bool) -> bool {
    *metered
}

/// The session's journal record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub label: String,
    pub role: Role,
    /// The model the session was opened with (`provider/id`, as in
    /// `run.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The endpoint the session's role is served by, when not the run's
    /// engine (ADR 0049): the proxy sent the session's requests there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The harness the session ran in, when not the run's (ADR 0054).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessKind>,
    /// `false` when its harness is an agent that talks to its vendor's
    /// own backend: its `usage` is what the agent said its prompts spent,
    /// zero when it names none (ADR 0057), and `context_peak` is the
    /// agent's own report (ADR 0054). Written only when `false`.
    #[serde(default = "metered", skip_serializing_if = "is_metered")]
    pub metered: bool,
    pub task: Option<TaskId>,
    pub attempt: Option<u32>,
    pub ok: bool,
    pub abort_reason: Option<String>,
    pub exit_code: Option<i32>,
    pub last_stop_reason: Option<StopReason>,
    pub turns: u32,
    pub tool_calls: u32,
    pub writes: u32,
    /// Files the write tools named outside the project, in a run without
    /// the sandbox (ADR 0008).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outside_writes: Vec<String>,
    pub usage: Usage,
    pub reasoning_chars: usize,
    pub context_peak: u64,
    pub context_budget: u64,
    pub compactions: u32,
    pub provider_errors: u32,
    pub capacity_limits: Vec<u64>,
    pub image_refusal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_refusal: Option<String>,
    pub big_outputs: u32,
    pub watchdog: Vec<WatchdogEvent>,
    pub reverted: Vec<String>,
    pub prompt_chars: usize,
    pub duration_ms: u64,
    pub engine: Option<EngineSummary>,
    pub memory: Option<crate::memory::MemoryWindow>,
    /// The harness ended before the turn settled without being stopped:
    /// exit code and stderr tail. Such a session is rerun, uncounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_exit: Option<String>,
}

/// How a task ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskOutcome {
    Done,
    Split,
    Blocked,
}

/// A reviewer's verdict, journaled as the reviewer wrote it (`ACCEPT`, `CHANGES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    Accept,
    Changes,
}

impl Verdict {
    /// The word a reviewer writes for it, as journaled.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "ACCEPT",
            Self::Changes => "CHANGES",
        }
    }
}

/// What a `run-reopened` record written before `--reopen` took a count
/// granted: one final review (ADR 0052).
const fn one_final_cycle() -> u32 {
    1
}

/// One line of `journal.jsonl`, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::large_enum_variant,
    reason = "one record is built and written at a time; boxing the session variant buys nothing"
)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum JournalRecord {
    Session(SessionRecord),
    Paused {
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<Role>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
    },
    Resumed {
        paused_at: String,
    },
    Interrupted {
        label: String,
        role: Role,
        task: Option<TaskId>,
        started_at: String,
    },
    ContextContinuation {
        label: String,
        context_peak: u64,
        context_budget: u64,
        continuation: u32,
    },
    ImageContinuation {
        label: String,
        refusal: String,
        continuation: u32,
    },
    /// The engine refused what a request of a session held; a fresh
    /// session continues its work (ADR 0025).
    RefusedContinuation {
        label: String,
        refusal: String,
        continuation: u32,
    },
    /// A session that edits files was stopped at its turn budget; a fresh
    /// session continues its work.
    TurnContinuation {
        label: String,
        turns: u32,
        continuation: u32,
    },
    ContextCap {
        label: String,
        engine_max_context: u64,
        context_cap: u64,
        retry: u32,
    },
    /// The private folder lost, during the session `label`, the prompt Tenaz
    /// wrote there when it started: something the session ran removed it.
    PrivateRemoved {
        label: String,
    },
    ContextCapRaised {
        label: String,
        /// `None`: back to each model's configured budget.
        context_cap: Option<u64>,
        clean_sessions: u32,
    },
    /// A session the engine held past the run's cap lifted it to its
    /// `context_peak`, or removed it past the largest budget (ADRs 0026,
    /// 0043).
    ContextCapOverrun {
        label: String,
        context_peak: u64,
        /// `None`: back to each model's configured budget.
        context_cap: Option<u64>,
    },
    EngineRetry {
        label: String,
        retry: u32,
        wait_s: u64,
        /// `engine` (the engine failed a request, out of memory included,
        /// even when the harness exited after it), `endpoint` (another
        /// endpoint that serves the session's role failed it, ADR 0049) or
        /// `harness` (the harness ended early with no engine error before
        /// it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<String>,
    },
    /// A session's agent reached its usage limit, and the run waits
    /// `wait_s` seconds, past the reset at `resets_at` (RFC 3339, UTC),
    /// before it reruns the session (ADR 0054). `harness` is the kind.
    /// With no `resets_at` the agent did not say, and the rerun tries
    /// whether the limit has reset.
    QuotaWait {
        label: String,
        role: Role,
        harness: HarnessKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<String>,
        wait_s: u64,
    },
    SkillChanged {
        skill: String,
    },
    BootstrapValidation {
        #[serde(default)]
        step: BootstrapStep,
        attempt: u32,
        errors: Vec<String>,
        session_ok: bool,
    },
    SplitRejected {
        task: Option<TaskId>,
        errors: Vec<String>,
    },
    ReplanRejected {
        task: Option<TaskId>,
        errors: Vec<String>,
    },
    SplitAccepted {
        task: Option<TaskId>,
        added: Vec<TaskId>,
    },
    ReplanAccepted {
        task: Option<TaskId>,
        added: Vec<TaskId>,
    },
    Task {
        task: TaskId,
        outcome: TaskOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        children: Option<Vec<TaskId>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempts: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reviewed: Option<bool>,
        /// Why a done task was accepted on `verify` alone although the run
        /// reviews: no reviewer gave a verdict.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unreviewed: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped_sessions: Option<Vec<StoppedAttempt>>,
    },
    /// A heavy job a builder declared starts, between its attempt's
    /// sessions (ADR 0010).
    JobStarted {
        task: TaskId,
        attempt: u32,
        command: String,
        minutes: u64,
    },
    /// The heavy job ended.
    JobFinished {
        task: TaskId,
        attempt: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        timed_out: bool,
        /// Why the job could not run or be waited for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// What went wrong with the engine's unload or reload around it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<String>,
        duration_ms: u64,
    },
    /// A builder declared that its task cannot pass without changing
    /// these checks of done tasks (ADR 0009).
    Conflict {
        task: TaskId,
        attempt: u32,
        checks: Vec<String>,
    },
    /// `verify` on an attempt's work: the runs' results, and the verdict
    /// Tenaz drew from them, which also weighs what the runs do not show
    /// (the floor of other tasks' checks, the working tree, ADR 0035).
    Verify {
        task: TaskId,
        attempt: u32,
        all_ok: bool,
        task_ok: bool,
        task_checks: u64,
        all: Option<serde_json::Value>,
        task_json: Option<serde_json::Value>,
        /// Whether the attempt passed; missing in journals older than it.
        /// False exactly when `failure` is there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt_ok: Option<bool>,
        /// Why the attempt failed, as its next builder is told.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<String>,
    },
    Review {
        task: TaskId,
        attempt: u32,
        review: u32,
        verdict: Option<Verdict>,
    },
    FinalReview {
        cycle: u32,
        verdict: Option<Verdict>,
        verify_ok: bool,
        coverage: Coverage,
        added: Vec<TaskId>,
        /// No task was done since the final review before: the run ends
        /// with gaps, whatever cycles are left (ADR 0053).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stalled: bool,
    },
    /// `tenaz run --reopen` sent a run that ended with gaps back to the
    /// loop with these `todo` tasks, after `final_cycles` final reviews.
    /// `granted` is the N it was given, not the limit it led to: a reopen
    /// never lowers the limit (ADR 0052, ADR 0053).
    RunReopened {
        tasks: Vec<TaskId>,
        final_cycles: u32,
        /// 1 in records written before `--final-cycles` came with `--reopen`.
        #[serde(default = "one_final_cycle")]
        granted: u32,
    },
    Run {
        outcome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TemplatesRefreshed {
        from: Option<String>,
        to: String,
    },
    RunnerChanged {
        from: Option<String>,
        to: String,
    },
    /// `tenaz run` moved roles to another harness or model (ADR 0057).
    RolesChanged {
        roles: Vec<crate::role_repin::RoleRepin>,
    },
    /// The lease changed hands: which engine was unloaded or loaded and how long it took.
    Lease {
        holder: String,
        transition: String,
        ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

/// A journal line: the time, then the record's fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub at: String,
    #[serde(flatten)]
    pub record: JournalRecord,
}

impl JournalEntry {
    /// A one-line summary for planner briefings.
    pub fn summary(&self) -> String {
        match &self.record {
            JournalRecord::Session(s) => {
                let outcome = if s.ok {
                    "ok".to_owned()
                } else {
                    format!(
                        "failed ({})",
                        s.abort_reason
                            .clone()
                            .or_else(|| s.last_stop_reason.as_ref().map(|r| r.as_str().to_owned()))
                            .unwrap_or_default()
                    )
                };
                format!("{}: {outcome}, {} turns", s.label, s.turns)
            }
            JournalRecord::Task { task, outcome, .. } => format!(
                "task {task}: {}",
                serde_json::to_value(outcome)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default()
            ),
            JournalRecord::Run { outcome, .. } => format!("run: {outcome}"),
            other => {
                let value = serde_json::to_value(other).unwrap_or_default();
                let kind = value
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("record");
                match value.get("task").and_then(serde_json::Value::as_str) {
                    Some(task) => format!("{kind} {task}"),
                    None => kind.to_owned(),
                }
            }
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes the field by reference"
)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::role_models::RoleModel;

    /// A kind's name, as `run.json` and `--harness-for` write it, reads
    /// back as that kind; another name is none.
    #[test]
    fn every_harness_kind_reads_back_from_its_name() {
        for kind in HarnessKind::ALL {
            assert_eq!(kind.as_str().parse(), Ok(kind));
        }
        assert_eq!("claude".parse::<HarnessKind>(), Err(()));
    }

    /// `ALL` lists every kind once, in order: a new kind fails to compile
    /// here until it is given the next place, which `LAST` then names.
    #[test]
    fn all_lists_every_harness_kind_once() {
        const LAST: usize = 7;
        let place = |kind: HarnessKind| match kind {
            HarnessKind::Fx => 0,
            HarnessKind::Pi => 1,
            HarnessKind::OpenCode => 2,
            HarnessKind::Qwen => 3,
            HarnessKind::Dsh => 4,
            HarnessKind::Acp => 5,
            HarnessKind::Fake => 6,
            HarnessKind::Codex => LAST,
        };
        let places: Vec<usize> = HarnessKind::ALL.into_iter().map(place).collect();
        assert_eq!(places, (0..=LAST).collect::<Vec<_>>());
    }

    #[test]
    fn swapping_needs_a_model_map_and_the_load_api() {
        let refused = |engine, role_models| swap_refusal(engine, true, role_models);
        assert_eq!(refused(EngineApi::LoadApi, true), None);
        assert!(refused(EngineApi::LoadApi, false).is_some_and(|r| r.contains("--model-for")));
        assert!(refused(EngineApi::Generic, true).is_some_and(|r| r.contains("load-api")));
        assert_eq!(swap_refusal(EngineApi::Generic, false, false), None);
    }

    #[test]
    fn swap_models_is_pinned_as_swap_models_and_left_out_when_off() {
        let on = Launch {
            swap_models: true,
            ..Launch::default()
        };
        let json = serde_json::to_value(&on).unwrap();
        assert_eq!(json["swapModels"], true);
        let off = serde_json::to_value(Launch::default()).unwrap();
        assert!(off.get("swapModels").is_none(), "{off}");
        let read: Launch = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!read.swap_models);
    }

    #[test]
    fn mcp_servers_are_pinned_as_mcp_servers_and_left_out_when_none() {
        let some = Launch {
            mcp_servers: BTreeMap::from([("blender".to_owned(), "http://h/".to_owned())]),
            ..Launch::default()
        };
        let json = serde_json::to_value(&some).unwrap();
        assert_eq!(
            json["mcpServers"],
            serde_json::json!({"blender": "http://h/"})
        );
        let back: Launch = serde_json::from_value(json).unwrap();
        assert_eq!(back.mcp_servers, some.mcp_servers);
        let none = serde_json::to_value(Launch::default()).unwrap();
        assert!(none.get("mcpServers").is_none(), "{none}");
        let read: Launch = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(read.mcp_servers.is_empty());
    }

    #[test]
    fn the_harness_is_pinned_by_its_lowercase_name() {
        for (kind, name) in [
            (HarnessKind::Fx, "fx"),
            (HarnessKind::Pi, "pi"),
            (HarnessKind::OpenCode, "opencode"),
            (HarnessKind::Qwen, "qwen"),
            (HarnessKind::Dsh, "dsh"),
            (HarnessKind::Acp, "acp"),
            (HarnessKind::Fake, "fake"),
            (HarnessKind::Codex, "codex"),
        ] {
            assert_eq!(serde_json::json!(kind), name);
            assert_eq!(
                serde_json::from_value::<HarnessKind>(name.into()).unwrap(),
                kind
            );
        }
        assert!(serde_json::from_str::<HarnessKind>("\"claude\"").is_err());
    }

    #[test]
    fn verdicts_are_journaled_as_reviewers_write_them() {
        let line = r#"{"at":"t","type":"review","task":"T001","attempt":1,"review":2,"verdict":"CHANGES"}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        let JournalRecord::Review { verdict, .. } = &entry.record else {
            panic!("not a review: {entry:?}");
        };
        assert_eq!(*verdict, Some(Verdict::Changes));
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
    }

    /// Scripts read the job records by these names (ADR 0010).
    #[test]
    fn job_records_are_journaled_with_stable_fields() {
        for line in [
            r#"{"at":"t","type":"job-started","task":"T017","attempt":1,"command":"sh render.sh","minutes":40}"#,
            r#"{"at":"t","type":"job-finished","task":"T017","attempt":1,"exit_code":0,"duration_ms":1503000}"#,
            r#"{"at":"t","type":"job-finished","task":"T017","attempt":2,"timed_out":true,"error":"cannot run","engine":"the LLMs did not reload after a job: refused","duration_ms":5}"#,
        ] {
            let entry: JournalEntry = serde_json::from_str(line).unwrap();
            assert_eq!(serde_json::to_string(&entry).unwrap(), line);
        }
    }

    /// A wait for a usage limit is journaled with its reset, or without
    /// one when the agent gave none.
    #[test]
    fn quota_wait_records_are_journaled_with_stable_fields() {
        for line in [
            r#"{"at":"t","type":"quota-wait","label":"012-reviewer-T001","role":"reviewer","harness":"codex","resets_at":"2026-12-12T22:44:00Z","wait_s":7323}"#,
            r#"{"at":"t","type":"quota-wait","label":"012-reviewer-T001","role":"reviewer","harness":"codex","wait_s":900}"#,
        ] {
            let entry: JournalEntry = serde_json::from_str(line).unwrap();
            assert_eq!(serde_json::to_string(&entry).unwrap(), line);
        }
    }

    /// `run.json` keeps an attempt's jobs, and a report no session read.
    #[test]
    fn an_attempt_s_jobs_are_kept_in_run_json_by_these_names() {
        let jobs = AttemptJobs {
            attempt: 2,
            files: 1,
            report: Some("`sh render.sh` exited with 0".into()),
        };
        let text = r#"{"attempt":2,"files":1,"report":"`sh render.sh` exited with 0"}"#;
        assert_eq!(serde_json::to_string(&jobs).unwrap(), text);
        assert_eq!(serde_json::from_str::<AttemptJobs>(text).unwrap(), jobs);
        let read = serde_json::from_str::<AttemptJobs>(r#"{"attempt":1,"files":0}"#).unwrap();
        assert_eq!(read.report, None);
    }

    pub(super) fn config() -> ModelConfig {
        ModelConfig {
            harness: HarnessKind::Fx,
            harness_version: "0.0.14".into(),
            model: "sushi/m".into(),
            provider: Some("sushi".into()),
            id: "m".into(),
            base_url: Some("http://127.0.0.1:12345/v1".into()),
            context_window: 131072,
            input: vec!["text".into(), "image".into()],
            thinking: Some("medium".into()),
            role_models: BTreeMap::new(),
            role_thinking: BTreeMap::new(),
            endpoints: crate::endpoints::Endpoints::default(),
            role_harnesses: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn the_load_api_engine_reads_its_old_name() {
        let old: EngineApi = serde_json::from_str("\"sushi\"").unwrap();
        assert_eq!(old, EngineApi::LoadApi);
        assert_eq!(serde_json::to_string(&old).unwrap(), "\"load-api\"");
    }

    fn fresh_ledger() -> Ledger {
        Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0.1.0".into(),
            config(),
            RunParams::default(),
            vec![],
        )
    }

    fn done(ids: &[&str]) -> BTreeSet<TaskId> {
        ids.iter().map(|id| TaskId::parse(id).unwrap()).collect()
    }

    /// A ledger whose last final review began with `ids` done.
    fn reviewed_with(ids: &[&str]) -> Ledger {
        let mut ledger = fresh_ledger();
        ledger.done_at_final_review = Some(done(ids));
        ledger
    }

    #[test]
    fn the_first_final_review_counts_as_progress() {
        assert!(fresh_ledger().progressed_since_final_review(&done(&["T001"])));
    }

    #[test]
    fn a_final_review_with_no_new_task_done_is_no_progress() {
        let ledger = reviewed_with(&["T001", "T002"]);
        assert!(!ledger.progressed_since_final_review(&done(&["T001", "T002"])));
    }

    #[test]
    fn a_task_no_longer_done_is_no_progress() {
        let ledger = reviewed_with(&["T001", "T002"]);
        assert!(!ledger.progressed_since_final_review(&done(&["T001"])));
    }

    #[test]
    fn a_final_review_after_a_new_task_done_is_progress() {
        let ledger = reviewed_with(&["T001"]);
        assert!(ledger.progressed_since_final_review(&done(&["T001", "T005"])));
    }

    #[test]
    fn a_reopen_counts_from_the_final_reviews_taken() {
        let mut ledger = fresh_ledger();
        ledger.params.max_final_cycles = 2;
        ledger.final_cycles = 2;
        assert_eq!(ledger.reopen_final_cycles(NonZeroU32::new(3).unwrap()), 5);
        assert_eq!(ledger.final_cycles_allowed(), 5);
    }

    #[test]
    fn a_reopen_never_lowers_the_limit() {
        let mut ledger = fresh_ledger();
        ledger.final_cycles = 3;
        ledger.final_cycle_limit = Some(6);
        assert_eq!(ledger.reopen_final_cycles(NonZeroU32::new(1).unwrap()), 6);
        assert_eq!(ledger.final_cycles_allowed(), 6);
    }

    #[test]
    fn a_reopen_never_lowers_the_pinned_max_final_cycles() {
        let mut ledger = fresh_ledger();
        ledger.params.max_final_cycles = 5;
        ledger.final_cycles = 1;
        assert_eq!(ledger.reopen_final_cycles(NonZeroU32::new(1).unwrap()), 5);
    }

    #[test]
    fn the_tasks_done_at_the_last_final_review_are_kept_in_run_json() {
        let ledger = reviewed_with(&["T001", "T005"]);
        let json = serde_json::to_value(&ledger).unwrap();
        assert_eq!(
            json["done_at_final_review"],
            serde_json::json!(["T001", "T005"])
        );
        let back: Ledger = serde_json::from_value(json).unwrap();
        assert_eq!(back.done_at_final_review, Some(done(&["T001", "T005"])));
    }

    #[test]
    fn the_final_review_fields_are_left_out_of_run_json_until_set() {
        let json = serde_json::to_value(fresh_ledger()).unwrap();
        assert!(json.get("done_at_final_review").is_none(), "{json}");
        assert!(json.get("final_cycle_limit").is_none(), "{json}");
    }

    #[test]
    fn a_run_json_from_before_the_final_review_fields_reads_with_max_final_cycles() {
        let mut ledger = fresh_ledger();
        ledger.params.max_final_cycles = 3;
        ledger.final_cycle_limit = Some(6);
        ledger.done_at_final_review = Some(done(&["T001"]));
        let mut json = serde_json::to_value(&ledger).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("final_cycle_limit");
        fields.remove("done_at_final_review");
        let old: Ledger = serde_json::from_value(json).unwrap();
        assert_eq!(old.final_cycle_limit, None);
        assert_eq!(old.done_at_final_review, None);
        assert_eq!(old.final_cycles_allowed(), 3);
    }

    #[test]
    fn a_cut_reply_lowers_the_effort_of_the_next_session_of_its_role() {
        let mut ledger = fresh_ledger();
        ledger.note_output_limit(Role::Builder, true);
        assert!(
            !ledger.lowers_effort_for(Role::Reviewer),
            "a session of another role runs at the configured effort"
        );
        ledger.note_output_limit(Role::Reviewer, false);
        assert!(
            ledger.lowers_effort_for(Role::Builder),
            "a review between keeps it"
        );
        ledger.note_output_limit(Role::Builder, false);
        assert!(!ledger.lowers_effort_for(Role::Builder), "one session only");
        assert!(!ledger.lower_effort);
    }

    #[test]
    fn a_cut_review_keeps_the_cut_builder_lowered() {
        let mut ledger = fresh_ledger();
        ledger.note_output_limit(Role::Builder, true);
        ledger.note_output_limit(Role::Reviewer, true);
        assert!(ledger.lowers_effort_for(Role::Reviewer));
        assert!(ledger.lowers_effort_for(Role::Builder));
        ledger.note_output_limit(Role::Reviewer, false);
        assert!(!ledger.lowers_effort_for(Role::Reviewer));
        assert!(ledger.lowers_effort_for(Role::Builder));
    }

    #[test]
    fn a_ledger_without_the_cut_roles_lowers_the_next_session_of_any_role() {
        let mut json = serde_json::to_value(fresh_ledger()).unwrap();
        json["lower_effort"] = true.into();
        let mut ledger: Ledger = serde_json::from_value(json).unwrap();
        assert!(ledger.lowers_effort_for(Role::Reviewer));
        ledger.note_output_limit(Role::Reviewer, false);
        assert!(
            !ledger.lowers_effort_for(Role::Builder),
            "the next session uses it up"
        );
    }

    #[test]
    fn ledger_round_trips_and_keeps_task_loop_names() {
        let ledger = Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0.1.0".into(),
            config(),
            RunParams::default(),
            vec![],
        );
        let json = serde_json::to_value(&ledger).unwrap();
        assert_eq!(json["phase"], "BOOTSTRAP");
        assert_eq!(json["config"]["contextWindow"], 131072);
        assert_eq!(json["params"]["maxAttempts"], 3);
        assert!(json.get("context_cap").is_none());
        let back: Ledger = serde_json::from_value(json).unwrap();
        assert_eq!(back, ledger);
        assert!(back.config.supports_images());
    }

    #[test]
    fn role_models_are_pinned_in_the_config_and_left_out_when_none() {
        let mut ledger = Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0".into(),
            config(),
            RunParams::default(),
            vec![],
        );
        let json = serde_json::to_value(&ledger).unwrap();
        assert!(json["config"].get("roleModels").is_none(), "{json}");
        ledger.config.role_models.insert(
            Role::Reviewer,
            RoleModel {
                model: "sushi/r".into(),
                id: "r".into(),
                context_window: 65536,
                input: vec!["text".into()],
            },
        );
        let json = serde_json::to_value(&ledger).unwrap();
        assert_eq!(
            json["config"]["roleModels"],
            serde_json::json!({"reviewer": {
                "model": "sushi/r", "id": "r", "contextWindow": 65536, "input": ["text"]
            }})
        );
        let back: Ledger = serde_json::from_value(json).unwrap();
        assert_eq!(back, ledger);
    }

    /// A `run.json` from before ADR 0049 loads with every role on the
    /// run's engine.
    #[test]
    fn a_config_from_before_endpoints_loads_with_none() {
        let old = serde_json::json!({
            "harness": "fx", "harnessVersion": "0.0.14", "model": "sushi/m",
            "id": "m", "contextWindow": 131072,
        });
        let loaded: ModelConfig = serde_json::from_value(old).unwrap();
        assert!(loaded.endpoints.is_empty());
    }

    #[test]
    fn endpoints_are_pinned_beside_the_role_models() {
        let mut config = config();
        config.endpoints =
            crate::endpoints::Endpoints::one("c", "https://h/v1", "K", &[Role::Reviewer]);
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["roleEndpoints"], serde_json::json!({"reviewer": "c"}));
        assert_eq!(json["endpoints"]["c"]["keyEnv"], "K");
        let back: ModelConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, config);
    }

    #[test]
    fn context_budget_honours_requests_and_the_cap() {
        let mut ledger = Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0".into(),
            config(),
            RunParams::default(),
            vec![],
        );
        let budget =
            |ledger: &Ledger, requested| ledger.role_budget_tokens(Role::Builder, requested);
        assert_eq!(budget(&ledger, None), 85196);
        assert_eq!(budget(&ledger, Some(50_000)), 50_000);
        ledger.context_cap = Some(49_190);
        assert_eq!(budget(&ledger, None), 49_190);
        assert_eq!(budget(&ledger, Some(30_000)), 30_000);
    }

    pub(super) fn role_model(id: &str, context_window: u64) -> RoleModel {
        RoleModel {
            model: format!("sushi/{id}"),
            id: id.into(),
            context_window,
            input: vec!["text".into()],
        }
    }

    /// A role moved back to the run's harness and model names neither in
    /// `to`: what scripts read of a `roles-changed` record (ADR 0057).
    #[test]
    fn a_roles_changed_record_keeps_its_fields() {
        let line = r#"{"at":"t","type":"roles-changed","roles":[{"role":"reviewer","from":{"harness":"codex","model":"codex/gpt-5.5","window":400000},"to":{}}]}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
    }

    #[test]
    fn a_run_reopened_record_keeps_its_fields() {
        let line =
            r#"{"at":"t","type":"run-reopened","tasks":["T014"],"final_cycles":2,"granted":3}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
    }

    #[test]
    fn a_final_review_record_says_stalled_only_when_it_is() {
        let line = r#"{"at":"t","type":"final-review","cycle":3,"verdict":"CHANGES","verify_ok":true,"coverage":{"total":2,"manual":[],"missing":[]},"added":[]}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        assert!(
            matches!(
                entry.record,
                JournalRecord::FinalReview { stalled: false, .. }
            ),
            "{entry:?}"
        );
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
        let stalled = line.replace(r#""added":[]}"#, r#""added":[],"stalled":true}"#);
        let entry: JournalEntry = serde_json::from_str(&stalled).unwrap();
        assert_eq!(serde_json::to_string(&entry).unwrap(), stalled);
    }

    #[test]
    fn an_old_run_reopened_record_granted_one_review() {
        let old = r#"{"at":"t","type":"run-reopened","tasks":["T014"],"final_cycles":2}"#;
        let entry: JournalEntry = serde_json::from_str(old).unwrap();
        assert!(
            matches!(entry.record, JournalRecord::RunReopened { granted: 1, .. }),
            "{entry:?}"
        );
    }

    #[test]
    fn a_session_record_names_its_model_and_old_records_load_without_one() {
        let line = r#"{"at":"t","type":"session","label":"002-reviewer-T001","role":"reviewer","model":"sushi/r","task":"T001","attempt":1,"ok":true,"abort_reason":null,"exit_code":0,"last_stop_reason":null,"turns":1,"tool_calls":0,"writes":0,"usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"reasoning":0},"reasoning_chars":0,"context_peak":0,"context_budget":42598,"compactions":0,"provider_errors":0,"capacity_limits":[],"image_refusal":null,"big_outputs":0,"watchdog":[],"reverted":[],"prompt_chars":0,"duration_ms":0,"engine":null,"memory":null}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        let JournalRecord::Session(record) = &entry.record else {
            panic!("not a session: {entry:?}");
        };
        assert_eq!(record.model.as_deref(), Some("sushi/r"));
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
        let old = line.replace(r#""model":"sushi/r","#, "");
        let entry: JournalEntry = serde_json::from_str(&old).unwrap();
        let JournalRecord::Session(record) = &entry.record else {
            panic!("not a session: {entry:?}");
        };
        assert_eq!(record.model, None);
        assert_eq!(serde_json::to_string(&entry).unwrap(), old);
    }

    /// A `verify` record keeps its fields and their order, adds its verdict
    /// at the end, leaves `failure` out when the attempt passed, and an
    /// older line without either loads and writes back unchanged.
    #[test]
    fn a_verify_record_says_its_verdict_and_old_records_load_without_one() {
        let line = r#"{"at":"t","type":"verify","task":"T003","attempt":1,"all_ok":true,"task_ok":true,"task_checks":1,"all":null,"task_json":null,"attempt_ok":false,"failure":"./verify changed files"}"#;
        let entry: JournalEntry = serde_json::from_str(line).unwrap();
        let JournalRecord::Verify {
            attempt_ok,
            failure,
            ..
        } = &entry.record
        else {
            panic!("not a verify: {entry:?}");
        };
        assert_eq!(
            (*attempt_ok, failure.as_deref()),
            (Some(false), Some("./verify changed files"))
        );
        assert_eq!(serde_json::to_string(&entry).unwrap(), line);
        let passed = line.replace(
            r#""attempt_ok":false,"failure":"./verify changed files""#,
            r#""attempt_ok":true"#,
        );
        let entry: JournalEntry = serde_json::from_str(&passed).unwrap();
        assert_eq!(serde_json::to_string(&entry).unwrap(), passed);
        let old = line.replace(
            r#","attempt_ok":false,"failure":"./verify changed files""#,
            "",
        );
        let entry: JournalEntry = serde_json::from_str(&old).unwrap();
        let JournalRecord::Verify {
            attempt_ok,
            failure,
            ..
        } = &entry.record
        else {
            panic!("not a verify: {entry:?}");
        };
        assert_eq!((*attempt_ok, failure), (None, &None));
        assert_eq!(serde_json::to_string(&entry).unwrap(), old);
    }

    #[test]
    fn labels_are_sequential_and_name_the_task() {
        let mut ledger = Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0".into(),
            config(),
            RunParams::default(),
            vec![],
        );
        assert_eq!(ledger.next_label(Role::Bootstrap, None), "001-bootstrap");
        let t = TaskId::parse("T007").unwrap();
        assert_eq!(
            ledger.next_label(Role::Builder, Some(&t)),
            "002-builder-T007"
        );
    }

    #[test]
    fn journal_records_are_tagged_like_the_task_loop() {
        let entry = JournalEntry {
            at: "now".into(),
            record: JournalRecord::ContextCap {
                label: "003-builder-T001".into(),
                engine_max_context: 61488,
                context_cap: 49190,
                retry: 1,
            },
        };
        let line = serde_json::to_string(&entry).unwrap();
        assert!(line.contains("\"type\":\"context-cap\""));
        assert!(line.contains("\"engine_max_context\":61488,\"context_cap\":49190"));
        let back: JournalEntry = serde_json::from_str(&line).unwrap();
        assert_eq!(back, entry);
        let task = JournalEntry {
            at: "n".into(),
            record: JournalRecord::Task {
                task: TaskId::parse("T004").unwrap(),
                outcome: TaskOutcome::Done,
                children: None,
                history: None,
                attempts: Some(1),
                reviewed: Some(true),
                unreviewed: None,
                stopped_sessions: Some(vec![]),
            },
        };
        let line = serde_json::to_string(&task).unwrap();
        assert!(line.contains("\"type\":\"task\",\"task\":\"T004\",\"outcome\":\"done\""));
        assert_eq!(task.summary(), "task T004: done");
        assert_eq!(entry.summary(), "context-cap");
        let phase: Phase = serde_json::from_str("\"COMPLETE_WITH_GAPS\"").unwrap();
        assert_eq!(phase, Phase::CompleteWithGaps);
        assert!(!phase.is_running());
    }

    #[test]
    fn a_verdict_is_journaled_as_the_word_a_reviewer_writes() {
        for verdict in [Verdict::Accept, Verdict::Changes] {
            assert_eq!(
                serde_json::to_string(&verdict).unwrap(),
                format!("\"{}\"", verdict.as_str())
            );
        }
    }
}
