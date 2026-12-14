//! `OpenAI`'s Codex CLI over its ACP adapter, `codex-acp`
//! (`@agentclientprotocol/codex-acp`, read at 2.13.0), signed in by the
//! user to their `ChatGPT` subscription (ADR 0054). Codex has no ACP mode of
//! its own; the adapter bundles it.
//!
//! The agent keeps the user's `HOME`, so it finds the user's own sign-in
//! in `~/.codex` (or `CODEX_HOME`); Tenaz writes nothing there. The
//! adapter takes no configuration flags: it reads the session's model and
//! reasoning effort from `CODEX_CONFIG`, a JSON object, and its starting
//! mode from `INITIAL_AGENT_MODE`. Each session's process gets both, so
//! roles on different models share one harness. The mode is
//! `workspace-write`: Codex writes and runs commands in the project as
//! any other agent does, and should ask over ACP's
//! `session/request_permission` before it writes outside the project or
//! uses the network; Tenaz allows it, as it allows any agent's request,
//! and puts back what a role may not change after the session. (In
//! `read-only` Codex often took the project as read-only and did not
//! ask; see ADR 0054, step 4.) The run's MCP servers are offered in
//! `session/new`.
//!
//! At its usage limit the adapter answers a prompt, or `session/new`,
//! with an error whose `data.codexErrorInfo` is `usageLimitExceeded`.
//! The real adapter at 2.13.0 sent it as an Internal error (-32603), its
//! only reset a local wall-clock time in `data.message` ("… try again at
//! 11:44 PM."). Its documentation describes the JSON-RPC error -32003
//! (`QuotaExceededError`) instead, naming the reset in `data.resetsAt`;
//! both are read.

use std::io;
use std::path::{Path, PathBuf};

use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::{SessionModel, SessionSpec};
use tenaz_core::session::UsageLimit;

use crate::agent::AgentProfile;

/// The adapter's starting mode: Codex writes in the project and asks
/// before it writes outside it or uses the network.
const INITIAL_MODE: &str = "workspace-write";

/// The JSON-RPC code of the adapter's `QuotaExceededError`.
const QUOTA_EXCEEDED: i32 = -32_003;

/// Codex's own name for its usage limit, in `data.codexErrorInfo`.
const USAGE_LIMIT_EXCEEDED: &str = "usageLimitExceeded";

/// The words before the reset in Codex's message.
const TRY_AGAIN_AT: &str = "try again at ";

/// How far before now a time in Codex's words may lie and still be the
/// reset: Codex shows it to the minute, and the error reaches Tenaz a
/// moment after Codex wrote it.
const WORDS_GRACE: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

/// The instant and the time zone a reset in Codex's words is read in.
pub type LocalTime = fn() -> (jiff::Timestamp, jiff::tz::TimeZone);

/// Now, in the machine's time zone, which Codex's words are written in.
pub fn system_time() -> (jiff::Timestamp, jiff::tz::TimeZone) {
    (jiff::Timestamp::now(), jiff::tz::TimeZone::system())
}

/// Codex CLI's ACP adapter as an [`AgentProfile`].
#[derive(Clone, Debug)]
pub struct CodexAgent {
    /// `codex-acp`, or the path given with `--codex-bin`.
    pub binary: PathBuf,
    /// A program and leading arguments it is started through: the sandbox
    /// launcher, when the run is sandboxed.
    pub wrapper: Vec<String>,
    /// When and where a usage limit is read: [`system_time`], but for a
    /// test.
    pub local_time: LocalTime,
}

impl CodexAgent {
    /// What `CODEX_CONFIG` holds for a session on `model`: the model's id,
    /// and the reasoning effort its thinking level asks for, if any.
    pub fn config(model: &SessionModel) -> serde_json::Value {
        let mut config = serde_json::json!({ "model": model.id });
        if let Some(effort) = effort(model.thinking.as_deref()) {
            config["model_reasoning_effort"] = effort.into();
        }
        config
    }
}

/// Codex's `model_reasoning_effort` for a thinking level: the level
/// itself from `minimal` to `xhigh`, `xhigh` for `max`, which Codex does
/// not take, and none otherwise (unset, `off`, `auto`, or a word Codex
/// would refuse): Codex then keeps its own.
fn effort(thinking: Option<&str>) -> Option<&'static str> {
    match thinking.map(str::trim)? {
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "max" => Some("xhigh"),
        _ => None,
    }
}

impl AgentProfile for CodexAgent {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Codex
    }

    fn config_name(&self) -> &'static str {
        "Codex's session settings"
    }

    fn program(&self) -> &Path {
        &self.binary
    }

    /// None: the adapter takes no configuration flags.
    fn args(&self, _spec: &SessionSpec) -> Vec<String> {
        Vec::new()
    }

    /// Nothing: it keeps the user's `HOME` and its sign-in there.
    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn session_env(&self, spec: &SessionSpec) -> Vec<(String, String)> {
        vec![
            (
                "CODEX_CONFIG".to_owned(),
                Self::config(&spec.model).to_string(),
            ),
            ("INITIAL_AGENT_MODE".to_owned(), INITIAL_MODE.to_owned()),
        ]
    }

    fn wrapper(&self) -> &[String] {
        &self.wrapper
    }

    /// Nothing to write: the settings go in each session's environment.
    fn write_config(&self, _model: &SessionModel) -> io::Result<()> {
        Ok(())
    }

    /// The usage limit `error` reports, read at the profile's
    /// [`LocalTime`].
    fn usage_limit(&self, error: &agent_client_protocol::Error) -> Option<UsageLimit> {
        let (now, tz) = (self.local_time)();
        usage_limit_at(error, now, &tz)
    }
}

/// The usage limit `error` reports at `now` in `tz`: any error whose
/// `data.codexErrorInfo` names it, or the adapter's quota error. Its
/// reset is `data.resetsAt` in RFC 3339, or else the local time in
/// Codex's words, as [`try_again_at`] reads it and [`today_at`] places it.
fn usage_limit_at(
    error: &agent_client_protocol::Error,
    now: jiff::Timestamp,
    tz: &jiff::tz::TimeZone,
) -> Option<UsageLimit> {
    let field = |name: &str| error.data.as_ref().and_then(|data| data[name].as_str());
    if i32::from(error.code) != QUOTA_EXCEEDED
        && field("codexErrorInfo") != Some(USAGE_LIMIT_EXCEEDED)
    {
        return None;
    }
    let in_words = || {
        [field("message"), Some(error.message.as_str())]
            .into_iter()
            .flatten()
            .find_map(try_again_at)
            .and_then(|at| today_at(at, now, tz))
    };
    Some(UsageLimit {
        resets_at: field("resetsAt")
            .and_then(tenaz_core::rfc3339::parse)
            .or_else(in_words),
    })
}

/// The time in "try again at 11:44 PM." at the end of Codex's `words`:
/// an hour from 1 to 12, two digits of minutes, AM or PM, then nothing
/// but a full stop. Anything else, a date with it for one, is not read:
/// Codex adds the date ("Dec 13th, 2026 2:00 AM") to a reset on another
/// day than today.
fn try_again_at(words: &str) -> Option<jiff::civil::Time> {
    let start = words.to_ascii_lowercase().rfind(TRY_AGAIN_AT)? + TRY_AGAIN_AT.len();
    let rest = words.get(start..)?.trim_end();
    let rest = rest.strip_suffix('.').unwrap_or(rest);
    let (clock, half) = rest.split_once(' ')?;
    let (hour, minute) = clock.split_once(':')?;
    let hour: i8 = digits(hour, 1..=2)?
        .parse()
        .ok()
        .filter(|h| (1..=12).contains(h))?;
    let minute: i8 = digits(minute, 2..=2)?.parse().ok()?;
    let pm = match half.to_ascii_uppercase().as_str() {
        "AM" => 0,
        "PM" => 12,
        _ => return None,
    };
    jiff::civil::Time::new(hour % 12 + pm, minute, 0, 0).ok()
}

/// `text` if it is only ASCII digits, as many as `len` allows: `parse`
/// alone would take a sign.
fn digits(text: &str, len: std::ops::RangeInclusive<usize>) -> Option<&str> {
    (len.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())).then_some(text)
}

/// Today's time `at` in `tz` as an instant, as Codex writes a reset on
/// the same day, unless it is more than [`WORDS_GRACE`] before `now`:
/// then Codex's clock or zone is not the machine's, and no reset is
/// read. Yesterday's counts within the grace, for a reset just before
/// midnight; one just passed is waited for with the run's margin alone.
/// A time that comes twice that day, when daylight saving time ends, is
/// read as the second: an hour late at worst, where the first would wake
/// the run early and rerun it every minute until the second.
fn today_at(
    at: jiff::civil::Time,
    now: jiff::Timestamp,
    tz: &jiff::tz::TimeZone,
) -> Option<time::OffsetDateTime> {
    let earliest = now.checked_sub(WORDS_GRACE).ok()?;
    let today = now.to_zoned(tz.clone()).date();
    let reset = [today.yesterday().ok()?, today]
        .into_iter()
        .filter_map(|day| tz.to_ambiguous_zoned(day.to_datetime(at)).later().ok())
        .map(|zoned| zoned.timestamp())
        .find(|reset| *reset >= earliest)?;
    time::OffsetDateTime::from_unix_timestamp(reset.as_second()).ok()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    fn model(id: &str, thinking: Option<&str>) -> SessionModel {
        SessionModel {
            name: format!("codex/{id}"),
            id: id.into(),
            context_window: 400_000,
            supports_images: false,
            thinking: thinking.map(str::to_owned),
        }
    }

    fn spec(model: SessionModel) -> SessionSpec {
        SessionSpec {
            label: "003-reviewer-T001".into(),
            role: None,
            cwd: "/p".into(),
            persist_dir: None,
            raw_log: None,
            thinking_log: None,
            stderr_log: None,
            model,
        }
    }

    /// Each session's adapter gets its model's id and effort in
    /// `CODEX_CONFIG` and the mode that writes in the project; the
    /// vendor's id, not `codex/<id>`.
    #[test]
    fn each_session_names_its_model_and_the_workspace_mode() {
        let agent = CodexAgent {
            binary: "/opt/codex-acp".into(),
            wrapper: Vec::new(),
            local_time: system_time,
        };
        assert_eq!(
            agent.session_env(&spec(model("gpt-5.5", Some("high")))),
            [
                (
                    "CODEX_CONFIG".to_owned(),
                    r#"{"model":"gpt-5.5","model_reasoning_effort":"high"}"#.to_owned()
                ),
                (
                    "INITIAL_AGENT_MODE".to_owned(),
                    "workspace-write".to_owned()
                ),
            ]
        );
        // It takes no flags, and keeps the user's HOME.
        assert!(agent.args(&spec(model("gpt-5.5", None))).is_empty());
        assert!(agent.env().is_empty());
    }

    /// Each thinking level asks Codex for an effort it takes: none for no
    /// level, off or a word it would refuse, so Codex keeps its own, and
    /// `xhigh` for `max`.
    #[test]
    fn each_level_asks_codex_for_an_effort_it_takes() {
        let cases = [
            (None, None),
            (Some("off"), None),
            (Some("auto"), None),
            (Some("minimal"), Some("minimal")),
            (Some("low"), Some("low")),
            (Some("medium"), Some("medium")),
            (Some("high"), Some("high")),
            (Some("xhigh"), Some("xhigh")),
            (Some("max"), Some("xhigh")),
            (Some(" max "), Some("xhigh")),
            (Some("none"), None),
            (Some("ultra"), None),
        ];
        for (thinking, expected) in cases {
            assert_eq!(effort(thinking), expected, "{thinking:?}");
        }
        assert_eq!(
            CodexAgent::config(&model("gpt-5.5", Some("off"))),
            serde_json::json!({ "model": "gpt-5.5" })
        );
    }

    /// Central European time, with its changes of daylight saving time.
    fn central_european() -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    }

    fn instant(text: &str) -> jiff::Timestamp {
        text.parse().unwrap()
    }

    /// Codex's message as the real adapter sent it, with the reset `at`.
    fn words(at: &str) -> String {
        format!(
            "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), \
             visit https://chatgpt.com/settings/usage to purchase more credits or try again at {at}."
        )
    }

    /// The limit `error` reports at 20:42:57 UTC on 2026-12-12 in
    /// Central European time.
    fn reset_of(error: &agent_client_protocol::Error) -> Option<UsageLimit> {
        usage_limit_at(error, instant("2026-12-12T20:42:57Z"), &central_european())
    }

    /// A limit that resets at `resets_at`, if given.
    fn resets(resets_at: Option<time::OffsetDateTime>) -> UsageLimit {
        UsageLimit { resets_at }
    }

    /// An error with `code` and the `data` the real adapter sent at the
    /// limit: Codex's message, with the reset `at`, and `codexErrorInfo`
    /// `info`.
    fn with_info(code: i32, at: &str, info: &str) -> agent_client_protocol::Error {
        let data = serde_json::json!({ "message": words(at), "codexErrorInfo": info });
        agent_client_protocol::Error::new(code, "Internal error").data(data)
    }

    /// The real adapter's usage limit, on any code, is one, with the
    /// reset in its words; another `codexErrorInfo` is not.
    #[test]
    fn codex_s_usage_limit_is_read_on_any_code_with_the_reset_in_its_words() {
        let at = Some(resets(Some(datetime!(2026-12-12 22:44:00 UTC))));
        let no_time = agent_client_protocol::Error::new(-32_603, "Internal error")
            .data(serde_json::json!({ "codexErrorInfo": "usageLimitExceeded" }));
        let cases = [
            (with_info(-32_603, "11:44 PM", "usageLimitExceeded"), at),
            (with_info(-32_000, "11:44 PM", "usageLimitExceeded"), at),
            (
                with_info(-32_603, "11:44 PM", "contextWindowExceeded"),
                None,
            ),
            // With no time in its words the limit is still one.
            (no_time, Some(resets(None))),
        ];
        for (error, expected) in cases {
            assert_eq!(reset_of(&error), expected, "{error:?}");
        }
    }

    /// The adapter's quota error is a usage limit, with its reset when it
    /// is RFC 3339 text, which comes before its words, or else in its
    /// words. Any other error is not, even in Codex's words.
    #[test]
    fn the_adapter_s_quota_error_is_a_usage_limit() {
        let quota = |data: serde_json::Value| {
            agent_client_protocol::Error::new(QUOTA_EXCEEDED, "You’ve hit your usage limit.")
                .data(data)
        };
        let at = datetime!(2026-12-10 18:30:00 UTC);
        let cases = [
            (
                quota(serde_json::json!({ "poolId": "p", "resetsAt": "2026-12-10T18:30:00Z" })),
                Some(resets(Some(at))),
            ),
            (
                quota(serde_json::json!({
                    "resetsAt": "2026-12-10T18:30:00Z",
                    "message": words("11:44 PM"),
                })),
                Some(resets(Some(at))),
            ),
            (
                quota(serde_json::json!({ "resetsAt": at.unix_timestamp() })),
                Some(resets(None)),
            ),
            (
                quota(serde_json::json!({ "poolId": "p" })),
                Some(resets(None)),
            ),
            (
                quota(serde_json::json!({ "resetsAt": "soon" })),
                Some(resets(None)),
            ),
            (
                agent_client_protocol::Error::new(QUOTA_EXCEEDED, "Quota exceeded"),
                Some(resets(None)),
            ),
            (
                agent_client_protocol::Error::new(QUOTA_EXCEEDED, words("11:44 PM")),
                Some(resets(Some(datetime!(2026-12-12 22:44:00 UTC)))),
            ),
            (
                agent_client_protocol::Error::new(-32_603, words("11:44 PM")),
                None,
            ),
            (
                agent_client_protocol::Error::new(-32_000, "Authentication required"),
                None,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(reset_of(&error), expected, "{error:?}");
        }
    }

    /// Only "try again at" an hour, minutes and AM or PM, ending the
    /// words, is read: a date, signs or more words are not.
    #[test]
    fn only_a_time_that_ends_codex_s_words_is_read() {
        let time = |h, m| Some(jiff::civil::Time::new(h, m, 0, 0).unwrap());
        let cases = [
            (words("11:44 PM"), time(23, 44)),
            (words("5:02 AM"), time(5, 2)),
            (words("12:00 AM"), time(0, 0)),
            (words("12:30 PM"), time(12, 30)),
            ("Try again at 9:05 pm".into(), time(21, 5)),
            (words("13:00 PM"), None),
            (words("0:30 AM"), None),
            (words("9:5 AM"), None),
            (words("9:60 AM"), None),
            (words("+9:05 AM"), None),
            (words("9:+5 AM"), None),
            (words("23:44"), None),
            (words("9:30 AM on Dec 16"), None),
            (words("Dec 13th, 2026 2:00 AM"), None),
            ("You’ve hit your usage limit.".into(), None),
        ];
        for (words, expected) in cases {
            assert_eq!(try_again_at(&words), expected, "{words}");
        }
    }

    /// The time in Codex's words is today's in the machine's time zone, as
    /// the two limits of the run of 2026-12-12 said it; one passed within
    /// the grace is the reset, one passed longer is none, and the changes
    /// of daylight saving time count.
    #[test]
    fn the_time_in_codex_s_words_is_today_s_in_the_time_zone() {
        let time = |h, m| jiff::civil::Time::new(h, m, 0, 0).unwrap();
        let cases = [
            // The times of the run's two limits.
            (
                "2026-12-12T20:42:57Z",
                time(23, 44),
                Some(datetime!(2026-12-12 22:44:00 UTC)),
            ),
            (
                "2026-12-13T03:35:41Z",
                time(5, 2),
                Some(datetime!(2026-12-13 04:02:00 UTC)),
            ),
            // Passed by the grace at most: the reset.
            (
                "2026-12-12T22:49:00Z",
                time(23, 44),
                Some(datetime!(2026-12-12 22:44:00 UTC)),
            ),
            // Yesterday's, just before midnight.
            (
                "2026-12-12T23:02:00Z",
                time(23, 59),
                Some(datetime!(2026-12-12 22:59:00 UTC)),
            ),
            // Passed by more: Codex's clock is not the machine's.
            ("2026-12-12T22:49:01Z", time(23, 44), None),
            // 02:30 does not exist on 2026-03-29, so Codex would not write
            // it; read as the clock reads it after the change, 03:30.
            (
                "2026-03-29T00:50:00Z",
                time(2, 30),
                Some(datetime!(2026-03-29 01:30:00 UTC)),
            ),
            // 02:30 comes twice on 2026-10-25: the second, in winter time.
            (
                "2026-10-24T23:50:00Z",
                time(2, 30),
                Some(datetime!(2026-10-25 01:30:00 UTC)),
            ),
        ];
        for (now, at, expected) in cases {
            assert_eq!(
                today_at(at, instant(now), &central_european()),
                expected,
                "{now} {at}"
            );
        }
        let utc = jiff::tz::TimeZone::UTC;
        assert_eq!(
            today_at(time(23, 44), instant("2026-12-12T20:42:57Z"), &utc),
            Some(datetime!(2026-12-12 23:44:00 UTC))
        );
    }
}
