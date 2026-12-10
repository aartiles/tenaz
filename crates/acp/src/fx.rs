//! fx specifics: its profile files in an isolated `HOME` (settings and MCP
//! servers) and the harness that launches it.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tenaz_core::effort::reasoning_effort;
use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::{SessionModel, SessionSpec};

use crate::agent::AgentProfile;
use crate::{ProfileMcpServer, link_skills, write_json};

/// `~/.fx/settings.json` as the spike used it: one OpenAI-compatible provider
/// (the engine proxy) with the model's metadata, and `ask` permissions so
/// the runner is the control point.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxSettings {
    pub provider: String,
    /// The proxy's base URL (`http://127.0.0.1:<port>/v1`; `http` is accepted only for localhost).
    pub base_url: String,
    pub model: String,
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub supports_vision: bool,
    /// `ask`: fx asks the client before every tool call.
    pub permission_mode: String,
    /// fx's reasoning effort (`low`, `medium`, `high`), from the session's
    /// thinking level (see [`Self::for_model`]). fx 0.0.14 records it
    /// but does not forward it to a custom OpenAI-compatible provider; the
    /// engine proxy fills `reasoning_effort` into the requests instead.
    pub effort: Option<String>,
    /// Lists skills to the model. Off, fx's skill catalog gets a budget of
    /// 0 bytes, so the prompt lists none of the skills fx finds, including
    /// those of the folders above the project (`~/.claude/skills` for a
    /// project under the home folder: fx stops that walk only at `HOME`,
    /// which here is inside the project). fx 0.0.14 still returns them from
    /// `capability_search` and loads them with `skill`, without asking.
    pub skill_catalog: bool,
}

impl FxSettings {
    /// These settings with `model` in place of the model they name, at
    /// the effort of its thinking level.
    #[must_use]
    pub fn for_model(&self, model: &SessionModel) -> Self {
        Self {
            model: model.id.clone(),
            context_window: model.context_window,
            supports_vision: model.supports_images,
            effort: reasoning_effort(model.thinking.as_deref()).map(str::to_owned),
            ..self.clone()
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut json = serde_json::json!({
            "providers": {
                &self.provider: {
                    "protocol": "openai-chat-completions",
                    "base_url": self.base_url,
                    "auth": { "type": "none" },
                    "model_metadata": {
                        &self.model: {
                            "context_window": self.context_window,
                            "max_output_tokens": self.max_output_tokens,
                            "supports_tool_use": true,
                            "supports_vision": self.supports_vision
                        }
                    }
                }
            },
            "provider": self.provider,
            "models": { &self.provider: self.model },
            "permission_mode": self.permission_mode,
            "auto_upgrade": false
        });
        if let Some(object) = json.as_object_mut() {
            if let Some(effort) = &self.effort {
                object.insert(
                    "effort".to_owned(),
                    serde_json::Value::String(effort.clone()),
                );
            }
            if !self.skill_catalog {
                object.insert(
                    "context_limits".to_owned(),
                    serde_json::json!({ "skill_catalog_bytes": 0 }),
                );
            }
        }
        json
    }
}

/// Writes `mcp.json` under `<home>/.fx/`: the MCP servers fx lists in
/// every session.
fn write_mcp(home: &Path, mcp: &[ProfileMcpServer]) -> io::Result<()> {
    let servers: serde_json::Map<String, serde_json::Value> = mcp
        .iter()
        .map(|s| (s.name.clone(), serde_json::json!({ "type": "http", "url": s.url, "enabled": true, "operation_timeout_ms": s.operation_timeout_ms })))
        .collect();
    write_json(
        &home.join(".fx/mcp.json"),
        &serde_json::json!({ "mcp": servers }),
    )
}

/// Writes `settings.json` under `<home>/.fx/`.
fn write_settings(home: &Path, settings: &FxSettings) -> io::Result<()> {
    write_json(&home.join(".fx/settings.json"), &settings.to_json())
}

/// How fx is launched for ACP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FxLaunch {
    pub binary: PathBuf,
    /// The isolated `HOME` holding `.fx/settings.json` and `.fx/mcp.json`.
    pub home: PathBuf,
    /// Arguments that put fx in ACP mode. Pinned per fx version: `fx acp`
    /// (fx 0.0.14, build `1a070af32cdf`), global flags before `acp`.
    pub args: Vec<String>,
    /// The folder for fx's ACP logs (`fx acp --log-file`): one file per
    /// session, `<label>.fx-acp.log`, because fx truncates the file it is
    /// given and a shared log keeps only the last session. Stdout is the
    /// protocol, so this is where fx's own diagnostics go.
    pub log_dir: Option<PathBuf>,
    /// A program that starts fx and normalizes its stdout (see [`harness`](Self::harness)).
    pub shim: Option<PathBuf>,
    /// A program and leading arguments fx (or the shim) is started through:
    /// the sandbox launcher, when the run is sandboxed.
    pub wrapper: Vec<String>,
    /// The user's browser and package caches (see
    /// [`crate::caches::user_caches`]), so that what the agent installs
    /// is found by `verify`, which runs with the user's own `HOME`.
    pub caches: Vec<(String, String)>,
}

/// The subcommand of the shim program that runs fx.
pub const SHIM_COMMAND: &str = "fx-shim";

/// One line of fx's ACP output, with what fx 0.0.14 says outside the
/// protocol put right: it ends a turn it refuses with the stop reason
/// `refused`, which the protocol calls `refusal`, and the client library
/// drops the connection on the unknown value.
pub fn normalize_line(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains("\"refused\"") {
        return std::borrow::Cow::Borrowed(line);
    }
    let Ok(mut json) = serde_json::from_str::<serde_json::Value>(line) else {
        return std::borrow::Cow::Borrowed(line);
    };
    match json.pointer_mut("/result/stopReason") {
        Some(reason) if reason == "refused" => {
            *reason = serde_json::Value::String("refusal".to_owned());
            std::borrow::Cow::Owned(json.to_string())
        }
        _ => std::borrow::Cow::Borrowed(line),
    }
}

impl FxLaunch {
    pub fn new(binary: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            home: home.into(),
            args: vec!["acp".to_owned()],
            log_dir: None,
            shim: None,
            wrapper: Vec::new(),
            caches: Vec::new(),
        }
    }

    /// The command line for one session: the pinned arguments, plus
    /// `--log-file <log_dir>/<label>.fx-acp.log` when a log folder is set and
    /// the arguments do not already name a log. The path is made absolute:
    /// fx 0.0.14 aborts at startup (`panic: reached unreachable code`) when
    /// it cannot open the log, and a relative path resolves against fx's own
    /// working directory.
    pub fn command_args(&self, label: &str) -> Vec<String> {
        let mut args = self.args.clone();
        if let Some(dir) = &self.log_dir
            && !args.iter().any(|a| a == "--log-file")
        {
            let log = dir.join(format!("{label}.fx-acp.log"));
            let log = std::path::absolute(&log).unwrap_or(log);
            args.push("--log-file".to_owned());
            args.push(log.display().to_string());
        }
        args
    }
}

/// fx as an [`AgentProfile`]: its profile (settings for each session's
/// model, the MCP servers and the links to the pinned skills) written
/// before every session,
/// `HOME` set to the profile, its upgrade check off (no network beyond
/// the engine) and the user's caches. With a `shim` (a program that runs
/// `shim fx-shim <fx> <args>` and passes fx's stdout through
/// [`normalize_line`]), fx is started through it.
#[derive(Clone, Debug)]
pub struct FxAgent {
    pub launch: FxLaunch,
    pub settings: FxSettings,
    pub mcp: Vec<ProfileMcpServer>,
    /// The pinned skills' folders, linked into `<home>/.agents/skills`.
    pub skills: Vec<PathBuf>,
}

impl AgentProfile for FxAgent {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Fx
    }

    fn config_name(&self) -> &'static str {
        "the fx profile"
    }

    fn program(&self) -> &Path {
        self.launch.shim.as_deref().unwrap_or(&self.launch.binary)
    }

    fn args(&self, spec: &SessionSpec) -> Vec<String> {
        let args = self.launch.command_args(&spec.label);
        match &self.launch.shim {
            Some(_) => [
                vec![
                    SHIM_COMMAND.to_owned(),
                    self.launch.binary.display().to_string(),
                ],
                args,
            ]
            .concat(),
            None => args,
        }
    }

    fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("HOME".to_owned(), self.launch.home.display().to_string()),
            ("FX_AUTO_UPGRADE".to_owned(), "0".to_owned()),
        ];
        env.extend(self.launch.caches.iter().cloned());
        env
    }

    fn wrapper(&self) -> &[String] {
        &self.launch.wrapper
    }

    fn write_config(&self, model: &SessionModel) -> io::Result<()> {
        write_settings(&self.launch.home, &self.settings.for_model(model))?;
        write_mcp(&self.launch.home, &self.mcp)?;
        link_skills(&self.launch.home.join(".agents/skills"), &self.skills)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_files_match_the_spike_layout() {
        let home = tempfile::tempdir().unwrap();
        let settings = FxSettings {
            provider: "sushi".into(),
            base_url: "http://127.0.0.1:4001/v1".into(),
            model: "Qwen3.8".into(),
            context_window: 131072,
            max_output_tokens: 16384,
            supports_vision: true,
            permission_mode: "ask".into(),
            effort: Some("medium".into()),
            skill_catalog: false,
        };
        let mcp = vec![ProfileMcpServer {
            name: "lease".into(),
            url: "http://127.0.0.1:4002/mcp".into(),
            operation_timeout_ms: 600_000,
        }];
        write_settings(home.path(), &settings).unwrap();
        write_mcp(home.path(), &mcp).unwrap();
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join(".fx/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            written["providers"]["sushi"]["base_url"],
            "http://127.0.0.1:4001/v1"
        );
        assert_eq!(
            written["providers"]["sushi"]["model_metadata"]["Qwen3.8"]["context_window"],
            131072
        );
        assert_eq!(written["models"]["sushi"], "Qwen3.8");
        assert_eq!(written["permission_mode"], "ask");
        assert_eq!(written["effort"], "medium");
        assert_eq!(written["auto_upgrade"], false);
        assert_eq!(written["context_limits"]["skill_catalog_bytes"], 0);
        let with_skills = FxSettings {
            skill_catalog: true,
            ..settings
        };
        assert!(with_skills.to_json().get("context_limits").is_none());
        let servers: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(home.path().join(".fx/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(servers["mcp"]["lease"]["operation_timeout_ms"], 600_000);
        assert_eq!(servers["mcp"]["lease"]["type"], "http");
    }

    /// Each session writes its model's thinking level as fx's effort, and
    /// none for `off` or no level.
    #[test]
    fn a_session_s_thinking_level_sets_fx_s_effort() {
        let settings = FxSettings {
            provider: "sushi".into(),
            base_url: "http://127.0.0.1:4001/v1".into(),
            model: "Qwen3.8".into(),
            context_window: 131072,
            max_output_tokens: 16384,
            supports_vision: false,
            permission_mode: "ask".into(),
            effort: Some("medium".into()),
            skill_catalog: false,
        };
        let model = |thinking: Option<&str>| SessionModel {
            name: "sushi/Qwen3.8".into(),
            id: "Qwen3.8".into(),
            context_window: 131072,
            supports_images: false,
            thinking: thinking.map(str::to_owned),
        };
        let effort = |thinking| settings.for_model(&model(thinking)).effort;
        assert_eq!(effort(Some("high")).as_deref(), Some("high"));
        assert_eq!(effort(Some("off")), None);
        assert_eq!(effort(None), None);
    }

    #[test]
    fn a_refused_turn_becomes_a_refusal_and_nothing_else_changes() {
        let refused = r#"{"jsonrpc":"2.0","id":7,"result":{"stopReason":"refused","usage":{"inputTokens":1}}}"#;
        let fixed: serde_json::Value = serde_json::from_str(&normalize_line(refused)).unwrap();
        assert_eq!(fixed["result"]["stopReason"], "refusal");
        assert_eq!(fixed["result"]["usage"]["inputTokens"], 1);
        for line in [
            r#"{"jsonrpc":"2.0","id":7,"result":{"stopReason":"end_turn"}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"text":""refused""}}"#,
            "not json \"refused\"",
        ] {
            assert_eq!(normalize_line(line), line);
        }
    }

    #[test]
    fn each_session_gets_its_own_fx_log() {
        let mut launch = FxLaunch::new("/usr/local/bin/fx", "/tmp/home");
        assert_eq!(launch.command_args("001-bootstrap"), vec!["acp"]);
        launch.log_dir = Some("/tmp/run/private".into());
        assert_eq!(
            launch.command_args("001-bootstrap"),
            vec![
                "acp",
                "--log-file",
                "/tmp/run/private/001-bootstrap.fx-acp.log"
            ]
        );
        assert_eq!(
            launch.command_args("002-builder-T001")[2],
            "/tmp/run/private/002-builder-T001.fx-acp.log",
            "each session gets its own log"
        );
        launch.args = vec!["acp".into(), "--log-file".into(), "/x".into()];
        assert_eq!(
            launch.command_args("003-reviewer-T001"),
            vec!["acp", "--log-file", "/x"]
        );
        launch.args = vec!["acp".into()];
        launch.log_dir = Some("rel".into());
        let args = launch.command_args("004-builder-T002");
        assert!(
            std::path::Path::new(&args[2]).is_absolute()
                && args[2].ends_with("rel/004-builder-T002.fx-acp.log"),
            "{args:?}"
        );
    }

    fn spec(label: &str) -> SessionSpec {
        SessionSpec {
            label: label.into(),
            role: None,
            cwd: "/work".into(),
            persist_dir: None,
            raw_log: None,
            thinking_log: None,
            stderr_log: None,
            model: SessionModel {
                name: "p/m".into(),
                id: "m".into(),
                context_window: 65536,
                supports_images: false,
                thinking: None,
            },
        }
    }

    #[test]
    fn fx_starts_through_the_shim_when_there_is_one() {
        let mut agent = FxAgent {
            launch: FxLaunch::new("/opt/fx", "/run/home"),
            settings: FxSettings {
                provider: "p".into(),
                base_url: "http://127.0.0.1:1/v1".into(),
                model: "m".into(),
                context_window: 65536,
                max_output_tokens: 16384,
                supports_vision: false,
                permission_mode: "ask".into(),
                effort: None,
                skill_catalog: false,
            },
            mcp: Vec::new(),
            skills: Vec::new(),
        };
        assert_eq!(agent.program(), Path::new("/opt/fx"));
        assert_eq!(agent.args(&spec("001-bootstrap")), ["acp"]);
        agent.launch.shim = Some("/opt/tenaz".into());
        assert_eq!(agent.program(), Path::new("/opt/tenaz"));
        assert_eq!(
            agent.args(&spec("001-bootstrap")),
            [SHIM_COMMAND, "/opt/fx", "acp"]
        );
    }
}
