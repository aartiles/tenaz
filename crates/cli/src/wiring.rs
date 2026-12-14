//! Composition: builds the adapters, the lease, the proxy, the MCP server and
//! the harness for a run from the ledger and the command line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use tenaz_acp::{EngineObservation, McpEndpoint, stop_reason_for_finish};
use tenaz_adapters::clock::SystemClock;
use tenaz_adapters::engine::generic::{Commands, GenericEngine};
use tenaz_adapters::engine::load_api::LoadApiEngine;
use tenaz_adapters::engine::spans::EngineSpans;
use tenaz_adapters::git::GitRepo;
use tenaz_adapters::job::JobProcess;
use tenaz_adapters::media::comfyui::ComfyUi;
use tenaz_adapters::media::meshes::MeshApi;
use tenaz_adapters::media::openai_images::OpenAiImages;
use tenaz_adapters::metrics::PrometheusMetrics;
use tenaz_adapters::notify::DesktopNotifier;
use tenaz_adapters::probe_macos::MacMemoryProbe;
use tenaz_adapters::sandbox::{Guard, GuardedHarness, GuardedJobs, GuardedVerify, Policy};
use tenaz_adapters::sign_in::VendorCli;
use tenaz_adapters::swept::SweptHarness;
use tenaz_adapters::verify::VerifyProcess;
use tenaz_core::agent_host::{AgentHost, UserHome};
use tenaz_core::cache_report::CacheReport;
use tenaz_core::lease::{Gate, LeaseManager, LeaseTransition};
use tenaz_core::ledger::{HarnessKind, JournalRecord, ModelConfig};
use tenaz_core::mcp_servers::MEDIA_SERVER;
use tenaz_core::orchestrator::Deps;
use tenaz_core::params::RunParams;
use tenaz_core::ports::{EngineAdapter, MediaAdapter};
use tenaz_core::project::Project;
use tenaz_core::session::Usage;
use tenaz_core::write_scope::WriteScope;
use tenaz_mcp::workflow::WorkflowTemplate;
use tenaz_mcp::{MediaTools, serve};
use tenaz_proxy::{OutputLimit, Proxy, ProxyEvent};

use endpoints::Dials;
pub(crate) use endpoints::keep_keys_out;
use harness::{HarnessInputs, user_caches};
use role_harnesses::build_harnesses;

mod endpoints;
pub(crate) use endpoints::endpoint_key;
mod harness;
mod role_harnesses;

pub enum EngineChoice {
    LoadApi,
    Generic {
        start: Option<String>,
        stop: Option<String>,
    },
}

/// The lease over the run's models on `adapter`, its transitions
/// journaled, before media and swapping are added.
fn lease_over(
    project: &Project,
    adapter: Arc<dyn EngineAdapter>,
    config: &ModelConfig,
    gate: &Gate,
) -> LeaseManager {
    let journal_project = project.clone();
    let clock_for_lease = SystemClock::new();
    let observer: tenaz_core::lease::Observer = Arc::new(move |t: LeaseTransition| {
        use tenaz_core::ports::Clock as _;
        let _ = journal_project.append_journal(
            clock_for_lease.now_rfc3339(),
            JournalRecord::Lease {
                holder: t.holder.to_string(),
                transition: t.transition,
                ms: t.ms,
                detail: t.detail,
            },
        );
    });
    LeaseManager::new(adapter, config.engine_model_ids(), gate.clone(), observer)
}

/// `lease`, keeping one model loaded at a time when `swap` asks; an engine
/// or a run that cannot swap is refused rather than run with every model
/// loaded.
fn swapping(lease: LeaseManager, swap: bool) -> anyhow::Result<LeaseManager> {
    if !swap {
        return Ok(lease);
    }
    lease.with_swap().map_err(|why| {
        anyhow::anyhow!("--swap-models: {why}; tenaz run --no-swap-models turns swapping off")
    })
}

pub struct EngineOptions {
    pub kind: EngineChoice,
    pub proxy: bool,
    /// Keep one of the run's models loaded at a time (ADR 0015).
    pub swap: bool,
}

pub struct HarnessOptions {
    /// The executable of the run's harness.
    pub bin: PathBuf,
    /// The arguments that put fx in ACP mode; only fx reads them.
    pub fx_args: Vec<String>,
    /// The arguments that put the generic agent in ACP mode.
    pub acp_args: Vec<String>,
    /// The executable of each harness that runs a role instead of the
    /// run's (ADR 0054).
    pub role_bins: BTreeMap<HarnessKind, PathBuf>,
}

pub struct MediaOptions {
    pub comfyui: Option<String>,
    pub workflows: BTreeMap<String, WorkflowTemplate>,
    /// An `OpenAI` Images API base URL and the model to ask it for.
    pub images_url: Option<String>,
    pub image_model: Option<String>,
    /// An image-to-3D API base URL and the model to ask it for (ADR 0020).
    pub meshes_url: Option<String>,
    pub mesh_model: Option<String>,
    pub timeout: Duration,
}

/// Background services a run holds open.
#[derive(Default)]
pub struct Services {
    proxy: Option<tenaz_proxy::ProxyHandle>,
    mcp: Option<tenaz_mcp::McpHandle>,
}

impl Services {
    pub async fn stop(self) {
        if let Some(mcp) = self.mcp {
            mcp.stop().await;
        }
        if let Some(proxy) = self.proxy {
            proxy.stop().await;
        }
    }
}

pub struct Wired {
    pub deps: Deps,
    pub services: Services,
}

/// `name=path.json` pairs.
pub fn parse_workflows(specs: &[String]) -> anyhow::Result<BTreeMap<String, WorkflowTemplate>> {
    let mut out = BTreeMap::new();
    for spec in specs {
        let (name, path) = spec
            .split_once('=')
            .with_context(|| format!("--workflow expects name=path, got {spec}"))?;
        out.insert(
            name.to_owned(),
            WorkflowTemplate::from_file(std::path::Path::new(path))?,
        );
    }
    Ok(out)
}

/// The run's image engine, if it has one: `ComfyUI` with its workflows, or
/// an `OpenAI` Images API, which shares the LLM's engine when it has the same
/// origin as `llm_base_url`.
fn media_adapter(
    media: &MediaOptions,
    llm_base_url: &str,
) -> anyhow::Result<Option<Arc<dyn MediaAdapter>>> {
    match (&media.comfyui, &media.images_url) {
        (Some(_), Some(_)) => {
            bail!("--comfyui and --images each give the run an image engine; keep one")
        }
        (Some(comfy_url), None) => {
            if media.workflows.is_empty() {
                bail!("--comfyui needs at least one --workflow name=path.json");
            }
            Ok(Some(Arc::new(ComfyUi::new(comfy_url, media.timeout))))
        }
        (None, Some(images_url)) => {
            let model = media
                .image_model
                .clone()
                .context("--images needs --image-model, the image model to ask it for")?;
            let shares = origin(images_url)? == origin(llm_base_url)?;
            Ok(Some(Arc::new(
                OpenAiImages::new(images_url, model, media.timeout).sharing_the_engine(shares),
            )))
        }
        (None, None) => Ok(None),
    }
}

/// The run's 3D engine, if it has one; it shares the LLM's engine when it
/// has the same origin as `llm_base_url`.
fn mesh_adapter(
    media: &MediaOptions,
    llm_base_url: &str,
) -> anyhow::Result<Option<Arc<dyn MediaAdapter>>> {
    let Some(meshes_url) = &media.meshes_url else {
        return Ok(None);
    };
    let model = media
        .mesh_model
        .clone()
        .context("--meshes needs --mesh-model, the 3D model to ask it for")?;
    let shares = origin(meshes_url)? == origin(llm_base_url)?;
    Ok(Some(Arc::new(
        MeshApi::new(meshes_url, model, media.timeout).sharing_the_engine(shares),
    )))
}

/// The fields the proxy adds to completion requests that lack them: the
/// run's pinned `temperature`. The effort comes from the dial, which the
/// orchestrator sets before each session.
fn request_defaults(temperature: Option<f64>) -> serde_json::Map<String, serde_json::Value> {
    let mut defaults = serde_json::Map::new();
    if let Some(temperature) = temperature {
        defaults.insert("temperature".to_owned(), temperature.into());
    }
    defaults
}

fn split_command(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn origin(base_url: &str) -> anyhow::Result<String> {
    let url = reqwest_url(base_url)?;
    Ok(format!(
        "{}://{}{}",
        url.0,
        url.1,
        url.2.map(|p| format!(":{p}")).unwrap_or_default()
    ))
}

/// `(scheme, host, port)` of a URL, without pulling a URL crate into the binary.
fn reqwest_url(base_url: &str) -> anyhow::Result<(String, String, Option<u16>)> {
    let (scheme, rest) = base_url
        .split_once("://")
        .with_context(|| format!("not a URL: {base_url}"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h.to_owned(), p.parse().ok()),
        _ => (authority.to_owned(), None),
    };
    Ok((scheme.to_owned(), host, port))
}

/// The run's media engines: an image engine, a 3D engine, both or neither.
struct MediaEngines {
    image: Option<Arc<dyn MediaAdapter>>,
    mesh: Option<Arc<dyn MediaAdapter>>,
}

/// The media MCP server with the tools of the run's engines; `None` when
/// it has none.
async fn media_server(
    lease: &Arc<LeaseManager>,
    project: &Project,
    media: &MediaOptions,
    engines: &MediaEngines,
) -> anyhow::Result<Option<tenaz_mcp::McpHandle>> {
    if engines.image.is_none() && engines.mesh.is_none() {
        return Ok(None);
    }
    let mut tools = MediaTools::new(lease.clone(), project.scratch_dir().join("media"));
    if let Some(adapter) = &engines.image {
        tools = tools.with_images(adapter.name(), media.workflows.clone());
    }
    if let Some(adapter) = &engines.mesh {
        tools = tools.with_meshes(adapter.name(), project.root());
    }
    let handle = serve(tools, "127.0.0.1:0".parse()?)
        .await
        .context("cannot start the media MCP server")?;
    tracing::info!("media MCP server at {}", handle.url());
    Ok(Some(handle))
}

/// The MCP servers every session is offered: Tenaz's media server when the
/// run has one, then the user's own by name (ADR 0032).
fn mcp_endpoints(media_url: Option<String>, own: &BTreeMap<String, String>) -> Vec<McpEndpoint> {
    let media = media_url.map(|url| McpEndpoint {
        name: MEDIA_SERVER.to_owned(),
        url,
    });
    media
        .into_iter()
        .chain(own.iter().map(|(name, url)| McpEndpoint {
            name: name.clone(),
            url: url.clone(),
        }))
        .collect()
}

/// The engine adapter `kind` names, at `base_url`; a generic engine notes
/// when its commands run in `spans`.
fn engine_adapter(
    kind: &EngineChoice,
    base_url: &str,
    spans: &EngineSpans,
) -> Arc<dyn EngineAdapter> {
    match kind {
        EngineChoice::LoadApi => Arc::new(LoadApiEngine::new(base_url)),
        EngineChoice::Generic { start, stop } => {
            let commands = Commands {
                start: start.as_deref().map(split_command),
                stop: stop.as_deref().map(split_command),
            };
            Arc::new(
                GenericEngine::new("generic", base_url, commands, Duration::from_mins(20))
                    .with_spans(spans.clone()),
            )
        }
    }
}

/// Builds everything a run needs.
pub async fn wire(
    project: &Project,
    engine: &EngineOptions,
    harness: &HarnessOptions,
    media: &MediaOptions,
) -> anyhow::Result<Wired> {
    let ledger = project
        .load_ledger()
        .context("No .tenaz/run.json; run init first")?;
    let config = &ledger.config;
    // Read once, so the sandbox, the agents and the sign-in check agree on
    // where each agent keeps its state (ADR 0054).
    let home = user_home();
    let base_url = config
        .base_url
        .clone()
        .context("the ledger has no engine base URL")?;
    let dials = Dials::for_run(engine.proxy, &config.endpoints, endpoint_key)?;
    // When Tenaz's own engine commands ran: a session's sweep spares what
    // they started (ADR 0039). The engine and the swept harness below must
    // share this one record, or a restarted engine is stopped.
    let engine_spans = EngineSpans::default();
    let engine_adapter = engine_adapter(&engine.kind, &base_url, &engine_spans);
    let gate = Gate::new();
    let lease = lease_over(project, engine_adapter.clone(), config, &gate);
    let mut lease = swapping(lease, engine.swap)?;
    let mut services = Services::default();
    let engines = MediaEngines {
        image: media_adapter(media, &base_url)?,
        mesh: mesh_adapter(media, &base_url)?,
    };
    for adapter in engines.image.iter().chain(&engines.mesh) {
        lease = lease.with_media(adapter.clone());
    }
    let lease = Arc::new(lease);
    services.mcp = media_server(&lease, project, media, &engines).await?;
    let mcp_endpoints = mcp_endpoints(
        services.mcp.as_ref().map(tenaz_mcp::McpHandle::url),
        &ledger.launch.mcp_servers,
    );
    // The proxy sits between the harness and the engine; the harness is pointed at it.
    let (feed, _) = tokio::sync::broadcast::channel::<EngineObservation>(256);
    let cache_report = engine.proxy.then(CacheReport::new);
    let harness_base_url = if let Some(report) = &cache_report {
        let handle = start_proxy(
            &base_url,
            gate.clone(),
            feed.clone(),
            report.clone(),
            &dials,
            project,
            &ledger,
        )
        .await?;
        let url = handle.base_url();
        services.proxy = Some(handle);
        url
    } else {
        base_url.clone()
    };
    let sandbox = sandbox(project, &ledger.params, config, &home)?;
    let mut harness = build_harnesses(&HarnessInputs {
        project,
        config,
        options: harness,
        media_timeout: media.timeout,
        base_url: harness_base_url,
        mcp_endpoints: &mcp_endpoints,
        skills: &ledger.skills,
        params: &ledger.params,
        feed: &feed,
        wrapper: &Sandbox::wrapper_of(sandbox.as_ref()),
        caches: &user_caches(&home),
        agent_host: &|kind| AgentHost::of(kind, &home),
    })?;
    let (verify, jobs) = runners(project, &ledger.params, sandbox.as_ref());
    if let Some(sandbox) = sandbox {
        harness = Arc::new(GuardedHarness::new(harness, sandbox.guard));
    }
    // What a session leaves running is stopped after it (ADR 0039). Not
    // with the fake harness, which starts nothing: `tenaz demo` and the
    // tests run no `ps` or `lsof` after each of its sessions.
    let real = config.harness != HarnessKind::Fake;
    if real {
        harness = Arc::new(SweptHarness::new(harness, engine_spans));
    }
    let deps = Deps {
        harness,
        vcs: Arc::new(GitRepo::new(project.root())),
        verify,
        jobs,
        clock: Arc::new(SystemClock::new()),
        notifier: Arc::new(notifier(project)),
        // The fake harness sends the engine nothing, so its run neither
        // drives the engine nor reads its counters or memory: they would
        // be another program's, such as a real run's on this machine's
        // Sushi.
        engine: real.then_some(engine_adapter),
        lease: real.then_some(lease),
        engine_metrics: real.then(|| engine_metrics(&base_url)).flatten(),
        memory: if real { memory_probe(&base_url)? } else { None },
        endpoint: dials.endpoint(),
        endpoint_check: dials.check.clone(),
        sign_in: Some(Arc::new(VendorCli::new(&home))),
        effort: dials.effort,
        cache_report,
        write_scope: outside_write_scope(project, &ledger.params),
    };
    Ok(Wired { deps, services })
}

/// The engine's Prometheus counters at `base_url`, when it has them.
fn engine_metrics(base_url: &str) -> Option<Arc<dyn tenaz_core::ports::EngineMetricsSource>> {
    PrometheusMetrics::from_base_url(base_url)
        .map(|m| Arc::new(m) as Arc<dyn tenaz_core::ports::EngineMetricsSource>)
}

/// What the engine at `base_url` holds in memory, read on macOS only.
fn memory_probe(base_url: &str) -> anyhow::Result<Option<Arc<dyn tenaz_core::ports::MemoryProbe>>> {
    let port = reqwest_url(base_url)?.2;
    Ok(cfg!(target_os = "macos")
        .then(|| Arc::new(MacMemoryProbe::new(port)) as Arc<dyn tenaz_core::ports::MemoryProbe>))
}

/// The desktop notifier, titled with the folder that holds the project.
fn notifier(project: &Project) -> DesktopNotifier {
    DesktopNotifier::new(
        project
            .root()
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

/// Where the sessions of a run without the sandbox may write; `None` in a
/// sandboxed run, which refuses the other writes itself (ADR 0008).
fn outside_write_scope(project: &Project, params: &RunParams) -> Option<WriteScope> {
    if params.sandbox {
        return None;
    }
    tenaz_adapters::sandbox::write_scope(project.root(), &params.sandbox_allow_write)
        .inspect_err(|e| tracing::warn!("writes outside the project will not be noted: {e}"))
        .ok()
}

/// `verify` and the heavy-job runner, both started in the sandbox and
/// followed by its guard's restore when the run has one.
fn runners(
    project: &Project,
    params: &RunParams,
    sandbox: Option<&Sandbox>,
) -> (
    Arc<dyn tenaz_core::ports::VerifyRunner>,
    Arc<dyn tenaz_core::ports::JobRunner>,
) {
    let wrapper = Sandbox::wrapper_of(sandbox);
    let verify = Arc::new(
        VerifyProcess::new(project.root())
            .at(params.verify_path())
            .wrapped(wrapper.clone()),
    );
    let jobs = Arc::new(JobProcess::new(project.root()).wrapped(wrapper));
    match sandbox {
        Some(sandbox) => (
            Arc::new(GuardedVerify::new(verify, sandbox.guard.clone())),
            Arc::new(GuardedJobs::new(jobs, sandbox.guard.clone())),
        ),
        None => (verify, jobs),
    }
}

/// A sandboxed run's launcher prefix and the guard of its protected paths.
struct Sandbox {
    wrapper: Vec<String>,
    guard: Arc<Guard>,
}

impl Sandbox {
    /// The launcher prefix a program starts through: none without a sandbox.
    fn wrapper_of(sandbox: Option<&Self>) -> Vec<String> {
        sandbox.map(|s| s.wrapper.clone()).unwrap_or_default()
    }
}

/// The sandbox when the run asks for one (`sandbox` in run.json), with
/// what the agents of the run `config` need in the user's `home` (ADR
/// 0054), checked by starting a program in it; an error when this machine
/// cannot give one.
fn sandbox(
    project: &Project,
    params: &RunParams,
    config: &ModelConfig,
    home: &UserHome,
) -> anyhow::Result<Option<Sandbox>> {
    if !params.sandbox {
        return Ok(None);
    }
    let launcher = std::env::current_exe().context("cannot find the tenaz binary")?;
    let policy = Policy::for_project(
        project.root(),
        &params.sandbox_allow_write,
        &params.sandbox_deny_read,
    )
    .context("cannot build the sandbox policy")?
    .with_agents(&AgentHost::for_run(config, home))
    .context(
        "cannot give the run's agents their own state in the sandbox; take it out of \
         sandboxDenyRead in the params of .tenaz/run.json",
    )?;
    policy.probe(&launcher).context(
        "the run asks for a sandbox (\"sandbox\": true in the params of .tenaz/run.json) and \
         this machine cannot give one; fix that, or set it to false to run without one",
    )?;
    let show = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "sandbox: the agent and verify write only to {}",
        show(&policy.write)
    );
    tracing::info!("sandbox: protected {}", show(&policy.deny_write));
    if !policy.deny_read.is_empty() {
        tracing::info!("sandbox: unreadable {}", show(&policy.deny_read));
    }
    Ok(Some(Sandbox {
        wrapper: policy.wrapper(&launcher),
        guard: Arc::new(Guard::new(&policy, project)),
    }))
}

/// Appends one repair to `log`, as a JSON line.
fn log_repair(log: &Path, request: u64, tool: &str, fields: &[String]) {
    use tenaz_core::ports::Clock as _;
    tracing::debug!(
        tool,
        ?fields,
        "repaired tool-call arguments the engine sent as text"
    );
    let line = serde_json::json!({
        "at": tenaz_adapters::clock::SystemClock::new().now_rfc3339(),
        "request": request,
        "tool": tool,
        "fields": fields,
    });
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes()));
    if let Err(error) = written {
        tracing::warn!(%error, "cannot record a tool-call repair");
    }
}

/// The engine's usage as the harness sees it; cached tokens the engine
/// did not name count as 0.
fn harness_usage(u: &tenaz_proxy::ProxyUsage) -> Usage {
    let cached = u.cached_tokens.unwrap_or(0);
    Usage {
        input: u.prompt_tokens.saturating_sub(cached),
        output: u.completion_tokens,
        cache_read: cached,
        cache_write: 0,
        reasoning: u.reasoning_tokens,
    }
}

/// What the runner does with each proxy event: usage, engine errors,
/// refused compactions and lowered output limits go to the sessions'
/// `feed`, whether the engine's usage names cached tokens to
/// `cache_report` (another endpoint's says nothing of the engine), and
/// repaired tool arguments to `repair_log`.
fn proxy_observer(
    feed: tokio::sync::broadcast::Sender<EngineObservation>,
    cache_report: CacheReport,
    repair_log: Option<std::path::PathBuf>,
) -> tenaz_proxy::Observer {
    let first_repair = std::sync::atomic::AtomicBool::new(true);
    Arc::new(move |event: ProxyEvent| match event {
        ProxyEvent::Completed {
            usage: Some(u),
            finish_reason,
            timings,
            sent,
            endpoint,
            ..
        } => {
            if endpoint.is_none() {
                cache_report.note(u.cached_tokens.is_some());
            }
            let _ = feed.send(EngineObservation::Completed {
                usage: harness_usage(&u),
                stop_reason: stop_reason_for_finish(finish_reason.as_deref()),
                server: timings,
                sent,
            });
        }
        ProxyEvent::EngineError { message, .. } => {
            let _ = feed.send(EngineObservation::Error { message });
        }
        ProxyEvent::CompactionRefused { .. } => {
            tracing::info!("the proxy refused the agent's request to compact its context");
            let _ = feed.send(EngineObservation::CompactionRefused);
        }
        ProxyEvent::OutputLimitLowered { asked, fits, .. } => {
            tracing::info!(
                "the engine had room for {fits} of the {asked} output tokens a request asked; \
                 the proxy sent it again with {fits}"
            );
            let _ = feed.send(EngineObservation::OutputLimitLowered { asked, fits });
        }
        ProxyEvent::ToolArgsRepaired {
            request,
            tool,
            fields,
        } => {
            if let Some(log) = &repair_log {
                if first_repair.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    tracing::info!(
                        "the engine sends some tool-call arguments as text; the proxy repairs them \
                         (each one in {}, the count in tenaz status)",
                        log.display()
                    );
                }
                log_repair(log, request, &tool, &fields);
            }
        }
        ProxyEvent::Completed { .. } | ProxyEvent::Held { .. } => {}
    })
}

/// The engine proxy for `project`'s run (`ledger`): per-request usage and
/// errors go to `feed`, whether the usage names cached tokens to
/// `cache_report`, requests are given the `reasoning_effort` of the
/// session's role and sent to its endpoint (`dials`) with the run's pinned
/// temperature (see [`request_defaults`]), and with `repairToolArgs`,
/// tool-call arguments sent as text are repaired and logged.
async fn start_proxy(
    base_url: &str,
    gate: Gate,
    feed: tokio::sync::broadcast::Sender<EngineObservation>,
    cache_report: CacheReport,
    dials: &Dials,
    project: &Project,
    ledger: &tenaz_core::ledger::Ledger,
) -> anyhow::Result<tenaz_proxy::ProxyHandle> {
    let repairs = ledger.params.repair_tool_args.then(|| {
        project
            .private_dir()
            .join(tenaz_core::orchestrator::TOOL_REPAIRS)
    });
    let mut proxy = Proxy::new(
        origin(base_url)?,
        tenaz_adapters::http::client(),
        gate,
        proxy_observer(feed, cache_report, repairs.clone()),
    );
    proxy.repair_tool_args = repairs.is_some();
    set_up_for_run(&mut proxy, ledger, dials);
    let handle = Arc::new(proxy)
        .start("127.0.0.1:0".parse()?)
        .await
        .context("cannot start the engine proxy")?;
    tracing::info!("engine proxy at {} -> {}", handle.base_url(), base_url);
    Ok(handle)
}

/// What the engine proxy does for the run in `ledger`: the output limit
/// of a request that carries none (put into it when the run sets
/// `maxOutputTokens`, ADR 0041), how much earlier reasoning it keeps, the
/// summary requests it refuses for each of the run's agents (ADRs 0022,
/// 0030 and 0054), the request defaults, and the `dials` the orchestrator sets each
/// session's effort (ADR 0042) and endpoint (ADR 0049) on.
fn set_up_for_run(proxy: &mut Proxy, ledger: &tenaz_core::ledger::Ledger, dials: &Dials) {
    proxy.output_limit = Some(ledger.params.max_output_tokens.map_or(
        OutputLimit::Assumed(ledger.params.output_limit()),
        |limit| OutputLimit::Imposed(limit.get()),
    ));
    proxy.past_reasoning_budget = ledger.params.past_reasoning_budget();
    proxy.compaction_prompt_openings = ledger
        .config
        .harness_kinds()
        .into_iter()
        .filter_map(tenaz_acp::compaction_prompt)
        .map(str::to_owned)
        .collect();
    proxy.request_defaults = request_defaults(ledger.params.temperature);
    proxy.effort.clone_from(&dials.effort);
    proxy.endpoints.clone_from(&dials.routes);
}

/// The user's `HOME` and the variables that move an agent's folder out of
/// it, as this process sees them (ADR 0054).
pub(crate) fn user_home() -> UserHome {
    UserHome::new(std::env::home_dir(), |name| std::env::var(name).ok())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tenaz_adapters::engine::generic::{Commands, GenericEngine};
    use tenaz_adapters::engine::load_api::LoadApiEngine;
    use tenaz_core::lease::{Gate, LeaseManager};
    use tenaz_core::ports::EngineAdapter;

    use super::{
        BTreeMap, Dials, Duration, MediaOptions, OutputLimit, harness_usage, mcp_endpoints,
        media_adapter, mesh_adapter, request_defaults, swapping,
    };

    /// Pi's agent directory lists the run's model first, then each role's
    /// model once with its own window and inputs, keeping the user's
    /// settings for it; every role's session finds its model there.
    #[test]
    fn pi_s_agent_directory_lists_each_model_of_the_run_once() {
        use tenaz_core::ledger::{HarnessKind, ModelConfig};
        use tenaz_core::role::Role;
        use tenaz_core::role_models::RoleModel;
        let dir = tempfile::tempdir().unwrap();
        let user_models = dir.path().join("user-models.json");
        let user = r#"{"providers": {"sushi": {"apiKey": "user-key", "models": [
            {"id": "critic", "thinkingLevelMap": {"off": "none"}}]}}}"#;
        std::fs::write(&user_models, user).unwrap();
        let critic = RoleModel {
            model: "sushi/critic".into(),
            id: "critic".into(),
            context_window: 32768,
            input: vec!["text".into()],
        };
        let config = ModelConfig {
            harness: HarnessKind::Pi,
            harness_version: "1.1.0".into(),
            model: "sushi/m".into(),
            provider: Some("sushi".into()),
            id: "m".into(),
            base_url: None,
            context_window: 131_072,
            input: vec!["text".into(), "image".into()],
            thinking: None,
            role_models: BTreeMap::from([(Role::Reviewer, critic.clone()), (Role::Split, critic)]),
            role_thinking: BTreeMap::new(),
            endpoints: tenaz_core::endpoints::Endpoints::default(),
            role_harnesses: std::collections::BTreeMap::new(),
        };
        let agent = dir.path().join("pi-agent");
        let base_url = "http://127.0.0.1:4001/v1";
        let models = super::harness::pi_models(&config, base_url, None);
        super::harness::write_pi_agent(&agent, &models, Some(&user_models)).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(agent.join("models.json")).unwrap())
                .unwrap();
        let sushi = &written["providers"]["sushi"];
        assert_eq!(
            (&sushi["apiKey"], &sushi["baseUrl"]),
            (&"user-key".into(), &base_url.into())
        );
        let listed: Vec<String> = sushi["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| format!("{} {} {}", m["id"], m["contextWindow"], m["input"]))
            .collect();
        assert_eq!(
            listed,
            [
                r#""m" 131072 ["text","image"]"#,
                r#""critic" 32768 ["text"]"#
            ]
        );
        assert_eq!(sushi["models"][1]["thinkingLevelMap"]["off"], "none");
        let launch =
            tenaz_pi::PiLaunch::new("pi", models.run_name()).other_models(models.other_names());
        for role in Role::ALL {
            let id = config.model_for(role).id;
            assert!(launch.for_model(&id).is_some(), "{role}: {id}");
        }
    }

    /// A lease over two models on `engine`, swapped when `swap` asks.
    fn lease_on(engine: Arc<dyn EngineAdapter>, swap: bool) -> anyhow::Result<LeaseManager> {
        let models = vec!["m".to_owned(), "r".to_owned()];
        let lease = LeaseManager::new(engine, models, Gate::new(), Arc::new(|_| {}));
        swapping(lease, swap)
    }

    /// `--swap-models` reaches the lease, which a load-api engine lets swap;
    /// a generic engine's lease is refused instead of keeping every model.
    #[test]
    fn swap_models_makes_the_lease_swap_or_refuses() {
        let load_api = || Arc::new(LoadApiEngine::new("http://127.0.0.1:1/v1"));
        assert!(lease_on(load_api(), true).unwrap().swaps());
        assert!(!lease_on(load_api(), false).unwrap().swaps());
        let commands = Commands {
            start: Some(vec!["start".into()]),
            stop: Some(vec!["stop".into()]),
        };
        let generic = GenericEngine::new(
            "g",
            "http://127.0.0.1:1/v1",
            commands,
            Duration::from_secs(1),
        );
        let refused = lease_on(Arc::new(generic), true)
            .err()
            .map(|e| e.to_string());
        assert_eq!(
            refused.as_deref(),
            Some(
                "--swap-models: the engine cannot unload one model and keep answering; \
                 tenaz run --no-swap-models turns swapping off"
            )
        );
    }

    #[test]
    fn cached_tokens_the_engine_did_not_name_count_as_zero() {
        let usage = |cached_tokens| tenaz_proxy::ProxyUsage {
            prompt_tokens: 2796,
            cached_tokens,
            completion_tokens: 9,
            reasoning_tokens: 0,
        };
        let unnamed = harness_usage(&usage(None));
        assert_eq!((unnamed.input, unnamed.cache_read), (2796, 0));
        let named = harness_usage(&usage(Some(2135)));
        assert_eq!((named.input, named.cache_read), (661, 2135));
        assert_eq!(named.output, 9);
    }

    #[test]
    fn mcp_endpoints_put_the_media_server_first_then_the_user_s_by_name() {
        let own = BTreeMap::from([
            ("docs".to_owned(), "http://d/".to_owned()),
            ("blender".to_owned(), "http://b/".to_owned()),
        ]);
        let names = |media: Option<&str>| {
            mcp_endpoints(media.map(str::to_owned), &own)
                .into_iter()
                .map(|e| format!("{}={}", e.name, e.url))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(Some("http://m/")),
            ["media=http://m/", "blender=http://b/", "docs=http://d/"]
        );
        assert_eq!(names(None), ["blender=http://b/", "docs=http://d/"]);
        assert!(mcp_endpoints(None, &BTreeMap::new()).is_empty());
    }

    fn images(url: &str, model: Option<&str>) -> MediaOptions {
        MediaOptions {
            comfyui: None,
            workflows: BTreeMap::new(),
            images_url: Some(url.to_owned()),
            image_model: model.map(str::to_owned),
            meshes_url: None,
            mesh_model: None,
            timeout: Duration::from_mins(1),
        }
    }

    #[test]
    fn a_mesh_api_needs_its_model_and_may_share_the_llms_engine() {
        let llm = "http://127.0.0.1:11234/v1";
        let meshes = |url: &str, model: Option<&str>| MediaOptions {
            images_url: None,
            meshes_url: Some(url.to_owned()),
            mesh_model: model.map(str::to_owned),
            ..images("", None)
        };
        let same = mesh_adapter(&meshes(llm, Some("Idol")), llm)
            .unwrap()
            .unwrap();
        assert_eq!(same.name(), "mesh-api");
        assert!(same.shares_engine());
        let other = mesh_adapter(&meshes("http://127.0.0.1:18000/v1", Some("Idol")), llm)
            .unwrap()
            .unwrap();
        assert!(!other.shares_engine());
        let error = mesh_adapter(&meshes(llm, None), llm).err().unwrap();
        assert!(error.to_string().contains("--mesh-model"), "{error}");
        assert!(mesh_adapter(&images("", None), llm).unwrap().is_none());
    }

    #[test]
    fn an_images_api_on_the_llms_origin_shares_its_engine() {
        let llm = "http://127.0.0.1:12345/v1";
        let same = media_adapter(&images("http://127.0.0.1:12345/v1", Some("flux")), llm)
            .unwrap()
            .unwrap();
        assert_eq!(same.name(), "openai-images");
        assert!(same.shares_engine());
        let other = media_adapter(&images("http://127.0.0.1:1337/v1", Some("flux")), llm)
            .unwrap()
            .unwrap();
        assert!(!other.shares_engine());
        let error = media_adapter(&images("http://127.0.0.1:1337/v1", None), llm)
            .err()
            .unwrap();
        assert!(error.to_string().contains("--image-model"), "{error}");
        let both = MediaOptions {
            comfyui: Some("http://127.0.0.1:8188".into()),
            ..images("http://127.0.0.1:1337/v1", Some("flux"))
        };
        assert!(media_adapter(&both, llm).is_err());
        let none = MediaOptions {
            images_url: None,
            ..images("", None)
        };
        assert!(media_adapter(&none, llm).unwrap().is_none());
    }

    /// What `wire` builds for a fake run of a project in `dir`, its engine
    /// at an address where nothing listens.
    async fn wired_fake_run(dir: &std::path::Path) -> super::Wired {
        use tenaz_core::ledger::HarnessKind;
        let project = tenaz_core::project::Project::new(dir);
        let mut ledger = crate::testing::ledger_for(HarnessKind::Fake);
        ledger.config.base_url = Some("http://127.0.0.1:1/v1".into());
        project.save_ledger(&ledger).unwrap();
        let engine = super::EngineOptions {
            kind: super::EngineChoice::LoadApi,
            proxy: false,
            swap: false,
        };
        let harness = super::HarnessOptions {
            bin: "fake".into(),
            fx_args: vec![],
            acp_args: vec![],
            role_bins: BTreeMap::new(),
        };
        let media = MediaOptions {
            comfyui: None,
            workflows: BTreeMap::new(),
            images_url: None,
            image_model: None,
            meshes_url: None,
            mesh_model: None,
            timeout: Duration::from_secs(1),
        };
        super::wire(&project, &engine, &harness, &media)
            .await
            .unwrap()
    }

    /// A run that `wire` builds asks each subscription agent's CLI whether
    /// the user is signed in before the first session (ADR 0054), so a
    /// signed-out Codex stops the run instead of failing its sessions.
    #[tokio::test]
    async fn a_wired_run_checks_its_agents_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let wired = wired_fake_run(dir.path()).await;
        assert!(wired.deps.sign_in.is_some());
    }

    /// A fake run is given nothing that reads the engine: no adapter, no
    /// lease, no counters and no memory probe, which reads the engine's
    /// memory with local commands rather than over HTTP. The probe exists
    /// on macOS alone, so only there can its assertion fail.
    #[tokio::test]
    async fn a_wired_fake_run_reads_nothing_of_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let deps = wired_fake_run(dir.path()).await.deps;
        assert!(deps.engine.is_none());
        assert!(deps.lease.is_none());
        assert!(deps.engine_metrics.is_none());
        assert!(deps.memory.is_none());
    }

    /// The proxy of a dsh or Qwen Code run refuses that agent's summary
    /// request before it reaches the engine (there is none here).
    #[tokio::test]
    async fn a_run_s_proxy_refuses_its_agent_s_summary_request() {
        use tenaz_core::ledger::HarnessKind;
        let dir = tempfile::tempdir().unwrap();
        let project = tenaz_core::project::Project::new(dir.path());
        for (harness, prompt) in [
            (HarnessKind::Dsh, tenaz_acp::dsh::COMPACTION_PROMPT),
            (HarnessKind::Qwen, tenaz_acp::qwen::COMPACTION_PROMPT),
        ] {
            let (feed, _) = tokio::sync::broadcast::channel(8);
            let handle = super::start_proxy(
                "http://127.0.0.1:1/v1",
                Gate::new(),
                feed,
                tenaz_core::cache_report::CacheReport::new(),
                &super::Dials::default(),
                &project,
                &crate::testing::ledger_for(harness),
            )
            .await
            .unwrap();
            let summarize = serde_json::json!({"messages": [
                {"role": "user", "content": "build the map"},
                {"role": "user", "content": [{"type": "text", "text": format!("{prompt} …")}]}
            ]});
            let refused = tenaz_adapters::http::client()
                .post(format!("{}/chat/completions", handle.base_url()))
                .json(&summarize)
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status(), 400, "{harness}");
            handle.stop().await;
        }
    }

    /// A request the proxy sent again with a lower output limit reaches the
    /// sessions with the limit asked and the one that fit (ADR 0047).
    #[test]
    fn a_lowered_output_limit_reaches_the_sessions() {
        use tenaz_acp::EngineObservation;
        let (feed, mut sessions) = tokio::sync::broadcast::channel(8);
        let observe =
            super::proxy_observer(feed, tenaz_core::cache_report::CacheReport::new(), None);
        observe(tenaz_proxy::ProxyEvent::OutputLimitLowered {
            request: 3,
            asked: 16384,
            fits: 13186,
        });
        let got = sessions.try_recv();
        assert!(
            matches!(
                got,
                Ok(EngineObservation::OutputLimitLowered {
                    asked: 16384,
                    fits: 13186
                })
            ),
            "{got:?}"
        );
    }

    /// Whether the engine reports its cached tokens is read from the
    /// engine's responses alone: another endpoint's say nothing of it.
    #[test]
    fn the_cache_report_hears_only_the_engine() {
        let (feed, _sessions) = tokio::sync::broadcast::channel(8);
        let report = tenaz_core::cache_report::CacheReport::new();
        let observe = super::proxy_observer(feed, report.clone(), None);
        let completed =
            |endpoint: Option<&str>, cached_tokens| tenaz_proxy::ProxyEvent::Completed {
                request: 1,
                path: "/v1/chat/completions".to_owned(),
                endpoint: endpoint.map(str::to_owned),
                status: 200,
                stream: false,
                usage: Some(tenaz_proxy::ProxyUsage {
                    prompt_tokens: 10,
                    cached_tokens,
                    completion_tokens: 1,
                    reasoning_tokens: 0,
                }),
                finish_reason: None,
                timings: None,
                sent: None,
                first_byte_ms: None,
                total_ms: 1,
            };
        observe(completed(Some("cloud"), Some(0)));
        assert_eq!(report.reported(), None);
        observe(completed(None, None));
        assert_eq!(report.reported(), Some(false));
        // An endpoint that names its cached tokens does not make the
        // engine one that does.
        observe(completed(Some("cloud"), Some(5)));
        assert_eq!(report.reported(), Some(false));
    }

    /// Only a dsh or Qwen Code run's proxy refuses a summary request.
    #[test]
    fn other_agents_runs_refuse_no_summary_request() {
        use tenaz_core::ledger::HarnessKind;
        for harness in [
            HarnessKind::Fx,
            HarnessKind::Pi,
            HarnessKind::OpenCode,
            HarnessKind::Acp,
            HarnessKind::Fake,
        ] {
            let mut proxy = tenaz_proxy::Proxy::new(
                "http://127.0.0.1:1",
                tenaz_adapters::http::client(),
                Gate::new(),
                Arc::new(|_| {}),
            );
            super::set_up_for_run(
                &mut proxy,
                &crate::testing::ledger_for(harness),
                &Dials::default(),
            );
            assert!(proxy.compaction_prompt_openings.is_empty(), "{harness}");
        }
    }

    /// A role in Qwen Code has its summary requests refused in a run on
    /// another harness, so the proxy refuses them whichever session sends
    /// them (ADR 0054).
    #[test]
    fn a_role_s_harness_has_its_summary_requests_refused_too() {
        use tenaz_core::ledger::HarnessKind;
        use tenaz_core::role::Role;
        use tenaz_core::role_harnesses::RoleHarness;
        let mut ledger = crate::testing::ledger_for(HarnessKind::Pi);
        ledger.config.role_harnesses.insert(
            Role::Reviewer,
            RoleHarness {
                kind: HarnessKind::Qwen,
                version: "1".into(),
            },
        );
        let mut proxy = tenaz_proxy::Proxy::new(
            "http://127.0.0.1:1",
            tenaz_adapters::http::client(),
            Gate::new(),
            Arc::new(|_| {}),
        );
        super::set_up_for_run(&mut proxy, &ledger, &Dials::default());
        assert_eq!(
            proxy.compaction_prompt_openings,
            [tenaz_acp::compaction_prompt(HarnessKind::Qwen).unwrap()]
        );
    }

    /// A run's proxy takes 16,384 as the limit of a request that names
    /// none and adds nothing, unless the run sets its own limit, which it
    /// then also puts into such requests (Qwen Code sends none).
    #[test]
    fn the_proxy_takes_the_run_s_output_limit() {
        use tenaz_core::ledger::HarnessKind;
        let proxy_for = |ledger: &tenaz_core::ledger::Ledger| {
            let mut proxy = tenaz_proxy::Proxy::new(
                "http://127.0.0.1:1",
                tenaz_adapters::http::client(),
                Gate::new(),
                Arc::new(|_| {}),
            );
            super::set_up_for_run(&mut proxy, ledger, &Dials::default());
            proxy.output_limit
        };
        let mut ledger = crate::testing::ledger_for(HarnessKind::Qwen);
        assert_eq!(proxy_for(&ledger), Some(OutputLimit::Assumed(16_384)));
        ledger
            .params
            .apply_override("maxOutputTokens=65536")
            .unwrap();
        assert_eq!(proxy_for(&ledger), Some(OutputLimit::Imposed(65_536)));
    }

    #[test]
    fn the_proxy_fills_in_a_pinned_temperature() {
        let defaults = request_defaults(Some(0.0));
        assert_eq!(
            serde_json::Value::Object(defaults),
            serde_json::json!({"temperature": 0.0})
        );
        assert!(request_defaults(None).is_empty());
    }
}
