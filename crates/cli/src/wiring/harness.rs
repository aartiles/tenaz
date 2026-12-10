//! The harness of a run, built from the ledger: each kind writes its own
//! configuration into the project (ADR 0019) and is launched through the
//! sandbox when the run has one.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tenaz_acp::agent::{self, AgentProfile};
use tenaz_acp::codex::CodexAgent;
use tenaz_acp::dsh::{DshAgent, DshLaunch, DshPatch};
use tenaz_acp::fx::{FxAgent, FxLaunch, FxSettings};
use tenaz_acp::generic::{GenericAgent, SessionFacts};
use tenaz_acp::opencode::{OpenCodeAgent, OpenCodeConfig, OpenCodeLaunch};
use tenaz_acp::qwen::{QwenAgent, QwenLaunch, QwenSettings};
use tenaz_acp::{AcpHarness, EngineObservation, McpEndpoint, ProfileMcpServer};
use tenaz_core::agent_host::AgentHost;
use tenaz_core::effort::reasoning_effort;
use tenaz_core::ledger::{HarnessKind, ModelConfig, SkillPin};
use tenaz_core::params::RunParams;
use tenaz_core::ports::Harness;
use tenaz_core::project::Project;
use tenaz_core::role::Role;
use tenaz_core::testing::ScriptedHarness;
use tenaz_pi::PiLaunch;

use super::HarnessOptions;

/// What the harnesses are built from; each takes the part it needs.
pub(super) struct HarnessInputs<'a> {
    pub(super) project: &'a Project,
    pub(super) config: &'a ModelConfig,
    pub(super) options: &'a HarnessOptions,
    pub(super) media_timeout: Duration,
    /// The proxy's base URL, or the engine's with `--no-proxy`.
    pub(super) base_url: String,
    pub(super) mcp_endpoints: &'a [McpEndpoint],
    pub(super) skills: &'a [SkillPin],
    /// The run's parameters: whether the agent finds skills itself, where
    /// `verify` is, and the output limit of a reply (ADR 0041).
    pub(super) params: &'a RunParams,
    pub(super) feed: &'a tokio::sync::broadcast::Sender<EngineObservation>,
    /// The sandbox launcher, when the run is sandboxed.
    pub(super) wrapper: &'a [String],
    /// The user's browser and package caches, for an agent with an
    /// isolated `HOME` (see [`user_caches`]).
    pub(super) caches: &'a [(String, String)],
    /// What each kind's agent needs of the machine: its key variables are
    /// left out of its environment (ADR 0054). [`AgentHost::of`] for the
    /// user, but in tests.
    pub(super) agent_host: &'a dyn Fn(HarnessKind) -> AgentHost,
}

impl HarnessInputs<'_> {
    /// The run's MCP servers as an agent's own configuration lists them,
    /// with the media time limit.
    fn profile_mcp(&self) -> Vec<ProfileMcpServer> {
        let timeout_ms = u64::try_from(self.media_timeout.as_millis()).unwrap_or(u64::MAX);
        self.mcp_endpoints
            .iter()
            .map(|e| ProfileMcpServer {
                name: e.name.clone(),
                url: e.url.clone(),
                operation_timeout_ms: timeout_ms,
            })
            .collect()
    }

    /// The agent's isolated `HOME`, `<name>` in the private folder.
    fn home(&self, name: &str) -> PathBuf {
        self.project.private_dir().join(name)
    }

    /// Every ACP agent the same way: launched as `agent` says without its
    /// kind's key variables, fed the engine's observations, given `meta` in
    /// `session/new`, with its configuration (the links to the pinned
    /// skills included, for an agent that takes them) written for the
    /// run's model: a home that cannot be written stops the run here, not
    /// in its first session. The agent writes it again before every
    /// session, so a shell command that removed the private folder does
    /// not leave the next one without it.
    fn acp_agent(
        &self,
        agent: Arc<dyn AgentProfile>,
        meta: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> anyhow::Result<Arc<dyn Harness>> {
        let key_vars = (self.agent_host)(self.config.harness).key_vars;
        let version = self.config.harness_version.clone();
        let mut acp: AcpHarness =
            agent::harness(agent.clone(), version, key_vars).with_observations(self.feed.clone());
        if self.options.unmetered {
            acp = acp.unmetered();
        }
        if let Some(meta) = meta {
            acp = acp.with_session_meta(meta);
        }
        let configured = agent::configured(agent, acp, &self.config.run_model())?;
        Ok(Arc::new(configured))
    }

    /// The pinned skills' folders, `.tenaz/skills/<name>`, made absolute:
    /// an agent links them into its own home.
    fn skill_folders(&self) -> Vec<PathBuf> {
        self.skills
            .iter()
            .map(|skill| {
                let folder = self.project.tenaz_dir().join("skills").join(&skill.name);
                std::path::absolute(&folder).unwrap_or(folder)
            })
            .collect()
    }

    /// Warns that the agent, which takes no skills, is not given the
    /// pinned ones.
    fn warn_no_skills(&self) {
        if !self.skills.is_empty() {
            tracing::warn!("{} is not given the pinned skills", self.config.harness);
        }
    }
}

/// The harness named in the ledger: fx, `OpenCode` or Qwen Code over ACP
/// with their configuration written into the project, Pi in RPC mode with
/// the pinned skills, or the scripted fake (writing `verify` where the run
/// expects it).
pub(super) fn build_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    match inputs.config.harness {
        // The scripted harness writes from inside Tenaz: there is no process to sandbox.
        HarnessKind::Fake => Ok(Arc::new(ScriptedHarness {
            verify_path: Some(inputs.params.verify_path().to_owned()),
            ..ScriptedHarness::every_recovery()
        })),
        HarnessKind::Pi => pi_harness(inputs),
        HarnessKind::Fx => fx_harness(inputs),
        HarnessKind::OpenCode => opencode_harness(inputs),
        HarnessKind::Qwen => qwen_harness(inputs),
        HarnessKind::Dsh => dsh_harness(inputs),
        HarnessKind::Acp => generic_harness(inputs),
        HarnessKind::Codex => codex_harness(inputs),
    }
}

/// Pi with an agent directory of its own pointing it at the proxy (or the
/// engine); the media MCP server is not on its path.
fn pi_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let config = inputs.config;
    let agent_dir = inputs.home("pi-agent");
    let user_models = tenaz_pi::models::default_models_path();
    let models = pi_models(config, &inputs.base_url, inputs.params.max_output_tokens);
    let files = write_pi_agent(&agent_dir, &models, user_models.as_deref())?;
    let launch = PiLaunch::new(&inputs.options.bin, models.run_name())
        .other_models(models.other_names())
        .thinking(
            config
                .thinking
                .clone()
                .unwrap_or_else(|| "medium".to_owned()),
        )
        .skills(inputs.skill_folders())
        .agent_dir(files)
        .discover_skills(inputs.params.agent_skills)
        .wrapper(inputs.wrapper.to_vec());
    Ok(Arc::new(launch.harness(config.harness_version.clone())))
}

/// fx with its profile in `fx-home` in the private folder.
fn fx_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let HarnessInputs {
        project,
        config,
        skills,
        params,
        ..
    } = *inputs;
    let home = inputs.home("fx-home");
    let settings = FxSettings {
        provider: provider(config),
        base_url: inputs.base_url.clone(),
        model: config.id.clone(),
        context_window: config.context_window,
        max_output_tokens: params.output_limit(),
        supports_vision: config.supports_images(),
        permission_mode: "ask".to_owned(),
        // Each session's, from its model's thinking level.
        effort: None,
        skill_catalog: params.agent_skills || !skills.is_empty(),
    };
    if !skills.is_empty() && !params.agent_skills {
        tracing::warn!(
            "fx lists the pinned skills, and with them any skills it finds in the folders \
             above the project; Pi loads only the pinned ones"
        );
    }
    let mut launch = FxLaunch::new(&inputs.options.bin, &home);
    launch.args.clone_from(&inputs.options.fx_args);
    launch.log_dir = Some(project.private_dir());
    // fx is started through this binary, which puts right what fx
    // says outside the protocol (see tenaz_acp::fx::normalize_line).
    launch.shim = std::env::current_exe().ok();
    launch.wrapper = inputs.wrapper.to_vec();
    launch.caches = inputs.caches.to_vec();
    // Profile servers accept a long operation timeout; servers passed in session/new are cut at 60 s.
    let meta = (!inputs.mcp_endpoints.is_empty()).then(|| {
        serde_json::json!({ "fx": { "profileMcpServers": true } })
            .as_object()
            .cloned()
            .unwrap_or_default()
    });
    inputs.acp_agent(
        Arc::new(FxAgent {
            launch,
            settings,
            mcp: inputs.profile_mcp(),
            skills: inputs.skill_folders(),
        }),
        meta,
    )
}

/// `OpenCode` with its configuration in `opencode-home` in the private folder.
fn opencode_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let config = inputs.config;
    let home = inputs.home("opencode-home");
    let opencode = OpenCodeConfig {
        provider: provider(config),
        mcp: inputs.profile_mcp(),
        base_url: inputs.base_url.clone(),
        model: config.id.clone(),
        context_window: config.context_window,
        max_output_tokens: inputs.params.output_limit(),
        supports_images: config.supports_images(),
        skills: allowed_skills(inputs.skills, inputs.params.agent_skills),
    };
    let mut launch = OpenCodeLaunch::new(&inputs.options.bin, &home);
    launch.wrapper = inputs.wrapper.to_vec();
    // npm's cache is the user's (their own setting, else `~/.npm`). The
    // sandbox lets the agent write `~/.npm` by default: a cache of their
    // own, or a `sandboxAllowWrite` without `~/.npm`, must be added there
    // or OpenCode cannot install its plugin package and start.
    launch.caches = inputs.caches.to_vec();
    inputs.acp_agent(
        Arc::new(OpenCodeAgent {
            launch,
            config: opencode,
            skills: inputs.skill_folders(),
        }),
        None,
    )
}

/// Qwen Code with its settings in `qwen-home` in the private folder.
fn qwen_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let home = inputs.home("qwen-home");
    let settings = QwenSettings {
        context_window: inputs.config.context_window,
        mcp: inputs.profile_mcp(),
        discover_skills: inputs.params.agent_skills,
    };
    let mut launch = QwenLaunch::new(&inputs.options.bin, &home, inputs.base_url.clone());
    launch.wrapper = inputs.wrapper.to_vec();
    launch.caches = inputs.caches.to_vec();
    inputs.acp_agent(
        Arc::new(QwenAgent {
            launch,
            settings,
            skills: inputs.skill_folders(),
        }),
        None,
    )
}

/// `DeepSeek` Harness with its patch and its own `DSH_HOME` in
/// `dsh-home` in the private folder. It is given neither the media MCP server nor
/// the pinned skills yet (see Known gaps in docs/COMPATIBILITY.md).
fn dsh_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let config = inputs.config;
    let home = inputs.home("dsh-home");
    let patch = DshPatch {
        base_url: inputs.base_url.clone(),
        model: config.id.clone(),
        context_window: config.context_window,
        max_output_tokens: inputs.params.output_limit(),
        supports_images: config.supports_images(),
        // Each session's, from its model's thinking level.
        effort: None,
    };
    // The user's own servers never get here: init and run refuse them for
    // dsh (tenaz_core::mcp_servers::check_servers).
    if !inputs.mcp_endpoints.is_empty() {
        tracing::warn!("dsh is not given the media tools");
    }
    let mut launch = DshLaunch::new(&inputs.options.bin, &home);
    launch.wrapper = inputs.wrapper.to_vec();
    launch.caches = inputs.caches.to_vec();
    inputs.warn_no_skills();
    inputs.acp_agent(Arc::new(DshAgent { launch, patch }), None)
}

/// The user's ACP command, told about each session in
/// `acp-session.json` in the private folder; it keeps the user's `HOME`.
fn generic_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let agent = GenericAgent {
        binary: inputs.options.bin.clone(),
        args: inputs.options.acp_args.clone(),
        session_file: inputs.project.private_dir().join("acp-session.json"),
        facts: SessionFacts {
            base_url: inputs.base_url.clone(),
            max_output_tokens: inputs.params.output_limit(),
            mcp_servers: inputs.mcp_endpoints.to_vec(),
        },
        wrapper: inputs.wrapper.to_vec(),
    };
    inputs.warn_no_skills();
    inputs.acp_agent(Arc::new(agent), None)
}

/// Codex CLI's ACP adapter, signed in by the user (ADR 0054): it keeps
/// the user's `HOME` and its sign-in there, talks to `OpenAI` past the
/// proxy, and is offered the run's MCP servers in `session/new`. It takes
/// no skills.
fn codex_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let agent = CodexAgent {
        binary: inputs.options.bin.clone(),
        wrapper: inputs.wrapper.to_vec(),
        mcp: inputs.mcp_endpoints.to_vec(),
    };
    inputs.warn_no_skills();
    inputs.acp_agent(Arc::new(agent), None)
}

/// The user's browser and package caches, for an agent with an isolated
/// `HOME` (see [`tenaz_acp::caches::user_caches`]).
pub(super) fn user_caches() -> Vec<(String, String)> {
    std::env::home_dir().map_or_else(Vec::new, |home| {
        tenaz_acp::caches::user_caches(
            &home,
            |name| std::env::var(name).ok(),
            cfg!(target_os = "macos"),
        )
    })
}

/// The provider name the harness's configuration uses.
fn provider(config: &ModelConfig) -> String {
    config
        .provider
        .clone()
        .unwrap_or_else(|| "engine".to_owned())
}

/// The skills `OpenCode` may load: only the pinned ones, unless the run
/// lets the agent load every skill it finds (`agentSkills`).
fn allowed_skills(skills: &[SkillPin], agent_skills: bool) -> Option<Vec<String>> {
    (!agent_skills).then(|| skills.iter().map(|s| s.name.clone()).collect())
}

/// Writes Pi's agent directory for the run's models, the run's own first
/// and each role's model once with its own window and inputs (ADR 0011),
/// keeping what the user's `models` file (`user_models`) has for them; the
/// files, which the harness writes again before each session.
pub(super) fn write_pi_agent(
    agent_dir: &Path,
    models: &tenaz_pi::models::AgentModels,
    user_models: Option<&Path>,
) -> anyhow::Result<tenaz_pi::AgentDir> {
    let template = user_models.and_then(|path| pi_template(path, models));
    let files = tenaz_pi::AgentDir::new(agent_dir, models, template);
    files.write().context("cannot write Pi's agent directory")?;
    Ok(files)
}

/// The run's models as Pi's `models.json` describes them, on the run's
/// provider at `base_url`, with the run's output limit if it sets one.
pub(super) fn pi_models(
    config: &ModelConfig,
    base_url: &str,
    max_output_tokens: Option<NonZeroU64>,
) -> tenaz_pi::models::AgentModels {
    let model = |id: &str, context_window, input: &[String]| tenaz_pi::models::AgentModel {
        id: id.to_owned(),
        context_window,
        input: input.to_vec(),
        reasoning: reasons(config, id),
    };
    let mut others: Vec<tenaz_pi::models::AgentModel> = Vec::new();
    for role in config.role_models.values() {
        if role.id != config.id && others.iter().all(|m| m.id != role.id) {
            others.push(model(&role.id, role.context_window, &role.input));
        }
    }
    tenaz_pi::models::AgentModels {
        provider: config
            .provider
            .clone()
            .or_else(|| config.model.split_once('/').map(|(p, _)| p.to_owned()))
            .unwrap_or_else(|| "engine".to_owned()),
        base_url: base_url.to_owned(),
        run: model(&config.id, config.context_window, &config.input),
        others,
        max_output_tokens,
    }
}

/// Whether the model `id` is asked to reason: when a session on it asks
/// for an effort, the preflight (on the run's model, at the run's level)
/// or a role's.
fn reasons(config: &ModelConfig, id: &str) -> bool {
    std::iter::once(config.run_model())
        .chain(Role::ALL.map(|role| config.model_for(role)))
        .any(|model| model.id == id && reasoning_effort(model.thinking.as_deref()).is_some())
}

/// The user's own settings for `models`, when their Pi `models` file at
/// `path` lists them; the file is optional, so a broken one is only logged.
fn pi_template(
    path: &Path,
    models: &tenaz_pi::models::AgentModels,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    tenaz_pi::models::provider_template(path, &models.provider, &models.ids())
        .inspect_err(|error| tracing::warn!(%error, "ignoring Pi's models.json"))
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use tenaz_adapters::testing::within;

    use super::*;
    use crate::wiring::role_harnesses::build_harnesses;
    use tenaz_core::role_harnesses::RoleHarness;

    fn pin(name: &str) -> SkillPin {
        SkillPin {
            name: name.to_owned(),
            source: String::new(),
            sha256: String::new(),
            files: 1,
        }
    }

    /// Builds the harness `kind` names for a project in `dir`, with the
    /// skills `skills`.
    fn build(dir: &Path, kind: HarnessKind, skills: &[SkillPin]) -> anyhow::Result<()> {
        let extras = Extras {
            skills,
            ..Extras::default()
        };
        build_with(dir, kind, &extras).map(|_| ())
    }

    /// What a test gives the harness besides its kind: skills, MCP
    /// servers, the sandbox launcher (`wrapper`) and the user's caches.
    #[derive(Default)]
    struct Extras<'a> {
        skills: &'a [SkillPin],
        mcp_endpoints: &'a [McpEndpoint],
        wrapper: &'a [String],
        caches: &'a [(String, String)],
        max_output_tokens: Option<NonZeroU64>,
        role_harnesses: &'a [(Role, HarnessKind)],
        /// Every role harness talks to its vendor's backend (ADR 0054).
        unmetered: bool,
        /// What each kind's agent needs of the machine; none by default.
        agent_host: Option<fn(HarnessKind) -> AgentHost>,
    }

    /// The same, with `extras`.
    fn build_with(
        dir: &Path,
        kind: HarnessKind,
        extras: &Extras<'_>,
    ) -> anyhow::Result<Arc<dyn Harness>> {
        let config = ModelConfig {
            harness: kind,
            harness_version: "1".into(),
            model: "engine/m".into(),
            provider: Some("engine".into()),
            id: "m".into(),
            base_url: None,
            context_window: 65_536,
            input: vec!["text".into()],
            thinking: None,
            role_models: std::collections::BTreeMap::new(),
            role_thinking: std::collections::BTreeMap::new(),
            endpoints: tenaz_core::endpoints::Endpoints::default(),
            role_harnesses: extras
                .role_harnesses
                .iter()
                .map(|(role, kind)| {
                    let pinned = RoleHarness {
                        kind: *kind,
                        version: "2".into(),
                        metered: !extras.unmetered,
                    };
                    (*role, pinned)
                })
                .collect(),
        };
        let options = HarnessOptions {
            // A path that cannot exist, so no test starts a real program.
            bin: dir.join("no-such-agent"),
            fx_args: Vec::new(),
            acp_args: Vec::new(),
            role_bins: std::collections::BTreeMap::new(),
            unmetered: false,
        };
        let (feed, _) = tokio::sync::broadcast::channel(1);
        let params = RunParams {
            existing_project: Some(true),
            max_output_tokens: extras.max_output_tokens,
            ..RunParams::default()
        };
        build_harnesses(&HarnessInputs {
            project: &Project::new(dir),
            config: &config,
            options: &options,
            media_timeout: Duration::from_secs(60),
            base_url: "http://127.0.0.1:4001/v1".into(),
            mcp_endpoints: extras.mcp_endpoints,
            skills: extras.skills,
            params: &params,
            feed: &feed,
            wrapper: extras.wrapper,
            caches: extras.caches,
            agent_host: &|kind| match extras.agent_host {
                Some(of) => of(kind),
                None => AgentHost::of(kind, &tenaz_core::agent_host::UserHome::default()),
            },
        })
    }

    /// A role on another harness opens its sessions in that harness,
    /// started from that kind's executable and configured in the project
    /// beside the run's; the other roles open in the run's (ADR 0054).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_role_s_sessions_open_in_its_own_harness() {
        let dir = tempfile::tempdir().unwrap();
        let argv = dir.path().join("argv");
        let recorder = dir.path().join("recorder");
        tenaz_adapters::testing::write_executable(
            &recorder,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
                argv.display()
            ),
        );
        let wrapper = [recorder.display().to_string()];
        let extras = Extras {
            wrapper: &wrapper,
            role_harnesses: &[
                (Role::Reviewer, HarnessKind::OpenCode),
                (Role::Replan, HarnessKind::OpenCode),
                // Only a hand-edited run.json pins a role to the run's kind.
                (Role::Split, HarnessKind::Qwen),
            ],
            ..Extras::default()
        };
        let harness = build_with(dir.path(), HarnessKind::Qwen, &extras).unwrap();
        let private = Project::new(dir.path()).private_dir();
        assert!(private.join("opencode-home/opencode.json").is_file());
        assert!(private.join("qwen-home/.qwen/settings.json").is_file());
        let program = |role| {
            let spec = tenaz_core::ports::SessionSpec {
                role,
                ..session_spec(dir.path())
            };
            let harness = harness.clone();
            let argv = argv.clone();
            async move {
                // A launch that never reaches the recorder leaves no file.
                let _ = std::fs::remove_file(&argv);
                let opened = tokio::time::timeout(Duration::from_secs(10), harness.open(spec))
                    .await
                    .expect("the launch ends");
                assert!(opened.is_err(), "the recorder is not an ACP agent");
                let args = std::fs::read_to_string(&argv).unwrap();
                args.lines().next().unwrap_or_default().to_owned()
            }
        };
        // No `--opencode-bin` was given: the kind's own name, on PATH.
        assert_eq!(program(Some(Role::Reviewer)).await, "opencode");
        assert_eq!(program(Some(Role::Replan)).await, "opencode");
        let run_s = dir.path().join("no-such-agent").display().to_string();
        assert_eq!(program(Some(Role::Builder)).await, run_s);
        assert_eq!(program(Some(Role::Split)).await, run_s);
        assert_eq!(program(None).await, run_s);
    }

    /// A variable inherited from the user, standing for a vendor's API
    /// key. Cargo sets it for the test; no test keeps it out process-wide.
    const VENDOR_KEY: &str = "CARGO_PKG_NAME";

    /// `OpenCode`'s agent, standing for a vendor's, starts without its
    /// vendor's key variables; the run's own agent keeps them (ADR 0054).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_role_s_agent_starts_without_its_vendor_s_keys() {
        fn vendor(kind: HarnessKind) -> AgentHost {
            AgentHost {
                key_vars: (kind == HarnessKind::OpenCode)
                    .then(|| VENDOR_KEY.to_owned())
                    .into_iter()
                    .collect(),
                ..AgentHost::default()
            }
        }
        assert!(std::env::var_os(VENDOR_KEY).is_some());
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("key");
        let recorder = dir.path().join("recorder");
        tenaz_adapters::testing::write_executable(
            &recorder,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"${{{VENDOR_KEY}-unset}}\" > '{}'\nexit 1\n",
                seen.display()
            ),
        );
        let wrapper = [recorder.display().to_string()];
        let extras = Extras {
            wrapper: &wrapper,
            role_harnesses: &[(Role::Reviewer, HarnessKind::OpenCode)],
            agent_host: Some(vendor),
            ..Extras::default()
        };
        let harness = build_with(dir.path(), HarnessKind::Qwen, &extras).unwrap();
        let key_seen = |role| {
            let spec = tenaz_core::ports::SessionSpec {
                role,
                ..session_spec(dir.path())
            };
            let harness = harness.clone();
            let seen = seen.clone();
            async move {
                let _ = std::fs::remove_file(&seen);
                let opened = tokio::time::timeout(Duration::from_secs(10), harness.open(spec))
                    .await
                    .expect("the launch ends");
                assert!(opened.is_err(), "the recorder is not an ACP agent");
                std::fs::read_to_string(&seen).unwrap().trim().to_owned()
            }
        };
        assert_eq!(key_seen(Some(Role::Reviewer)).await, "unset");
        let inherited = std::env::var(VENDOR_KEY).unwrap();
        assert_eq!(key_seen(Some(Role::Builder)).await, inherited);
    }

    /// Pi and the fake have no figure of their own to report, and Codex
    /// is never seen by the proxy: a hand-edited `run.json` that runs one
    /// of the first unmetered, or Codex metered, is refused (ADR 0054).
    #[test]
    fn only_an_acp_agent_runs_unmetered() {
        let dir = tempfile::tempdir().unwrap();
        let build_metered = |kind, metered: bool| {
            let extras = Extras {
                role_harnesses: &[(Role::Reviewer, kind)],
                unmetered: !metered,
                ..Extras::default()
            };
            build_with(dir.path(), HarnessKind::Qwen, &extras).map(|_| ())
        };
        let build = |kind| build_metered(kind, false);
        assert_eq!(
            build_metered(HarnessKind::Codex, true)
                .unwrap_err()
                .to_string(),
            "run.json: codex is always unmetered; it talks to its vendor, not the proxy"
        );
        assert!(build(HarnessKind::Codex).is_ok());
        assert_eq!(
            build(HarnessKind::Pi).unwrap_err().to_string(),
            "run.json: pi cannot run unmetered; only an ACP agent can"
        );
        assert_eq!(
            build(HarnessKind::Fake).unwrap_err().to_string(),
            "run.json: fake cannot run unmetered; only an ACP agent can"
        );
        assert!(build(HarnessKind::OpenCode).is_ok());
    }

    /// Pi's `models.json` marks a model as reasoning when the run's level
    /// or that of a role that plays it asks for an effort (ADR 0042).
    #[test]
    fn pi_s_models_reason_when_a_role_that_plays_them_thinks() {
        // (the run's level, the roles' levels, what is expected)
        type Case<'a> = (&'a str, &'a [(Role, &'a str)], (bool, bool));
        let critic = tenaz_core::role_models::RoleModel {
            model: "engine/critic".into(),
            id: "critic".into(),
            context_window: 32_768,
            input: vec!["text".into()],
        };
        let reasoning = |run: &str, roles: &[(Role, &str)]| {
            let config = ModelConfig {
                harness: HarnessKind::Pi,
                harness_version: "1".into(),
                model: "engine/m".into(),
                provider: Some("engine".into()),
                id: "m".into(),
                base_url: None,
                context_window: 65_536,
                input: vec!["text".into()],
                thinking: Some(run.into()),
                role_models: std::collections::BTreeMap::from([(Role::Reviewer, critic.clone())]),
                role_thinking: roles
                    .iter()
                    .map(|(role, level)| (*role, (*level).to_owned()))
                    .collect(),
                endpoints: tenaz_core::endpoints::Endpoints::default(),
                role_harnesses: std::collections::BTreeMap::new(),
            };
            let models = pi_models(&config, "http://127.0.0.1:4001/v1", None);
            (models.run.reasoning, models.others[0].reasoning)
        };
        // (the run's level, the roles' levels) -> (the run's model reasons,
        // the critic, which only the reviewer plays, reasons)
        let cases: [Case; 3] = [
            ("off", &[(Role::Reviewer, "high")], (false, true)),
            (
                "off",
                &[(Role::Reviewer, "high"), (Role::Builder, "low")],
                (true, true),
            ),
            ("high", &[(Role::Reviewer, "off")], (true, false)),
        ];
        for (run, roles, expected) in cases {
            assert_eq!(
                reasoning(run, roles),
                expected,
                "run {run}, roles {roles:?}"
            );
        }
    }

    /// A builder session's spec for a project in `dir`.
    fn session_spec(dir: &Path) -> tenaz_core::ports::SessionSpec {
        tenaz_core::ports::SessionSpec {
            label: "001-builder-T001".into(),
            role: None,
            cwd: dir.to_path_buf(),
            persist_dir: None,
            raw_log: None,
            thinking_log: None,
            stderr_log: None,
            model: tenaz_core::ports::SessionModel {
                name: "engine/m".into(),
                id: "m".into(),
                context_window: 65_536,
                supports_images: false,
                thinking: None,
            },
        }
    }

    /// The program the wrapper starts for `kind` in a project in `dir`, or
    /// `None` for a harness that is not an ACP agent. A new harness kind
    /// must answer here.
    fn acp_program(kind: HarnessKind, dir: &Path) -> Option<String> {
        match kind {
            // fx starts through Tenaz's own shim.
            HarnessKind::Fx => Some(std::env::current_exe().unwrap().display().to_string()),
            HarnessKind::OpenCode
            | HarnessKind::Qwen
            | HarnessKind::Dsh
            | HarnessKind::Acp
            | HarnessKind::Codex => Some(dir.join("no-such-agent").display().to_string()),
            HarnessKind::Pi | HarnessKind::Fake => None,
        }
    }

    /// Every ACP agent the wiring builds starts through the run's wrapper,
    /// so a sandboxed run never starts one outside the sandbox.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_acp_agent_starts_through_the_wrapper() {
        for kind in HarnessKind::ALL {
            let dir = tempfile::tempdir().unwrap();
            let Some(program) = acp_program(kind, dir.path()) else {
                continue;
            };
            let argv = dir.path().join("argv");
            let recorder = dir.path().join("record");
            tenaz_adapters::testing::write_executable(
                &recorder,
                &format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
                    argv.display()
                ),
            );
            let wrapper = [recorder.display().to_string(), "--sandboxed".into()];
            let extras = Extras {
                wrapper: &wrapper,
                ..Extras::default()
            };
            let harness = build_with(dir.path(), kind, &extras).unwrap();
            let spec = session_spec(dir.path());
            let opened = within(Duration::from_secs(10), harness.open(spec))
                .await
                .expect("the launch ends");
            assert!(opened.is_err(), "{kind}: the recorder is not an ACP agent");
            let args = std::fs::read_to_string(&argv)
                .unwrap_or_else(|e| panic!("{kind}: the wrapper did not run: {e}"));
            let args: Vec<&str> = args.lines().take(2).collect();
            assert_eq!(args, ["--sandboxed", program.as_str()], "{kind}");
        }
    }

    /// Each agent with a `HOME` of its own starts with the user's caches
    /// it is given, so what it installs there is where `verify`, with the
    /// user's own `HOME`, finds it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_with_its_own_home_starts_with_the_user_s_caches() {
        let caches = [
            (
                "PLAYWRIGHT_BROWSERS_PATH".to_owned(),
                "/u/browsers".to_owned(),
            ),
            ("npm_config_cache".to_owned(), "/u/npm".to_owned()),
        ];
        for kind in [
            HarnessKind::Fx,
            HarnessKind::OpenCode,
            HarnessKind::Qwen,
            HarnessKind::Dsh,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let seen = dir.path().join("env");
            let recorder = dir.path().join("record");
            tenaz_adapters::testing::write_executable(
                &recorder,
                &format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$PLAYWRIGHT_BROWSERS_PATH\" \"$npm_config_cache\" > '{}'\nexit 1\n",
                    seen.display()
                ),
            );
            let wrapper = [recorder.display().to_string()];
            let extras = Extras {
                wrapper: &wrapper,
                caches: &caches,
                ..Extras::default()
            };
            let harness = build_with(dir.path(), kind, &extras).unwrap();
            let spec = session_spec(dir.path());
            let opened = within(Duration::from_secs(10), harness.open(spec))
                .await
                .expect("the launch ends");
            assert!(opened.is_err(), "{kind}: the recorder is not an ACP agent");
            let env = std::fs::read_to_string(&seen)
                .unwrap_or_else(|e| panic!("{kind}: the wrapper did not run: {e}"));
            assert_eq!(
                env.lines().collect::<Vec<_>>(),
                ["/u/browsers", "/u/npm"],
                "{kind}"
            );
        }
    }

    fn json(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn opencode_is_set_up_in_its_home_before_its_first_session() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), HarnessKind::OpenCode, &[pin("rust")]).unwrap();
        let home = Project::new(dir.path()).private_dir().join("opencode-home");
        assert_eq!(json(&home.join("opencode.json"))["model"], "engine/m");
        assert!(home.join(".agents/skills/rust").is_symlink());
    }

    #[test]
    fn fx_is_set_up_in_its_home_before_its_first_session() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), HarnessKind::Fx, &[pin("rust")]).unwrap();
        let home = Project::new(dir.path()).private_dir().join("fx-home");
        assert_eq!(
            json(&home.join(".fx/settings.json"))["models"]["engine"],
            "m"
        );
        assert!(home.join(".fx/mcp.json").exists());
        assert!(home.join(".agents/skills/rust").is_symlink());
    }

    #[test]
    fn qwen_code_is_set_up_in_its_home_before_its_first_session() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), HarnessKind::Qwen, &[pin("rust")]).unwrap();
        let home = Project::new(dir.path()).private_dir().join("qwen-home");
        let settings = json(&home.join(".qwen/settings.json"));
        assert_eq!(
            settings["model"]["generationConfig"]["contextWindowSize"],
            65_536
        );
        assert!(home.join(".qwen/skills/rust").is_symlink());
    }

    #[test]
    fn dsh_is_set_up_in_its_home_before_its_first_session() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), HarnessKind::Dsh, &[]).unwrap();
        let home = Project::new(dir.path()).private_dir().join("dsh-home");
        let patch = json(&home.join(".dsh/tenaz-patch.yml"));
        let entry = |id: &str| {
            patch
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(entry("acp")["config"]["model"], "m");
        assert_eq!(
            entry("llm-pi-ai")["config"]["providers"]["tenaz"]["baseURL"],
            "http://127.0.0.1:4001/v1"
        );
    }

    #[test]
    fn the_generic_agent_is_told_its_first_session_before_it_starts() {
        let dir = tempfile::tempdir().unwrap();
        build(dir.path(), HarnessKind::Acp, &[]).unwrap();
        let file = Project::new(dir.path())
            .private_dir()
            .join("acp-session.json");
        let session = json(&file);
        assert_eq!(session["model"], "m");
        assert_eq!(session["baseUrl"], "http://127.0.0.1:4001/v1");
    }

    /// A server of the user's own reaches each agent's configuration with
    /// the media time limit, as the media server does (ADR 0032).
    #[test]
    fn the_run_s_mcp_servers_reach_each_agent_s_configuration() {
        let endpoints = [McpEndpoint {
            name: "blender".into(),
            url: "http://127.0.0.1:9191/".into(),
        }];
        let extras = Extras {
            mcp_endpoints: &endpoints,
            ..Extras::default()
        };
        let configured = |kind, file: &str| {
            let dir = tempfile::tempdir().unwrap();
            build_with(dir.path(), kind, &extras).unwrap();
            json(&Project::new(dir.path()).private_dir().join(file))
        };
        let fx = configured(HarnessKind::Fx, "fx-home/.fx/mcp.json");
        assert_eq!(fx["mcp"]["blender"]["url"], "http://127.0.0.1:9191/");
        assert_eq!(fx["mcp"]["blender"]["operation_timeout_ms"], 60_000);
        let opencode = configured(HarnessKind::OpenCode, "opencode-home/opencode.json");
        assert_eq!(opencode["mcp"]["blender"]["url"], "http://127.0.0.1:9191/");
        let qwen = configured(HarnessKind::Qwen, "qwen-home/.qwen/settings.json");
        assert_eq!(
            qwen["mcpServers"]["blender"]["httpUrl"],
            "http://127.0.0.1:9191/"
        );
        let acp = configured(HarnessKind::Acp, "acp-session.json");
        assert_eq!(
            acp["mcpServers"],
            serde_json::json!([{ "name": "blender", "url": "http://127.0.0.1:9191/" }])
        );
    }

    /// The output limit each agent's configuration gives the run's model:
    /// the run's `maxOutputTokens`, else 16,384 (ADR 0041).
    #[test]
    fn each_agent_is_given_the_run_s_output_limit() {
        type Find = fn(&serde_json::Value) -> Option<&serde_json::Value>;
        let limit = |kind, max_output_tokens, file: &str, find: Find| {
            let dir = tempfile::tempdir().unwrap();
            let extras = Extras {
                max_output_tokens,
                ..Extras::default()
            };
            build_with(dir.path(), kind, &extras).unwrap();
            let written = json(&Project::new(dir.path()).private_dir().join(file));
            find(&written).cloned()
        };
        let places: [(HarnessKind, &str, Find); 4] = [
            (HarnessKind::Fx, "fx-home/.fx/settings.json", |j| {
                j.pointer("/providers/engine/model_metadata/m/max_output_tokens")
            }),
            (HarnessKind::OpenCode, "opencode-home/opencode.json", |j| {
                j.pointer("/provider/engine/models/m/limit/output")
            }),
            (HarnessKind::Dsh, "dsh-home/.dsh/tenaz-patch.yml", |j| {
                j.as_array()?
                    .iter()
                    .find(|e| e["id"] == "llm-pi-ai")?
                    .pointer("/config/providers/tenaz/models/0/maxTokens")
            }),
            (HarnessKind::Acp, "acp-session.json", |j| {
                j.get("maxOutputTokens")
            }),
        ];
        for (kind, file, find) in places {
            assert_eq!(limit(kind, None, file, find), Some(16_384.into()), "{kind}");
            assert_eq!(
                limit(kind, NonZeroU64::new(65_536), file, find),
                Some(65_536.into()),
                "{kind}"
            );
        }
        // Pi only with a limit set: unset, its value comes from this
        // machine's ~/.pi/agent/models.json, which a test does not control;
        // tenaz_pi::models covers that case.
        let pi = limit(
            HarnessKind::Pi,
            NonZeroU64::new(65_536),
            "pi-agent/models.json",
            |j| j.pointer("/providers/engine/models/0/maxTokens"),
        );
        assert_eq!(pi, Some(65_536.into()));
    }

    /// Each agent's own files are written again when a session opens, as
    /// after a shell command of the agent's removed `.tenaz/private` in the
    /// Raycaster Shooter run of 2026-11-19.
    #[tokio::test]
    async fn each_session_writes_the_agent_s_files_again() {
        for (kind, files) in [
            (
                HarnessKind::Pi,
                &["pi-agent/models.json", "pi-agent/settings.json"][..],
            ),
            (
                HarnessKind::Fx,
                &[
                    "fx-home/.fx/settings.json",
                    "fx-home/.fx/mcp.json",
                    "fx-home/.agents/skills/rust",
                ],
            ),
            (
                HarnessKind::OpenCode,
                &[
                    "opencode-home/opencode.json",
                    "opencode-home/.agents/skills/rust",
                ],
            ),
            (
                HarnessKind::Qwen,
                &[
                    "qwen-home/.qwen/settings.json",
                    "qwen-home/.qwen/skills/rust",
                ],
            ),
            (HarnessKind::Dsh, &["dsh-home/.dsh/tenaz-patch.yml"]),
            (HarnessKind::Acp, &["acp-session.json"]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let skills = [pin("rust")];
            let extras = Extras {
                skills: &skills,
                ..Extras::default()
            };
            let harness = build_with(dir.path(), kind, &extras).unwrap();
            let private = Project::new(dir.path()).private_dir();
            std::fs::remove_dir_all(&private).unwrap();
            let opened = within(
                Duration::from_secs(10),
                harness.open(session_spec(dir.path())),
            )
            .await
            .expect("the launch ends");
            assert!(opened.is_err(), "{kind}: there is no agent to start");
            for file in files {
                assert!(
                    std::fs::symlink_metadata(private.join(file)).is_ok(),
                    "{kind}: {file} was not written again"
                );
            }
        }
    }

    #[test]
    fn a_configuration_that_cannot_be_written_stops_the_run_before_it_starts() {
        // A folder where the agent's configuration file goes: only that
        // write fails, and the skills are not linked after it.
        for (kind, file, skills, what) in [
            (
                HarnessKind::Fx,
                "fx-home/.fx/settings.json",
                "fx-home/.agents/skills",
                "the fx profile",
            ),
            (
                HarnessKind::OpenCode,
                "opencode-home/opencode.json",
                "opencode-home/.agents/skills",
                "the OpenCode configuration",
            ),
            (
                HarnessKind::Qwen,
                "qwen-home/.qwen/settings.json",
                "qwen-home/.qwen/skills",
                "the Qwen Code settings",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let private = Project::new(dir.path()).private_dir();
            std::fs::create_dir_all(private.join(file)).unwrap();
            let error = build(dir.path(), kind, &[pin("rust")]).unwrap_err();
            let prefix = format!("cannot write {what}: ");
            assert!(error.to_string().starts_with(&prefix), "{error}");
            assert!(!private.join(skills).exists(), "{kind:?} linked its skills");
        }
    }

    #[test]
    fn opencode_may_load_only_the_pinned_skills_unless_every_skill() {
        let pinned = [pin("rust")];
        assert_eq!(
            allowed_skills(&pinned, false),
            Some(vec!["rust".to_owned()])
        );
        assert_eq!(allowed_skills(&[], false), Some(Vec::new()));
        assert_eq!(allowed_skills(&pinned, true), None);
    }
}
