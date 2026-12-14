//! The ACP harness adapter: runs an ACP agent (fx, `OpenCode`, Qwen Code
//! or `dsh`) as a subprocess and turns its session updates into the
//! runner's session events. Token usage per request comes from the engine
//! proxy when one is wired in, because ACP reports usage only once per
//! turn.

pub mod agent;
pub mod caches;
pub mod codex;
pub mod dsh;
pub mod fx;
pub mod generic;
pub mod opencode;
pub mod qwen;
mod session;
mod translate;

use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_client_protocol::schema::v1::{HttpHeader, McpServer, McpServerHttp};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client, DynConnectTo, LineDirection};
use async_trait::async_trait;
use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::{Harness, HarnessError, HarnessInfo, Session, SessionModel, SessionSpec};
use tenaz_core::session::UsageLimit;

pub use session::{EngineObservation, ObservationFeed, stop_reason_for_finish};
pub use translate::Translator;

/// Builds a fresh transport to the agent for every session.
pub type Connector = Arc<dyn Fn(&SessionSpec) -> DynConnectTo<Client> + Send + Sync>;

/// The command-line arguments of one session's agent process.
pub type ArgsFor = Arc<dyn Fn(&SessionSpec) -> Vec<String> + Send + Sync>;

/// The usage limit an error the agent answered with reports, when it is
/// one ([`agent::AgentProfile::usage_limit`], ADR 0054).
pub type UsageLimitCheck =
    Arc<dyn Fn(&agent_client_protocol::Error) -> Option<UsageLimit> + Send + Sync>;

/// The variables one session's agent process is given besides the ones
/// every session's is ([`agent::AgentProfile::session_env`]).
pub type SessionEnv = Arc<dyn Fn(&SessionSpec) -> Vec<(String, String)> + Send + Sync>;

/// The environment an agent starts with: the variables it is given, for
/// every session and for each one, and the inherited ones it starts
/// without (its vendor's API keys, ADR 0054) besides the ones every
/// process is started without (ADR 0049).
#[derive(Clone, Default)]
pub struct AgentEnv {
    set: Vec<(String, String)>,
    per_session: Option<SessionEnv>,
    unset: Vec<String>,
}

impl std::fmt::Debug for AgentEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentEnv")
            .field("set", &self.set)
            .field("per_session", &self.per_session.is_some())
            .field("unset", &self.unset)
            .finish()
    }
}

impl AgentEnv {
    /// The variables `set`, without the inherited ones `unset`; a name in
    /// both is set: `env -u` would remove it too.
    pub fn new(set: Vec<(String, String)>, unset: Vec<String>) -> Self {
        Self {
            set,
            per_session: None,
            unset,
        }
    }

    /// The same, with the variables `per_session` gives each session.
    #[must_use]
    pub fn with_session(mut self, per_session: SessionEnv) -> Self {
        self.per_session = Some(per_session);
        self
    }

    /// The variables the session `spec` is started with, and the
    /// inherited ones it starts without: none that it is given.
    fn for_session(&self, spec: &SessionSpec) -> (Vec<(String, String)>, Vec<String>) {
        let mut vars = self.set.clone();
        if let Some(per_session) = &self.per_session {
            vars.extend(per_session(spec));
        }
        let unset = self
            .unset
            .iter()
            .filter(|name| !vars.iter().any(|(given, _)| given == *name))
            .cloned()
            .collect();
        (vars, unset)
    }
}

/// An MCP server offered to every session: the runner's media server or
/// one of the user's own (ADR 0032).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpEndpoint {
    pub name: String,
    pub url: String,
}

/// The harness. It runs the model its agent is set up with, or the one its
/// per-session arguments name (Qwen Code). Each agent is wrapped in a
/// [`ConfiguredHarness`], which writes its configuration for the session's
/// model.
#[derive(Clone)]
pub struct AcpHarness {
    info: HarnessInfo,
    connector: Connector,
    mcp_servers: Vec<McpEndpoint>,
    session_meta: Option<serde_json::Map<String, serde_json::Value>>,
    observations: Option<ObservationFeed>,
    /// Its agent is a subscription's, which talks to its vendor's own
    /// backend (ADR 0054), as [`Self::metered_as`] sets.
    unmetered: bool,
    /// Tells the agent's usage limit from its other errors (ADR 0054).
    usage_limit: Option<UsageLimitCheck>,
}

impl std::fmt::Debug for AcpHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpHarness")
            .field("info", &self.info)
            .field("mcp_servers", &self.mcp_servers)
            .finish_non_exhaustive()
    }
}

impl AcpHarness {
    /// A harness over any ACP transport factory.
    pub fn new(info: HarnessInfo, connector: Connector) -> Self {
        Self {
            info,
            connector,
            mcp_servers: Vec::new(),
            session_meta: None,
            observations: None,
            unmetered: false,
            usage_limit: None,
        }
    }

    /// A harness that spawns `command args...` with `env` for every session.
    pub fn subprocess(
        info: HarnessInfo,
        command: impl Into<std::path::PathBuf>,
        args: Vec<String>,
        env: Vec<(String, String)>,
    ) -> Self {
        let env = AgentEnv::new(env, Vec::new());
        Self::subprocess_with(info, command, Arc::new(move |_| args.clone()), env)
    }

    /// A harness that spawns `command` with per-session arguments and
    /// `env`. The agent's stderr is appended to the session's stderr log,
    /// so a crash leaves its diagnostics behind.
    pub fn subprocess_with(
        info: HarnessInfo,
        command: impl Into<std::path::PathBuf>,
        args_for: ArgsFor,
        env: AgentEnv,
    ) -> Self {
        let command = command.into();
        let connector: Connector = Arc::new(move |spec: &SessionSpec| {
            let (vars, unset) = env.for_session(spec);
            // The library cannot remove an inherited variable: `env -u`
            // leaves the keys out (ADRs 0049, 0054). An agent that is not
            // found is started as it is, to fail as a spawn and start nothing.
            let wrapper = tenaz_core::child_env::env_wrapper_without(&unset);
            let found = (!wrapper.is_empty())
                .then(|| located(&command, &vars))
                .flatten();
            let (program, args) = match found {
                Some(found) => tenaz_core::util::wrap_command(&wrapper, &found, args_for(spec)),
                None => (command.clone(), args_for(spec)),
            };
            let config = AcpAgentConfig::new(program).args(args).envs(vars);
            let agent = AcpAgent::new(config);
            let agent = match spec.stderr_log.clone() {
                Some(log) => agent.with_debug(move |line, direction| {
                    if direction == LineDirection::Stderr {
                        append_line(&log, line);
                    }
                }),
                None => agent,
            };
            DynConnectTo::new(agent)
        });
        Self::new(info, connector)
    }

    /// MCP servers passed in `session/new`.
    #[must_use]
    pub fn with_mcp_servers(mut self, servers: Vec<McpEndpoint>) -> Self {
        self.mcp_servers = servers;
        self
    }

    /// Extra `_meta` for `session/new` (for fx: `{"fx": {"profileMcpServers": true}}`).
    #[must_use]
    pub fn with_session_meta(mut self, meta: serde_json::Map<String, serde_json::Value>) -> Self {
        self.session_meta = Some(meta);
        self
    }

    /// Per-request usage and engine errors observed by the proxy. With a
    /// feed, every engine request becomes a turn of the session; without
    /// it, a whole prompt is one turn with the agent's own usage figure.
    #[must_use]
    pub fn with_observations(mut self, feed: ObservationFeed) -> Self {
        self.observations = Some(feed);
        self
    }

    /// Metered as an agent of `kind` is. A subscription agent
    /// ([`HarnessKind::is_subscription`]) talks to its vendor's own
    /// backend, past the proxy: it gets no feed, its figure is its context
    /// (ADR 0054), and its `usage` is what its answer to each prompt says
    /// it spent (`AgentSpent`, ADR 0057).
    #[must_use]
    pub fn metered_as(mut self, kind: HarnessKind) -> Self {
        self.unmetered = kind.is_subscription();
        self
    }

    /// Errors of the agent that `check` finds a usage limit in are
    /// reported (ADR 0054): one that ends a prompt as a
    /// [`tenaz_core::session::SessionEvent::QuotaExhausted`], and one that
    /// refuses `session/new` as the open's
    /// [`tenaz_core::ports::HarnessError::UsageLimit`].
    #[must_use]
    pub fn with_usage_limit(mut self, check: UsageLimitCheck) -> Self {
        self.usage_limit = Some(check);
        self
    }

    fn mcp_servers(&self) -> Vec<McpServer> {
        self.mcp_servers
            .iter()
            .map(|s| {
                McpServer::Http(
                    McpServerHttp::new(s.name.clone(), s.url.clone())
                        .headers(Vec::<HttpHeader>::new()),
                )
            })
            .collect()
    }
}

/// An MCP server written into an agent's own configuration, which accepts
/// a time limit as long as a media job's; a server passed in `session/new`
/// gets the agent's default limit.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProfileMcpServer {
    pub name: String,
    pub url: String,
    pub operation_timeout_ms: u64,
}

/// Writes an agent's configuration for one session's model.
pub type WriteConfig = Arc<dyn Fn(&SessionModel) -> io::Result<()> + Send + Sync>;

/// An ACP agent that reads its configuration when it starts, with that
/// configuration written for each session's model first. Sessions run one
/// after another, so one configuration holds the model of the session that
/// is starting.
pub struct ConfiguredHarness {
    acp: AcpHarness,
    /// What `write` writes, for its errors: `the OpenCode configuration`.
    what: &'static str,
    write: WriteConfig,
}

impl std::fmt::Debug for ConfiguredHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfiguredHarness")
            .field("acp", &self.acp)
            .field("what", &self.what)
            .finish_non_exhaustive()
    }
}

impl ConfiguredHarness {
    /// `acp` with `write` run before each session, and once now for the
    /// run's model `first`, so a configuration that cannot be written
    /// stops the run before its first session. `what` names it in errors.
    pub fn new(
        acp: AcpHarness,
        what: &'static str,
        write: WriteConfig,
        first: &SessionModel,
    ) -> io::Result<Self> {
        write(first).map_err(|e| io::Error::new(e.kind(), cannot_write(what, &e)))?;
        Ok(Self { acp, what, write })
    }
}

/// The error of a configuration that could not be written.
fn cannot_write(what: &str, error: &io::Error) -> String {
    format!("cannot write {what}: {error}")
}

#[async_trait]
impl Harness for ConfiguredHarness {
    fn info(&self) -> HarnessInfo {
        self.acp.info()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        (self.write)(&spec.model).map_err(|e| HarnessError::Spawn(cannot_write(self.what, &e)))?;
        self.acp.open(spec).await
    }
}

/// The executable `program` names, as a spawn with `env` would find it:
/// itself when it is a path, else the first of that name on `PATH`.
fn located(program: &Path, env: &[(String, String)]) -> Option<PathBuf> {
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.components().count() > 1 {
        return executable(program).then(|| program.to_path_buf());
    }
    let path = env
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value.into())
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| executable(candidate))
}

/// The opening of the request in which `harness` asks the engine to
/// summarize its conversation, for the agents whose request the engine
/// proxy refuses (ADRs 0022 and 0030); `None` for the others.
pub fn compaction_prompt(harness: HarnessKind) -> Option<&'static str> {
    match harness {
        HarnessKind::Qwen => Some(qwen::COMPACTION_PROMPT),
        HarnessKind::Dsh => Some(dsh::COMPACTION_PROMPT),
        HarnessKind::Fx
        | HarnessKind::Pi
        | HarnessKind::OpenCode
        | HarnessKind::Acp
        | HarnessKind::Fake
        // Its requests never reach the proxy (ADR 0054).
        | HarnessKind::Codex => None,
    }
}

/// The first line of `<binary> --version`, trimmed: how every agent Tenaz
/// drives, Pi included, reports its version.
pub fn agent_version(binary: &Path) -> io::Result<String> {
    let mut command = tenaz_core::child_env::command(binary);
    let output = command.arg("--version").output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{} --version exited with {}",
            binary.display(),
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned())
}

/// Puts the pinned skills `targets` (absolute paths to their folders) in
/// `dir`, an agent's own skill folder in its isolated `HOME`, as links
/// named after each folder. Links from an earlier run or session are
/// replaced.
pub(crate) fn link_skills(dir: &Path, targets: &[std::path::PathBuf]) -> io::Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)
            .map_err(|e| context(&e, "cannot clear the agent's skill folder"))?;
    }
    if targets.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| context(&e, "cannot create the agent's skill folder"))?;
    for target in targets {
        let name = target.file_name().unwrap_or(target.as_os_str());
        std::os::unix::fs::symlink(target, dir.join(name)).map_err(|e| {
            context(
                &e,
                &format!("cannot link the skill {}", name.to_string_lossy()),
            )
        })?;
    }
    Ok(())
}

/// `error` with `what` in front.
fn context(error: &io::Error, what: &str) -> io::Error {
    io::Error::new(error.kind(), format!("{what}: {error}"))
}

/// Writes `value` as pretty JSON to `path`, creating its folder.
pub(crate) fn write_json(path: &Path, value: &serde_json::Value) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)
}

/// Appends one line to a log file, creating it; errors are ignored (a lost
/// diagnostic line must never stop a session).
pub(crate) fn append_line(path: &std::path::Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

#[async_trait]
impl Harness for AcpHarness {
    fn info(&self) -> HarnessInfo {
        self.info.clone()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        let transport = (self.connector)(&spec);
        let session = session::AcpSession::open(
            transport,
            spec,
            self.mcp_servers(),
            self.session_meta.clone(),
            session::Figures {
                feed: self
                    .observations
                    .as_ref()
                    .filter(|_| !self.unmetered)
                    .map(tokio::sync::broadcast::Sender::subscribe),
                translator: if self.unmetered {
                    translate::Translator::unmetered()
                } else {
                    translate::Translator::new()
                },
                usage_limit: self.usage_limit.clone(),
            },
        )
        .await?;
        Ok(Box::new(session))
    }
}

#[cfg(test)]
mod tests {
    use tenaz_adapters::testing::write_executable;

    use super::*;

    /// A variable a session is given is never also removed, whether every
    /// session or that one alone is given it: `env -u` would remove it.
    #[test]
    fn a_session_starts_with_every_variable_it_is_given() {
        let spec = SessionSpec {
            label: "001-builder-T001".into(),
            role: None,
            cwd: "/p".into(),
            persist_dir: None,
            raw_log: None,
            thinking_log: None,
            stderr_log: None,
            model: SessionModel {
                name: "codex/gpt-5.5".into(),
                id: "gpt-5.5".into(),
                context_window: 400_000,
                supports_images: false,
                thinking: None,
            },
        };
        let var = |name: &str| (name.to_owned(), "1".to_owned());
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let env = AgentEnv::new(vec![var("ALWAYS")], names(&["ALWAYS", "PER", "KEY"]))
            .with_session(Arc::new(move |spec: &SessionSpec| {
                vec![("PER".to_owned(), spec.model.id.clone())]
            }));
        let (vars, unset) = env.for_session(&spec);
        assert_eq!(
            vars,
            [var("ALWAYS"), ("PER".to_owned(), "gpt-5.5".to_owned())]
        );
        assert_eq!(unset, ["KEY"]);
    }

    #[test]
    fn the_pinned_skills_replace_those_of_an_earlier_run() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("home/.qwen/skills");
        std::fs::create_dir_all(skills.join("old")).unwrap();
        let rust = dir.path().join(".tenaz/skills/rust");
        link_skills(&skills, std::slice::from_ref(&rust)).unwrap();
        let names: Vec<_> = std::fs::read_dir(&skills)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["rust"]);
        assert_eq!(std::fs::read_link(skills.join("rust")).unwrap(), rust);
    }

    #[test]
    fn the_version_is_the_first_line_of_the_agent_s_answer_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("agent");
        write_executable(&agent, "#!/bin/sh\nprintf '  1.2.3\\nextra\\n'\n");
        assert_eq!(agent_version(&agent).unwrap(), "1.2.3");
    }

    #[test]
    fn an_agent_that_fails_has_no_version() {
        assert!(agent_version(Path::new("false")).is_err());
    }

    #[test]
    fn a_missing_agent_has_no_version() {
        assert!(agent_version(Path::new("/nonexistent/agent")).is_err());
    }
}
