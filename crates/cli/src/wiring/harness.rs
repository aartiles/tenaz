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
use tenaz_core::agent_host::{AgentHost, UserHome};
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

/// What an agent's `session/new` carries besides the session itself.
#[derive(Default)]
struct SessionNew {
    /// The request's `_meta`.
    meta: Option<serde_json::Map<String, serde_json::Value>>,
    /// The MCP servers offered there: for an agent whose own configuration
    /// Tenaz does not write (Codex's adapter). The others list theirs in
    /// that configuration.
    mcp: Vec<McpEndpoint>,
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
    /// kind's key variables, fed the engine's observations, given what
    /// `new` sets in `session/new`, with its configuration (the links to
    /// the pinned skills included, for an agent that takes them) written
    /// for the run's model: a home that cannot be written stops the run
    /// here, not in its first session. The agent writes it again before
    /// every session, so a shell command that removed the private folder
    /// does not leave the next one without it.
    fn acp_agent(
        &self,
        agent: Arc<dyn AgentProfile>,
        new: SessionNew,
    ) -> anyhow::Result<Arc<dyn Harness>> {
        let key_vars = (self.agent_host)(self.config.harness).key_vars;
        let version = self.config.harness_version.clone();
        let mut acp: AcpHarness = agent::harness(agent.clone(), version, key_vars)
            .with_observations(self.feed.clone())
            .with_mcp_servers(new.mcp);
        if let Some(meta) = new.meta {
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
        SessionNew {
            meta,
            ..SessionNew::default()
        },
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
        SessionNew::default(),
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
        SessionNew::default(),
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
    inputs.acp_agent(Arc::new(DshAgent { launch, patch }), SessionNew::default())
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
    inputs.acp_agent(Arc::new(agent), SessionNew::default())
}

/// Codex CLI's ACP adapter, signed in by the user (ADR 0054): it keeps
/// the user's `HOME` and its sign-in there, talks to `OpenAI` past the
/// proxy, and is offered the run's MCP servers in `session/new`. It takes
/// no skills.
fn codex_harness(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let agent = CodexAgent {
        binary: inputs.options.bin.clone(),
        wrapper: inputs.wrapper.to_vec(),
        local_time: tenaz_acp::codex::system_time,
    };
    inputs.warn_no_skills();
    let new = SessionNew {
        mcp: inputs.mcp_endpoints.to_vec(),
        ..SessionNew::default()
    };
    inputs.acp_agent(Arc::new(agent), new)
}

/// The user's browser and package caches under `home`, for an agent with
/// an isolated `HOME` (see [`tenaz_acp::caches::user_caches`]).
pub(super) fn user_caches(home: &UserHome) -> Vec<(String, String)> {
    home.home.as_deref().map_or_else(Vec::new, |home| {
        tenaz_acp::caches::user_caches(
            home,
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
mod tests;
