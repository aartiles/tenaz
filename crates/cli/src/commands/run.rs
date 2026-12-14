//! `tenaz run`: the launch settings, the wiring, and the run until it
//! ends, pauses or fails, with its exit code.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;

use tenaz_core::ledger::{EngineApi, Launch, Ledger, ModelConfig, Phase, swap_refusal};
use tenaz_core::mcp_servers::{check_role_servers, check_servers, parse_mcp_servers};
use tenaz_core::orchestrator::{Restart, RunOptions, Runner};
use tenaz_core::project::Project;
use tenaz_core::role::Role;
use tokio_util::sync::CancellationToken;

use super::harness_bins::HarnessBins;
use super::{
    EngineKind, initialized, move_private, pinned_path, pinned_workflows, runner_version, templates,
};
use crate::{wiring, worktree};

mod repin;

/// `tenaz run`. Every launch flag is optional: without it the value pinned
/// in run.json is used; with it, the new value is used and saved there.
#[derive(clap::Args, Debug)]
pub(crate) struct RunArgs {
    /// The run's directory: the one init printed (a worktree for an existing repository).
    #[arg(long, default_value = ".")]
    project: PathBuf,
    /// Continue a BLOCKED run.
    #[arg(long)]
    resume: bool,
    /// Build the tasks still todo in a run that ended with gaps,
    /// then review the product once more.
    #[arg(long, conflicts_with = "resume")]
    reopen: bool,
    /// With --reopen: the final reviews the reopened run may take; the
    /// loop builds what each but the last adds (default 1; at least 1).
    /// A reopen never lowers the run's limit: one that had more reviews
    /// left keeps them.
    #[arg(long, value_name = "N", requires = "reopen", value_parser = clap::value_parser!(NonZeroU32))]
    final_cycles: Option<NonZeroU32>,
    /// Record a failed preflight and run anyway; not when the engine could
    /// not take its requests (out of memory, busy, not reached).
    #[arg(long)]
    allow_weak_engine: bool,
    /// Copy the binary's templates into a started run.
    #[arg(long)]
    refresh_templates: bool,
    /// Move a role to another harness, `ROLE=HARNESS` (repeatable),
    /// checked as init checks it; without --model-for the role takes the
    /// run's model, and the run's harness brings it back (ADR 0057).
    #[arg(long = "harness-for", value_name = "ROLE=HARNESS")]
    harnesses_for: Vec<String>,
    /// Move a role to another model, `ROLE=ID` (repeatable); without
    /// --harness-for the role keeps its harness, and the run's --model
    /// brings it back.
    #[arg(long = "model-for", value_name = "ROLE=ID")]
    models_for: Vec<String>,
    /// The context window of a --model-for model, `ROLE=N` (repeatable;
    /// default: the window another role pins for that model, else Pi's
    /// models.json as at init, else the run's).
    #[arg(long = "context-window-for", value_name = "ROLE=N")]
    context_windows_for: Vec<String>,
    #[command(flatten)]
    bins: HarnessBins,
    /// Arguments that put fx in ACP mode (default: acp).
    #[arg(long, value_delimiter = ' ')]
    fx_args: Option<Vec<String>>,
    /// Arguments that put the generic agent (--harness acp) in ACP mode
    /// (default: none). It may start with `-`.
    #[arg(long, value_delimiter = ' ', allow_hyphen_values = true)]
    acp_args: Option<Vec<String>>,
    /// The engine API (default: the one pinned at init).
    #[arg(long, value_enum)]
    engine: Option<EngineKind>,
    /// Generic engine: the command that starts it (the whole command line).
    #[arg(long)]
    engine_start: Option<String>,
    /// Generic engine: the command that stops it.
    #[arg(long)]
    engine_stop: Option<String>,
    /// Talk to the engine directly instead of through the proxy.
    #[arg(long)]
    no_proxy: bool,
    /// Keep one of the run's models loaded at a time and swap them before
    /// each session (needs a --model-for map and --engine load-api).
    #[arg(long, conflicts_with = "no_swap_models")]
    swap_models: bool,
    /// Keep every model of the run loaded at once again.
    #[arg(long)]
    no_swap_models: bool,
    /// `ComfyUI` base URL; enables the image tool.
    #[arg(long)]
    comfyui: Option<String>,
    /// Image workflows, `name=path.json`; replaces the pinned ones.
    #[arg(long = "workflow")]
    workflows: Vec<String>,
    /// Base URL of an `OpenAI` Images API; replaces the pinned one.
    #[arg(long)]
    images: Option<String>,
    /// The image model to ask the `--images` API for.
    #[arg(long)]
    image_model: Option<String>,
    /// Base URL of an image-to-3D API; replaces the pinned one.
    #[arg(long)]
    meshes: Option<String>,
    /// The 3D model to ask the `--meshes` API for.
    #[arg(long)]
    mesh_model: Option<String>,
    /// Media job time limit, in seconds.
    #[arg(long)]
    media_timeout: Option<u64>,
    /// MCP servers of your own, `name=url`; replaces the pinned ones.
    #[arg(long = "mcp")]
    mcp_servers: Vec<String>,
    /// Drop the pinned --mcp servers.
    #[arg(long, conflicts_with = "mcp_servers")]
    no_mcp: bool,
}

impl RunArgs {
    /// `launch` with this command line's flags applied, for a run
    /// configured as `config`.
    fn apply(&self, launch: &Launch, config: &ModelConfig) -> anyhow::Result<Launch> {
        let mut next = launch.clone();
        if let Some(engine) = self.engine {
            next.engine = engine.api();
        }
        replace(&mut next.engine_start, self.engine_start.as_ref());
        replace(&mut next.engine_stop, self.engine_stop.as_ref());
        next.no_proxy |= self.no_proxy;
        if self.swap_models || self.no_swap_models {
            next.swap_models = self.swap_models;
        }
        self.pin_bins(&mut next, config);
        replace(&mut next.fx_args, self.fx_args.as_ref());
        replace(&mut next.acp_args, self.acp_args.as_ref());
        replace(&mut next.comfyui, self.comfyui.as_ref());
        if !self.workflows.is_empty() {
            next.workflows = pinned_workflows(&self.workflows)?;
        }
        replace(&mut next.images_url, self.images.as_ref());
        replace(&mut next.image_model, self.image_model.as_ref());
        replace(&mut next.meshes_url, self.meshes.as_ref());
        replace(&mut next.mesh_model, self.mesh_model.as_ref());
        replace(&mut next.media_timeout_sec, self.media_timeout.as_ref());
        if self.no_mcp {
            next.mcp_servers.clear();
        } else if !self.mcp_servers.is_empty() {
            next.mcp_servers = parse_mcp_servers(&self.mcp_servers)?;
        }
        Ok(next)
    }

    /// Pins in `launch` the executable given for the run's harness and for
    /// each harness its roles run in (ADR 0054); a flag for a harness the
    /// run does not use is ignored.
    fn pin_bins(&self, launch: &mut Launch, config: &ModelConfig) {
        if let Some(bin) = self.bins.get(config.harness) {
            launch.harness_bin = Some(pinned_path(bin));
        }
        for kind in config.role_kinds() {
            if let Some(bin) = self.bins.get(kind) {
                launch.harness_bins.insert(kind, pinned_path(bin));
            }
        }
    }

    /// The run's pinned launch with these flags applied, refused when it
    /// leaves out the proxy a role on another endpoint needs, swaps models
    /// the run cannot swap or names MCP servers its harness would not see.
    /// A refused launch is not saved.
    fn launch_for(&self, ledger: &tenaz_core::ledger::Ledger) -> anyhow::Result<Launch> {
        let config = &ledger.config;
        let launch = self.apply(&ledger.launch, config)?;
        if let Some(why) = config.endpoints.proxy_refusal(launch.no_proxy) {
            anyhow::bail!(why);
        }
        let engine_role_models = config.engine_serves_several_models();
        if let Some(why) = swap_refusal(launch.engine, launch.swap_models, engine_role_models) {
            anyhow::bail!("{why}; tenaz run --no-swap-models turns swapping off");
        }
        let fix = if self.mcp_servers.is_empty() {
            "tenaz run --no-mcp drops the pinned servers"
        } else {
            "drop --mcp: a run keeps the harness init gave it"
        };
        check_servers(&launch.mcp_servers, config.harness)
            .map_err(|why| anyhow::anyhow!("{why}; {fix}"))?;
        let role_fix = if self.harnesses_for.is_empty() {
            fix.to_owned()
        } else {
            format!("{fix}, or leave out the --harness-for that moves it there")
        };
        let roles = Role::ALL
            .into_iter()
            .filter_map(|role| Some((role, config.own_harness(role)?)));
        check_role_servers(&launch.mcp_servers, roles)
            .map_err(|(role, why)| anyhow::anyhow!("{why}, where {role} runs; {role_fix}"))?;
        Ok(launch)
    }
}

/// Applies the flags that change `run.json` to `ledger` and saves them:
/// roles a move takes elsewhere, with their record, or else a new
/// launch. Nothing is saved when a check refuses the flags.
fn save_flags(args: &RunArgs, project: &Project, ledger: &mut Ledger) -> anyhow::Result<Launch> {
    let loaded = ledger.clone();
    let repinned = args.repin(ledger)?;
    if let Some(repinned) = &repinned {
        ledger.config.clone_from(&repinned.config);
    }
    let launch = args.launch_for(ledger)?;
    let launch_changed = launch != ledger.launch;
    ledger.launch = launch.clone();
    if let Some(repinned) = repinned {
        args.save_move(
            project,
            repin::RunJson {
                loaded: &loaded,
                ledger,
            },
            repinned,
        )?;
    } else if launch_changed {
        let _lock = repin::lock_unchanged(project, &loaded)?;
        project.save_ledger(ledger)?;
        tracing::info!("saved the new launch settings in .tenaz/run.json");
    }
    Ok(launch)
}

/// `slot` takes the value of `flag` when the flag was given.
fn replace<T: Clone>(slot: &mut Option<T>, flag: Option<&T>) {
    if let Some(value) = flag {
        *slot = Some(value.clone());
    }
}

/// `tenaz run`: works on the goal until it ends, pauses or fails.
pub(crate) async fn execute(args: RunArgs) -> anyhow::Result<ExitCode> {
    let project = move_private(initialized(args.project.clone())?)?;
    let mut ledger = project.load_ledger()?;
    // Before anything is started or saved: a hand-edited run.json can pin
    // what `init` refuses to.
    tenaz_core::role_harnesses::check_pins(&ledger.config)
        .map_err(|why| anyhow::anyhow!("run.json: {why}"))?;
    // No process the run starts from here inherits an endpoint's key.
    let _kept_out = crate::wiring::keep_keys_out(&ledger.config.endpoints);
    if let Some(origin) = &ledger.origin {
        tracing::info!("{}", worktree::describe(origin));
    }
    let launch = save_flags(&args, &project, &mut ledger)?;
    let stop = CancellationToken::new();
    spawn_signal_handler(stop.clone());
    let workflow_specs: Vec<String> = launch
        .workflows
        .iter()
        .map(|(name, path)| format!("{name}={path}"))
        .collect();
    let media = wiring::MediaOptions {
        comfyui: launch.comfyui.clone(),
        workflows: wiring::parse_workflows(&workflow_specs)?,
        images_url: launch.images_url.clone(),
        image_model: launch.image_model.clone(),
        meshes_url: launch.meshes_url.clone(),
        mesh_model: launch.mesh_model.clone(),
        timeout: std::time::Duration::from_secs(launch.media_timeout_sec.unwrap_or(1800)),
    };
    let engine = wiring::EngineOptions {
        kind: match launch.engine {
            EngineApi::LoadApi => wiring::EngineChoice::LoadApi,
            EngineApi::Generic => wiring::EngineChoice::Generic {
                start: launch.engine_start.clone(),
                stop: launch.engine_stop.clone(),
            },
        },
        proxy: !launch.no_proxy,
        swap: launch.swap_models,
    };
    let harness = harness_options(&ledger.config, &launch);
    let wired = wiring::wire(&project, &engine, &harness, &media).await?;
    let mut runner = Runner::open(project.clone(), wired.deps, stop)?;
    let options = RunOptions {
        restart: args.restart(),
        allow_weak_engine: args.allow_weak_engine,
        refresh_templates: args.refresh_templates.then(templates),
        runner_version: runner_version(),
    };
    let outcome = runner.run(options).await;
    wired.services.stop().await;
    outcome?;
    Ok(run_exit_code(&project.load_ledger()?))
}

/// The harnesses' executables and arguments `launch` pins for a run
/// configured as `config`: the kind's default program when no executable
/// is pinned for it; a role's harness falls back the same way when it is
/// built.
fn harness_options(config: &ModelConfig, launch: &Launch) -> wiring::HarnessOptions {
    wiring::HarnessOptions {
        bin: PathBuf::from(
            launch
                .harness_bin
                .as_deref()
                .unwrap_or_else(|| super::harness_bins::default_program(config.harness)),
        ),
        fx_args: launch
            .fx_args
            .clone()
            .unwrap_or_else(|| vec!["acp".to_owned()]),
        acp_args: launch.acp_args.clone().unwrap_or_default(),
        role_bins: launch
            .harness_bins
            .iter()
            .map(|(kind, bin)| (*kind, PathBuf::from(bin)))
            .collect(),
    }
}

impl RunArgs {
    /// What `--resume` or `--reopen` asks of a run that stopped; clap
    /// refuses both at once.
    fn restart(&self) -> Restart {
        match (self.resume, self.reopen) {
            (true, _) => Restart::Resume,
            (_, true) => Restart::Reopen(self.final_cycles.unwrap_or(NonZeroU32::MIN)),
            _ => Restart::No,
        }
    }
}

/// `run`'s exit code once it returns without an error: 0 when the goal is
/// met, then one code per way it can stop short. 1 is any error and 2 a
/// usage error.
fn run_exit_code(ledger: &tenaz_core::ledger::Ledger) -> ExitCode {
    match ledger.phase {
        Phase::Complete => ExitCode::SUCCESS,
        Phase::CompleteWithGaps => ExitCode::from(3),
        Phase::Blocked => ExitCode::from(4),
        // A run that returns without an error and still runs paused.
        _ => ExitCode::from(5),
    }
}

/// Ctrl-C or SIGTERM pause the run; a second signal is left to the OS.
fn spawn_signal_handler(stop: CancellationToken) {
    tokio::spawn(async move {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = ctrl_c.await;
        }
        tracing::info!("stop requested: the run pauses after the current session");
        stop.cancel();
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use clap::Parser as _;
    use tenaz_core::ledger::HarnessKind;
    use tenaz_core::mcp_servers::McpServerError;

    use super::*;

    pub(super) fn run_args(line: &[&str]) -> RunArgs {
        let crate::Command::Run(args) = crate::Cli::parse_from(line).command else {
            panic!("not a run line: {line:?}");
        };
        *args
    }

    /// `run` turns swapping on and off; without either flag the pinned
    /// value stays.
    #[test]
    fn swap_models_is_turned_on_and_off_by_run() {
        let swap = |line: &[&str], pinned: bool| {
            let launch = Launch {
                swap_models: pinned,
                ..Launch::default()
            };
            let next = run_args(line)
                .apply(&launch, &config_for(HarnessKind::Fx))
                .unwrap();
            next.swap_models
        };
        assert!(swap(&["tenaz", "run", "--swap-models"], false));
        assert!(!swap(&["tenaz", "run", "--no-swap-models"], true));
        assert!(swap(&["tenaz", "run"], true));
        assert!(!swap(&["tenaz", "run"], false));
    }

    #[test]
    fn run_pins_the_generic_agent_s_arguments() {
        let launch = Launch::default();
        let line = ["tenaz", "run", "--acp-args", "--profile acp"];
        let next = run_args(&line)
            .apply(&launch, &config_for(HarnessKind::Acp))
            .unwrap();
        assert_eq!(
            next.acp_args,
            Some(vec!["--profile".to_owned(), "acp".to_owned()])
        );
        let kept = run_args(&["tenaz", "run"])
            .apply(&next, &config_for(HarnessKind::Acp))
            .unwrap();
        assert_eq!(kept.acp_args, next.acp_args);
    }

    /// A role's harness's flag replaces its pinned executable and leaves
    /// the run's harness's alone (ADR 0054).
    #[test]
    fn run_replaces_a_role_s_harness_binary_with_its_flag() {
        let launch = Launch {
            harness_bin: Some("/pinned/pi".into()),
            harness_bins: BTreeMap::from([(HarnessKind::OpenCode, "/pinned/opencode".into())]),
            ..Launch::default()
        };
        let line = ["tenaz", "run", "--opencode-bin", "/opt/opencode"];
        let next = run_args(&line)
            .apply(&launch, &opencode_reviewer(HarnessKind::Pi).config)
            .unwrap();
        assert_eq!(next.harness_bin.as_deref(), Some("/pinned/pi"));
        assert_eq!(
            next.harness_bins,
            BTreeMap::from([(HarnessKind::OpenCode, "/opt/opencode".into())])
        );
    }

    #[test]
    fn run_replaces_the_pinned_binary_only_with_its_harness_s_flag() {
        let launch = Launch {
            harness_bin: Some("/pinned/qwen".into()),
            ..Launch::default()
        };
        let bin = |line: &[&str]| {
            let next = run_args(line)
                .apply(&launch, &config_for(HarnessKind::Qwen))
                .unwrap();
            next.harness_bin
        };
        let both = [
            "tenaz",
            "run",
            "--fx-bin",
            "/opt/fx",
            "--qwen-bin",
            "/opt/qwen",
        ];
        assert_eq!(bin(&both), Some("/opt/qwen".to_owned()));
        assert_eq!(
            bin(&["tenaz", "run", "--fx-bin", "/opt/fx"]),
            Some("/pinned/qwen".to_owned())
        );
    }

    fn servers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(n, u)| ((*n).to_owned(), (*u).to_owned()))
            .collect()
    }

    /// The servers `line` leaves the run with when `pinned` were pinned.
    fn mcp_after(
        line: &[&str],
        pinned: &[(&str, &str)],
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let launch = Launch {
            mcp_servers: servers(pinned),
            ..Launch::default()
        };
        Ok(run_args(line)
            .apply(&launch, &config_for(HarnessKind::Fx))?
            .mcp_servers)
    }

    const PINNED: [(&str, &str); 1] = [("old", "http://o/")];

    #[test]
    fn run_keeps_the_pinned_mcp_servers_without_a_flag() {
        assert_eq!(
            mcp_after(&["tenaz", "run"], &PINNED).unwrap(),
            servers(&PINNED)
        );
    }

    #[test]
    fn run_mcp_replaces_the_pinned_servers() {
        let line = ["tenaz", "run", "--mcp", "blender=http://127.0.0.1:9191/"];
        assert_eq!(
            mcp_after(&line, &PINNED).unwrap(),
            servers(&[("blender", "http://127.0.0.1:9191/")])
        );
    }

    #[test]
    fn run_no_mcp_clears_the_pinned_servers() {
        assert!(
            mcp_after(&["tenaz", "run", "--no-mcp"], &PINNED)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn run_restarts_as_its_flag_says() {
        assert_eq!(run_args(&["tenaz", "run"]).restart(), Restart::No);
        let resume = run_args(&["tenaz", "run", "--resume"]);
        assert_eq!(resume.restart(), Restart::Resume);
        let reopen = run_args(&["tenaz", "run", "--reopen"]);
        assert_eq!(reopen.restart(), Restart::Reopen(NonZeroU32::MIN));
        let three = run_args(&["tenaz", "run", "--reopen", "--final-cycles", "3"]);
        assert_eq!(
            three.restart(),
            Restart::Reopen(NonZeroU32::new(3).unwrap())
        );
    }

    #[test]
    fn run_final_cycles_needs_reopen() {
        let alone = ["tenaz", "run", "--final-cycles", "3"];
        let error = crate::Cli::try_parse_from(alone).err().unwrap();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn run_final_cycles_refuses_zero() {
        let zero = ["tenaz", "run", "--reopen", "--final-cycles", "0"];
        let error = crate::Cli::try_parse_from(zero).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
    }

    #[test]
    fn run_reopen_conflicts_with_resume() {
        let both = ["tenaz", "run", "--reopen", "--resume"];
        let error = crate::Cli::try_parse_from(both).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn run_no_mcp_conflicts_with_mcp() {
        let both = ["tenaz", "run", "--mcp", "a=http://h/", "--no-mcp"];
        let error = crate::Cli::try_parse_from(both).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn run_refuses_a_bad_mcp_server() {
        let error = mcp_after(&["tenaz", "run", "--mcp", "media=http://m/"], &[]).unwrap_err();
        assert_eq!(error.to_string(), McpServerError::Reserved.to_string());
    }

    /// The configuration of a run on `harness`.
    fn config_for(harness: HarnessKind) -> ModelConfig {
        crate::testing::ledger_for(harness).config
    }

    /// A ledger on `harness` whose reviewer runs in `OpenCode`, with the
    /// MCP servers pinned.
    pub(super) fn opencode_reviewer(harness: HarnessKind) -> tenaz_core::ledger::Ledger {
        let mut ledger = pinned_on(harness);
        let pinned = tenaz_core::role_harnesses::RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1".into(),
        };
        ledger.config.role_harnesses.insert(Role::Reviewer, pinned);
        ledger
    }

    /// A role's harness that would not see the pinned MCP servers stops
    /// the run as the run's would, naming the role; `--no-mcp` lets it
    /// start (ADR 0054).
    #[test]
    fn mcp_a_role_s_harness_would_not_see_is_refused() {
        let mut ledger = opencode_reviewer(HarnessKind::Fx);
        ledger
            .config
            .role_harnesses
            .get_mut(&Role::Reviewer)
            .unwrap()
            .kind = HarnessKind::Pi;
        let why = run_args(&["tenaz", "run"]).launch_for(&ledger).unwrap_err();
        assert_eq!(
            why.to_string(),
            format!(
                "{}, where reviewer runs; tenaz run --no-mcp drops the pinned servers",
                McpServerError::NotPassed(HarnessKind::Pi)
            )
        );
        let cleared = run_args(&["tenaz", "run", "--no-mcp"]);
        assert!(cleared.launch_for(&ledger).is_ok());
        assert!(
            run_args(&["tenaz", "run"])
                .launch_for(&opencode_reviewer(HarnessKind::Fx))
                .is_ok()
        );
    }

    /// The executables a run starts: the pinned ones, the kind's default
    /// program when none is pinned, and a role's only when pinned, as its
    /// harness falls back to its default program when built.
    #[test]
    fn a_run_starts_the_pinned_executables() {
        let ledger = opencode_reviewer(HarnessKind::Pi);
        let bare = harness_options(&ledger.config, &Launch::default());
        assert_eq!(bare.bin, PathBuf::from("pi"));
        assert!(bare.role_bins.is_empty());
        let launch = Launch {
            harness_bin: Some("/opt/pi".into()),
            harness_bins: BTreeMap::from([(HarnessKind::OpenCode, "/opt/opencode".into())]),
            ..Launch::default()
        };
        let pinned = harness_options(&ledger.config, &launch);
        assert_eq!(pinned.bin, PathBuf::from("/opt/pi"));
        assert_eq!(
            pinned.role_bins,
            BTreeMap::from([(HarnessKind::OpenCode, PathBuf::from("/opt/opencode"))])
        );
    }

    /// A ledger for `harness` with two servers pinned.
    fn pinned_on(harness: HarnessKind) -> tenaz_core::ledger::Ledger {
        let mut ledger = crate::testing::ledger_for(harness);
        ledger.launch.mcp_servers = servers(&PINNED);
        ledger
    }

    /// A ledger whose reviewer is served by a cloud endpoint.
    fn with_cloud_reviewer() -> tenaz_core::ledger::Ledger {
        let mut ledger = crate::testing::ledger_for(HarnessKind::Fx);
        ledger.config.endpoints = tenaz_core::endpoints::Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "CLOUD_KEY",
            &[tenaz_core::role::Role::Reviewer],
        );
        ledger
    }

    /// A run that gives a role to another endpoint keeps its launch
    /// (ADR 0049): the proxy sends that role's requests there.
    #[test]
    fn a_run_with_a_role_on_another_endpoint_keeps_its_launch() {
        let ledger = with_cloud_reviewer();
        let launch = run_args(&["tenaz", "run"]).launch_for(&ledger).unwrap();
        assert_eq!(launch, ledger.launch);
    }

    /// `--no-proxy` is refused before it is saved: the proxy is what
    /// sends a role to its endpoint, and no run flag turns it back on.
    #[test]
    fn a_run_with_a_role_on_another_endpoint_refuses_no_proxy() {
        let why = run_args(&["tenaz", "run", "--no-proxy"])
            .launch_for(&with_cloud_reviewer())
            .unwrap_err();
        assert!(why.to_string().contains("needs the engine proxy"), "{why}");
    }

    #[test]
    fn pinned_servers_on_pi_or_dsh_are_refused_with_the_no_mcp_hint() {
        for harness in [HarnessKind::Dsh, HarnessKind::Pi] {
            let why = run_args(&["tenaz", "run"])
                .launch_for(&pinned_on(harness))
                .unwrap_err();
            assert_eq!(
                why.to_string(),
                format!(
                    "{}; tenaz run --no-mcp drops the pinned servers",
                    McpServerError::NotPassed(harness)
                ),
                "{harness}"
            );
        }
    }

    #[test]
    fn no_mcp_lets_a_pi_or_dsh_run_start() {
        let cleared = run_args(&["tenaz", "run", "--no-mcp"]);
        for harness in [HarnessKind::Dsh, HarnessKind::Pi] {
            assert!(cleared.launch_for(&pinned_on(harness)).is_ok(), "{harness}");
        }
    }

    #[test]
    fn mcp_given_to_pi_or_dsh_is_refused_with_drop_mcp() {
        let given = run_args(&["tenaz", "run", "--mcp", "a=http://h/"]);
        for harness in [HarnessKind::Dsh, HarnessKind::Pi] {
            let why = given
                .launch_for(&crate::testing::ledger_for(harness))
                .unwrap_err();
            assert_eq!(
                why.to_string(),
                format!(
                    "{}; drop --mcp: a run keeps the harness init gave it",
                    McpServerError::NotPassed(harness)
                ),
                "{harness}"
            );
        }
    }

    #[test]
    fn pinned_servers_on_fx_are_kept() {
        assert!(
            run_args(&["tenaz", "run"])
                .launch_for(&pinned_on(HarnessKind::Fx))
                .is_ok()
        );
    }

    /// A server edited into `run.json` by hand is checked again at `run`.
    #[test]
    fn run_checks_the_pinned_servers_again() {
        let mut ledger = crate::testing::ledger_for(HarnessKind::Fx);
        ledger.launch.mcp_servers = servers(&[("media", "http://m/")]);
        let why = run_args(&["tenaz", "run"]).launch_for(&ledger).unwrap_err();
        assert_eq!(
            why.to_string(),
            format!(
                "{}; tenaz run --no-mcp drops the pinned servers",
                McpServerError::Reserved
            )
        );
    }

    /// The error names the pinned server, not `--mcp`, which was not given.
    #[test]
    fn a_bad_pinned_server_is_named_without_the_flag() {
        let mut ledger = crate::testing::ledger_for(HarnessKind::Fx);
        ledger.launch.mcp_servers = servers(&[("b", "ftp://x")]);
        let why = run_args(&["tenaz", "run"]).launch_for(&ledger).unwrap_err();
        assert_eq!(
            why.to_string(),
            "MCP server b needs an http:// or https:// URL with a host and no spaces, \
             got \"ftp://x\"; tenaz run --no-mcp drops the pinned servers"
        );
    }
}
