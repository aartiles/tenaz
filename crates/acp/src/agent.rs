//! What every ACP agent Tenaz drives has in common (ADR 0027): a
//! configuration written for each session's model, a command line that puts
//! it in ACP mode, and an environment. Each agent is one [`AgentProfile`];
//! [`harness`] and [`configured`] turn any of them into a harness. What an
//! agent needs of the machine beyond that (its state folders, its
//! configuration files, the key variables it starts without) is its kind's,
//! in [`tenaz_core::agent_host`], since `init` and the sandbox need it
//! before any profile is built (ADR 0054).

use std::io;
use std::path::Path;
use std::sync::Arc;

use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::{HarnessInfo, SessionModel, SessionSpec};
use tenaz_core::session::UsageLimit;
use tenaz_core::util::wrap_command;

use crate::{AcpHarness, AgentEnv, ConfiguredHarness, McpEndpoint};

/// One ACP agent: how it starts and what it reads when it does.
pub trait AgentProfile: Send + Sync + 'static {
    /// The kind `run.json` records for it.
    fn kind(&self) -> HarnessKind;

    /// Its configuration as errors name it: `the fx profile`.
    fn config_name(&self) -> &'static str;

    /// The program started for every session, before the wrapper.
    fn program(&self) -> &Path;

    /// The arguments of one session's process, before the wrapper.
    fn args(&self, spec: &SessionSpec) -> Vec<String>;

    /// The environment it starts with (its isolated `HOME`, at least).
    fn env(&self) -> Vec<(String, String)>;

    /// The variables one session's process starts with besides
    /// [`Self::env`]: for an agent that reads its settings from its
    /// environment (Codex's adapter). None by default.
    fn session_env(&self, _spec: &SessionSpec) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The MCP servers offered in `session/new`: for an agent whose own
    /// configuration Tenaz does not write (Codex's adapter). None by
    /// default.
    fn session_mcp(&self) -> Vec<McpEndpoint> {
        Vec::new()
    }

    /// A program and leading arguments it is started through: the sandbox
    /// launcher, when the run is sandboxed.
    fn wrapper(&self) -> &[String];

    /// Writes its configuration for `model`, before a session on it starts.
    fn write_config(&self, model: &SessionModel) -> io::Result<()>;

    /// The usage limit `error`, an error the agent answered with, reports,
    /// when it is one: a subscription agent's profile tells its limit from
    /// its other errors, so the run waits for it to reset rather than
    /// counting a failure (ADR 0054). Other agents have none.
    fn usage_limit(&self, _error: &agent_client_protocol::Error) -> Option<UsageLimit> {
        None
    }
}

/// The agent as a subprocess per session, through its wrapper, reporting
/// `version`, started without its vendor's API key variables `key_vars`
/// it inherits, but with any the profile sets itself (ADR 0054; see
/// [`tenaz_core::agent_host`]). A subscription agent runs unmetered, as
/// its kind says.
pub fn harness(agent: Arc<dyn AgentProfile>, version: String, key_vars: Vec<String>) -> AcpHarness {
    let info = HarnessInfo {
        name: agent.kind().as_str().to_owned(),
        version,
    };
    let (program, _) = wrap_command(agent.wrapper(), agent.program(), Vec::new());
    let per_session = agent.clone();
    let env = AgentEnv::new(agent.env(), key_vars)
        .with_session(Arc::new(move |spec| per_session.session_env(spec)));
    let limits = agent.clone();
    let mcp = agent.session_mcp();
    let kind = agent.kind();
    AcpHarness::subprocess_with(
        info,
        program,
        Arc::new(move |spec| wrap_command(agent.wrapper(), agent.program(), agent.args(spec)).1),
        env,
    )
    .metered_as(kind)
    .with_mcp_servers(mcp)
    .with_usage_limit(Arc::new(move |error| limits.usage_limit(error)))
}

/// `acp` with the agent's configuration written for each session's model
/// before it starts, and now for the run's `first`.
pub fn configured(
    agent: Arc<dyn AgentProfile>,
    acp: AcpHarness,
    first: &SessionModel,
) -> io::Result<ConfiguredHarness> {
    let name = agent.config_name();
    ConfiguredHarness::new(
        acp,
        name,
        Arc::new(move |model| agent.write_config(model)),
        first,
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tenaz_core::ports::Harness as _;

    use super::*;

    /// An agent that is never started.
    struct Idle {
        program: PathBuf,
        wrapper: Vec<String>,
    }

    impl AgentProfile for Idle {
        fn kind(&self) -> HarnessKind {
            HarnessKind::OpenCode
        }
        fn config_name(&self) -> &'static str {
            "nothing"
        }
        fn program(&self) -> &Path {
            &self.program
        }
        fn args(&self, spec: &SessionSpec) -> Vec<String> {
            vec!["--session".to_owned(), spec.label.clone()]
        }
        fn env(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn wrapper(&self) -> &[String] {
            &self.wrapper
        }
        fn write_config(&self, _model: &SessionModel) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_harness_reports_the_agent_s_kind_and_version() {
        let agent: Arc<dyn AgentProfile> = Arc::new(Idle {
            program: "/opt/agent".into(),
            wrapper: Vec::new(),
        });
        let info = harness(agent, "1.19.5".into(), Vec::new()).info();
        assert_eq!(
            (info.name.as_str(), info.version.as_str()),
            ("opencode", "1.19.5")
        );
    }

    /// The profile's kind decides whether its agent runs unmetered: only a
    /// subscription agent's does (ADR 0054). A test of the wiring: the
    /// sessions' side is in `tests/fake_agent.rs`.
    #[test]
    fn only_a_subscription_agent_runs_unmetered() {
        let opencode: Arc<dyn AgentProfile> = Arc::new(Idle {
            program: "/opt/agent".into(),
            wrapper: Vec::new(),
        });
        let codex: Arc<dyn AgentProfile> = Arc::new(crate::codex::CodexAgent {
            binary: "/opt/codex-acp".into(),
            wrapper: Vec::new(),
            mcp: Vec::new(),
        });
        assert!(!harness(opencode, "1".into(), Vec::new()).unmetered);
        assert!(harness(codex, "1".into(), Vec::new()).unmetered);
    }

    /// Each session starts the agent's arguments for it, through the
    /// wrapper (the sandbox launcher) when there is one.
    #[cfg(unix)]
    #[tokio::test]
    async fn each_session_starts_its_arguments_through_the_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let argv = dir.path().join("argv");
        let recorder = dir.path().join("record");
        let record = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            argv.display()
        );
        tenaz_adapters::testing::write_executable(&recorder, &record);
        let agent: Arc<dyn AgentProfile> = Arc::new(Idle {
            program: "/opt/agent".into(),
            wrapper: vec![recorder.display().to_string(), "--sandboxed".into()],
        });
        let spec = SessionSpec {
            label: "001-builder-T001".into(),
            role: None,
            cwd: dir.path().to_path_buf(),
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
        };
        let opened = tenaz_adapters::testing::within(
            std::time::Duration::from_secs(10),
            harness(agent, "1".into(), Vec::new()).open(spec),
        )
        .await
        .expect("the launch ends");
        assert!(opened.is_err(), "the recorder is not an ACP agent");
        let args = std::fs::read_to_string(&argv).expect("the recorder ran");
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            ["--sandboxed", "/opt/agent", "--session", "001-builder-T001"]
        );
    }

    /// A minimal ACP agent over stdio that writes the names of its
    /// environment's variables to `$ENVFILE`.
    const ENV_AGENT: &str = r#"#!/bin/sh
env | cut -d= -f1 > "$ENVFILE"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[^,}]*' | head -1 | cut -d: -f2)
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s1"}}\n' "$id" ;;
  esac
done
"#;

    /// An agent that writes its environment's names to `envfile`, started
    /// with `key` set.
    struct Reporting {
        program: PathBuf,
        envfile: PathBuf,
        key: &'static str,
    }

    impl AgentProfile for Reporting {
        fn kind(&self) -> HarnessKind {
            HarnessKind::Acp
        }
        fn config_name(&self) -> &'static str {
            "nothing"
        }
        fn program(&self) -> &Path {
            &self.program
        }
        fn args(&self, _spec: &SessionSpec) -> Vec<String> {
            Vec::new()
        }
        fn env(&self) -> Vec<(String, String)> {
            vec![
                ("ENVFILE".to_owned(), self.envfile.display().to_string()),
                (self.key.to_owned(), "secret".to_owned()),
            ]
        }
        fn wrapper(&self) -> &[String] {
            &[]
        }
        fn write_config(&self, _model: &SessionModel) -> io::Result<()> {
            Ok(())
        }
    }

    /// The agent starts without the vendor's key variables it inherits,
    /// and with the rest of its environment, `HOME` included; it keeps one
    /// its profile sets, and every one without key variables (ADR 0054).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_agent_starts_without_its_vendor_s_keys() {
        // Cargo sets it for the test: an inherited variable, as a key is.
        // No test of this binary keeps it out process-wide.
        const KEY: &str = "CARGO_PKG_NAME";
        const SET: &str = "TENAZ_TEST_AGENT_SET_KEY";
        assert!(std::env::var_os(KEY).is_some());
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("agent.sh");
        tenaz_adapters::testing::write_executable(&program, ENV_AGENT);
        let envfile = dir.path().join("env.txt");
        let names = |key_vars: Vec<String>| {
            let agent: Arc<dyn AgentProfile> = Arc::new(Reporting {
                program: program.clone(),
                envfile: envfile.clone(),
                key: SET,
            });
            let spec = SessionSpec {
                label: "001-reviewer-T001".into(),
                role: None,
                cwd: dir.path().to_path_buf(),
                persist_dir: None,
                raw_log: None,
                thinking_log: None,
                stderr_log: None,
                model: SessionModel {
                    name: "vendor/m".into(),
                    id: "m".into(),
                    context_window: 65536,
                    supports_images: false,
                    thinking: None,
                },
            };
            let envfile = envfile.clone();
            async move {
                let _ = std::fs::remove_file(&envfile);
                let opened = tenaz_adapters::testing::within(
                    std::time::Duration::from_secs(10),
                    harness(agent, "1".into(), key_vars).open(spec),
                )
                .await
                .expect("the handshake ends");
                opened.expect("the handshake succeeds");
                let names = std::fs::read_to_string(&envfile).unwrap();
                names.lines().map(str::to_owned).collect::<Vec<_>>()
            }
        };
        let kept = names(Vec::new()).await;
        assert!(kept.iter().any(|n| n == KEY), "{kept:?}");
        let dropped = names(vec![KEY.to_owned(), SET.to_owned()]).await;
        assert!(!dropped.iter().any(|n| n == KEY), "{dropped:?}");
        for name in ["HOME", "ENVFILE", SET] {
            assert!(dropped.iter().any(|n| n == name), "{name}: {dropped:?}");
        }
    }
}
