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
//! with the JSON-RPC error -32003 (`QuotaExceededError`), its `data`
//! naming when the window resets in `resetsAt`.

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

/// Codex CLI's ACP adapter as an [`AgentProfile`].
#[derive(Clone, Debug)]
pub struct CodexAgent {
    /// `codex-acp`, or the path given with `--codex-bin`.
    pub binary: PathBuf,
    /// A program and leading arguments it is started through: the sandbox
    /// launcher, when the run is sandboxed.
    pub wrapper: Vec<String>,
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

    fn usage_limit(&self, error: &agent_client_protocol::Error) -> Option<UsageLimit> {
        usage_limit(error)
    }
}

/// The usage limit `error` reports: the adapter's quota error, with the
/// reset it names in RFC 3339, if any. Codex's words alone, or a reset in
/// another form, are not read until a real session shows them (see Known
/// gaps in `docs/COMPATIBILITY.md`).
fn usage_limit(error: &agent_client_protocol::Error) -> Option<UsageLimit> {
    (i32::from(error.code) == QUOTA_EXCEEDED).then(|| UsageLimit {
        resets_at: error
            .data
            .as_ref()
            .and_then(|data| data["resetsAt"].as_str())
            .and_then(tenaz_core::rfc3339::parse),
    })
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

    /// The adapter's quota error is a usage limit, with its reset when it
    /// is RFC 3339 text. Any other error is not, even in Codex's words.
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
                Some(Some(at)),
            ),
            (
                quota(serde_json::json!({ "resetsAt": at.unix_timestamp() })),
                Some(None),
            ),
            (quota(serde_json::json!({ "poolId": "p" })), Some(None)),
            (quota(serde_json::json!({ "resetsAt": "soon" })), Some(None)),
            (
                agent_client_protocol::Error::new(QUOTA_EXCEEDED, "Quota exceeded"),
                Some(None),
            ),
            (
                agent_client_protocol::Error::new(
                    -32_603,
                    "You’ve hit your usage limit. Try again later.",
                ),
                None,
            ),
            (
                agent_client_protocol::Error::new(-32_000, "Authentication required"),
                None,
            ),
        ];
        for (error, expected) in cases {
            let found = usage_limit(&error).map(|limit| limit.resets_at);
            assert_eq!(found, expected, "{error:?}");
        }
    }
}
