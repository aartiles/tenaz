//! The application service: runs a project from its ledger to the end,
//! session by session, through the ports.

mod bootstrap;
mod endpoint_check;
mod init;
mod phases;
mod preflight;
mod recovery;
mod reopen;
mod sampler;
#[cfg(test)]
mod scenarios;
mod session;
mod sign_in_check;
mod status;

use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;

use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use init::{InitOptions, Templates, init};
// Only the scripted harness (`testing`) reads these.
#[cfg(any(test, feature = "testing"))]
pub(crate) use phases::{CONFLICTS_TITLE, REJECTED_REPLAN_TITLE};
pub use preflight::TOOL_PROBE_FILE;
pub use sampler::Sampler;
/// The scripted harness knows the prompts about invalid cards, refused
/// reopens and a conflict that does not stand by these.
#[cfg(any(test, feature = "testing"))]
pub(crate) use session::{INVALID_CARDS, PASSING_CONFLICT, REFUSED_REOPENS};
/// Scenarios find these prompts in a session record by these names.
#[cfg(test)]
pub(crate) use session::{
    INVALID_CARDS_NOTE, OWN_CHECKS_NOTE, PASSING_CONFLICT_NOTE, REFUSED_REOPENS_NOTE,
};
pub use status::{TOOL_REPAIRS, status_json, status_text};

use crate::lease::LeaseError;
use crate::ledger::{JournalRecord, Ledger, Phase, Preflight};
use crate::params::RunParams;
use crate::ports::{
    Clock, EngineAdapter, EngineError, EngineMetricsSource, Harness, HarnessError, MemoryProbe,
    Notifier, Vcs, VcsError, VerifyRunner,
};
use crate::project::{BRIEF, ORCHESTRATOR_LOG, PROTOCOL, Project, RunLock};
use crate::util::sha256_hex;

/// The ports a run needs.
#[derive(Clone)]
pub struct Deps {
    pub harness: Arc<dyn Harness>,
    pub vcs: Arc<dyn Vcs>,
    pub verify: Arc<dyn VerifyRunner>,
    /// Runs the heavy jobs builders declare (ADR 0010).
    pub jobs: Arc<dyn crate::ports::JobRunner>,
    pub clock: Arc<dyn Clock>,
    pub notifier: Arc<dyn Notifier>,
    /// The LLM engine, to check that the model is served before a session.
    pub engine: Option<Arc<dyn EngineAdapter>>,
    /// The lease over the engines; before a session it makes sure the LLM is resident.
    pub lease: Option<Arc<crate::lease::LeaseManager>>,
    pub engine_metrics: Option<Arc<dyn EngineMetricsSource>>,
    pub memory: Option<Arc<dyn MemoryProbe>>,
    /// Lowers the engine proxy's reasoning effort for a session; `None` without a proxy.
    pub effort: Option<crate::effort::EffortDial>,
    /// What the engine proxy saw of the engine's cached-token counts; `None` without a proxy.
    pub cache_report: Option<crate::cache_report::CacheReport>,
    /// Where the engine proxy sends the session's requests (ADR 0049);
    /// `None` without a proxy or without other endpoints.
    pub endpoint: Option<crate::endpoints::EndpointDial>,
    /// Asks the run's other endpoints for their models with their keys
    /// (ADR 0049); `None` checks none.
    pub endpoint_check: Option<Arc<dyn crate::ports::EndpointCheck>>,
    /// Asks each subscription agent's CLI how the user is signed in
    /// (ADR 0054); `None` asks none.
    pub sign_in: Option<Arc<dyn crate::ports::SignInCheck>>,
    /// Where sessions may write, checked in a run without the sandbox
    /// (ADR 0008); `None` checks nothing.
    pub write_scope: Option<crate::write_scope::WriteScope>,
}

impl std::fmt::Debug for Deps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deps")
            .field("harness", &self.harness.info())
            .finish_non_exhaustive()
    }
}

/// Why a run stopped before its end.
#[derive(Debug, Error)]
pub enum RunError {
    /// Ctrl-C or SIGTERM: the run pauses where it is.
    #[error("paused during {0}")]
    Paused(String),
    /// Engine failures exhausted their retries: the run blocks.
    #[error("engine unavailable: {0}")]
    EngineUnavailable(String),
    /// Another endpoint's errors exhausted their retries (ADR 0049): the
    /// run blocks.
    #[error("endpoint unavailable: {0}")]
    EndpointUnavailable(String),
    /// The harness keeps ending before it reaches an engine that serves:
    /// the run blocks.
    #[error("harness failed: {0}")]
    HarnessFailed(String),
    /// A subscription agent reached its usage limit and the run does not
    /// wait for it to reset (ADR 0054): the run blocks.
    #[error("quota exhausted: {0}")]
    QuotaExhausted(String),
    /// A session's prompt cannot fit its model's window: the run blocks.
    #[error("prompt too large: {0}")]
    PromptTooLarge(String),
    #[error(transparent)]
    Harness(#[from] HarnessError),
    #[error("git: {0}")]
    Vcs(#[from] VcsError),
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    /// Another run took the run lock after a session removed its file:
    /// the ledger is that run's now, and this one stops without saving.
    #[error("{0}")]
    LockLost(String),
    /// A precondition the user must fix (missing files, changed pins).
    #[error("{0}")]
    Precondition(String),
}

/// How `run` treats a run that stopped where it cannot go on by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restart {
    /// Continue a run that is running or paused; report any other.
    #[default]
    No,
    /// `--resume`: continue a BLOCKED run; any other is treated as `No`.
    Resume,
    /// `--reopen`: send a run that ended `COMPLETE_WITH_GAPS` back to the
    /// loop with its `todo` tasks, and this many more final reviews (1
    /// unless `--final-cycles` says otherwise); refuse any other (ADR 0052,
    /// ADR 0053).
    Reopen(NonZeroU32),
}

/// Options for `run`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOptions {
    /// What to do with a run that stopped: resume, reopen or neither.
    pub restart: Restart,
    /// Record a failed preflight and run anyway.
    pub allow_weak_engine: bool,
    /// Copy changed templates into a started run.
    pub refresh_templates: Option<Templates>,
    /// The version string of this binary, journaled when it changes.
    pub runner_version: String,
}

/// A run in progress.
pub struct Runner {
    project: Project,
    deps: Deps,
    ledger: Ledger,
    params: RunParams,
    stop: CancellationToken,
    sampler: Option<Sampler>,
    /// The run lock, taken by [`Runner::run`] and again when a session
    /// removed its file.
    lock: Option<RunLock>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("project", &self.project)
            .field("phase", &self.ledger.phase)
            .finish_non_exhaustive()
    }
}

/// What continues a BLOCKED run, as the log and a refused `--reopen`
/// say it.
pub(crate) const RESUME_ADVICE: &str =
    "Fix the cause, then `tenaz run --resume` tries again from where it blocked.";

/// The pause between two checks that the engine serves the run's models.
pub(crate) const ENGINE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

impl Runner {
    /// Loads the ledger and checks the pins. `stop` pauses the run when cancelled.
    pub fn open(project: Project, deps: Deps, stop: CancellationToken) -> Result<Self, RunError> {
        if let Some(note) = project.legacy_layout_note() {
            return Err(RunError::Precondition(note));
        }
        if !project.exists(".tenaz/run.json") {
            return Err(RunError::Precondition(
                "No .tenaz/run.json; run init first".to_owned(),
            ));
        }
        let ledger = project.load_ledger()?;
        let params = ledger.params.clone();
        Ok(Self {
            project,
            deps,
            ledger,
            params,
            stop,
            sampler: None,
            lock: None,
        })
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    fn stopping(&self) -> bool {
        self.stop.is_cancelled()
    }

    fn now(&self) -> String {
        self.deps.clock.now_rfc3339()
    }

    /// Writes to the run log (stdout through tracing, and `orchestrator.log`
    /// in the private folder).
    pub(crate) fn log(&self, message: &str) {
        tracing::info!("{message}");
        if self.project.private_dir().exists() {
            let _ = self
                .project
                .append_private(ORCHESTRATOR_LOG, &format!("[{}] {message}\n", self.now()));
        }
    }

    pub(crate) fn journal(&self, record: JournalRecord) {
        if let Err(error) = self.project.append_journal(self.now(), record) {
            tracing::error!("cannot write the journal: {error}");
        }
    }

    pub(crate) fn save(&self) -> Result<(), RunError> {
        Ok(self.project.save_ledger(&self.ledger)?)
    }

    fn notify(&self, message: &str) {
        if self.params.notify {
            self.deps.notifier.notify(message);
        }
    }

    fn block(&mut self, reason: &str) -> Result<(), RunError> {
        self.ledger.phase_before_block = Some(self.ledger.phase);
        self.ledger.phase = Phase::Blocked;
        self.ledger.blocked_reason = Some(reason.to_owned());
        self.save()?;
        self.journal(JournalRecord::Run {
            outcome: "BLOCKED".to_owned(),
            reason: Some(reason.to_owned()),
        });
        self.log(&format!("BLOCKED: {reason}"));
        self.notify(&format!("Blocked: {reason}"));
        Ok(())
    }

    fn finish(&mut self, phase: Phase) -> Result<(), RunError> {
        self.ledger.phase = phase;
        self.ledger.ended_at = Some(self.now());
        self.ledger.checkpoint = Some(self.deps.vcs.commit_all(&format!("tenaz: {phase}"))?);
        self.save()?;
        self.journal(JournalRecord::Run {
            outcome: phase.to_string(),
            reason: None,
        });
        self.log(&format!("Run finished: {phase}"));
        self.notify(&format!("Finished: {phase}. The engine is free."));
        Ok(())
    }

    /// Checks that the pinned skills in `.tenaz/skills/` are unchanged.
    fn check_skills(&self) -> Result<(), RunError> {
        for skill in &self.ledger.skills {
            let dir = self.project.path(&format!(".tenaz/skills/{}", skill.name));
            if init::tree_hash(&dir)? != skill.sha256 {
                self.journal(JournalRecord::SkillChanged {
                    skill: skill.name.clone(),
                });
                return Err(RunError::Precondition(format!(
                    "The pinned skill {} in .tenaz/skills/ changed during the run; it must stay read-only",
                    skill.name
                )));
            }
        }
        Ok(())
    }

    /// Waits for the engine to serve the run's models, or the resident one
    /// when the run swaps them (up to 30 tries, [`ENGINE_WAIT`] apart), and
    /// logs the wait, `why`, once the first try fails. The last error when
    /// it still does not serve; `None` once it serves, or when the run is
    /// stopping, which callers check.
    async fn wait_for_engine(&self, why: &str) -> Option<RunError> {
        const TRIES: u32 = 30;
        for tried in 1..=TRIES {
            if self.stopping() {
                return None;
            }
            let error = self.engine_serving().await.err()?;
            if tried == TRIES {
                return Some(error);
            }
            if tried == 1 {
                self.log(&format!(
                    "  waiting for the LLMs to serve again {why}: {error}"
                ));
            }
            self.deps.clock.sleep(ENGINE_WAIT).await;
        }
        None
    }

    /// Whether the engine lists the run's models as loaded: the run's and
    /// each role's, all resident at once (ADR 0011), or the resident one
    /// when the run swaps them (ADR 0015). With a lease, the LLMs are
    /// loaded first when they are not resident (after a media job whose
    /// reload failed, for example); when that fails, the refusal names the
    /// models still missing and says why.
    async fn engine_serving(&self) -> Result<(), RunError> {
        let load_error = match &self.deps.lease {
            Some(lease) => lease.ensure_llm().await.err(),
            None => None,
        };
        self.serving_after(load_error).await
    }

    /// Before the first session of a `tenaz run`: each subscription agent
    /// is signed in (ADR 0054), the engine serves the run's models, and
    /// each other endpoint those of its roles (ADR 0049).
    async fn servers_ready(&self) -> Result<(), RunError> {
        self.agents_signed_in().await?;
        self.engine_ready().await?;
        self.endpoints_ready().await
    }

    /// As `engine_serving`, before the first session of a `tenaz run`: a
    /// run that swaps its models loads each of them alone, in turn, so a
    /// model that cannot load stops it now.
    async fn engine_ready(&self) -> Result<(), RunError> {
        let load_error = match &self.deps.lease {
            Some(lease) => lease.prepare_llms().await.err(),
            None => None,
        };
        match load_error {
            Some(error) if self.swaps() && !unreachable(&error) => {
                Err(RunError::Precondition(format!(
                    "a model of the run did not load alone at {} ({error}). The run swaps its \
                 models: each must load on its own.",
                    self.ledger.config.base_url.clone().unwrap_or_default(),
                )))
            }
            load_error => self.serving_after(load_error).await,
        }
    }

    /// Whether the run keeps one model loaded at a time (ADR 0015).
    fn swaps(&self) -> bool {
        self.deps.lease.as_ref().is_some_and(|l| l.swaps())
    }

    /// The refusal, if any, once the lease has loaded the LLMs or failed
    /// with `load_error`.
    async fn serving_after(&self, load_error: Option<LeaseError>) -> Result<(), RunError> {
        let missing = self.models_not_listed().await?;
        match (missing.is_empty(), load_error) {
            (true, None) => Ok(()),
            (true, Some(e)) => Err(RunError::Precondition(format!(
                "the run's models could not be loaded: {e}"
            ))),
            (false, load_error) => Err(RunError::Precondition(
                self.not_served(&missing, load_error),
            )),
        }
    }

    /// The run's models the engine does not list as loaded; none without
    /// an engine to ask.
    async fn models_not_listed(&self) -> Result<Vec<String>, RunError> {
        let Some(engine) = &self.deps.engine else {
            return Ok(Vec::new());
        };
        let ids = match &self.deps.lease {
            Some(lease) => lease.resident_models().await,
            None => self.ledger.config.engine_model_ids(),
        };
        let listed = engine.models().await.map_err(|e| {
            RunError::Precondition(format!(
                "{} not being served ({e}). Start the inference server first.",
                models_are(&ids)
            ))
        })?;
        // Listed as loaded is enough, as before: where the lease loaded a
        // model it has already waited for it to be ready (`ports::serves`).
        Ok(ids
            .into_iter()
            .filter(|id| !listed.iter().any(|m| &m.id == id && m.loaded))
            .collect())
    }

    /// The refusal for `missing` models, with why loading them failed.
    fn not_served(&self, missing: &[String], load_error: Option<LeaseError>) -> String {
        let why = load_error
            .map(|e| format!(" (loading failed: {e})"))
            .unwrap_or_default();
        let advice = if self.swaps() {
            "The run swaps its models: each must load on its own."
        } else if self.ledger.config.engine_serves_several_models() {
            "Start the inference server first, with every model of the run loaded at once."
        } else {
            "Start the inference server first."
        };
        format!(
            "{} not being served at {}{why}. {advice}",
            models_are(missing),
            self.ledger.config.base_url.clone().unwrap_or_default(),
        )
    }

    /// Writes and commits the given templates, then checks that the protocol
    /// every briefing starts with is there.
    fn refresh_templates(&mut self, templates: Option<&Templates>) -> Result<(), RunError> {
        if let Some(templates) = templates {
            init::refresh_templates(
                &self.project,
                self.deps.vcs.as_ref(),
                templates,
                &self.params,
            )?;
            let to = templates.sha256();
            self.journal(JournalRecord::TemplatesRefreshed {
                from: Some(self.ledger.templates_sha256.clone()),
                to: to.clone(),
            });
            self.ledger.templates_sha256 = to;
            self.save()?;
        }
        if !self.project.exists(PROTOCOL) {
            return Err(RunError::Precondition(format!(
                "{PROTOCOL} is missing; run again with --refresh-templates to write it"
            )));
        }
        Ok(())
    }

    /// Checks what `init` pinned before a run starts: the brief and the
    /// skills are unchanged, and the output limit fits the run's models.
    fn check_pins(&self) -> Result<(), RunError> {
        let brief = self
            .project
            .brief()
            .map_err(|_| RunError::Precondition(format!("{BRIEF} is missing")))?;
        if sha256_hex(&brief) != self.ledger.brief_sha256 {
            return Err(RunError::Precondition(format!(
                "{BRIEF} changed since init"
            )));
        }
        self.check_skills()?;
        self.check_output_limit()
    }

    /// Stops a run whose pinned output limit leaves a role's model no room
    /// for a prompt, and logs why a limit that fits only small sessions is
    /// risky (ADR 0041): `run.json` may have been edited since `init`.
    fn check_output_limit(&self) -> Result<(), RunError> {
        let warnings = crate::output_limit::check(&self.params, &self.ledger.config)
            .map_err(RunError::Precondition)?;
        for warning in warnings {
            self.log(&format!("warning: {warning}"));
        }
        Ok(())
    }

    /// Logs what the preflight found, and what it could not check.
    fn log_preflight(&self, preflight: &Preflight) {
        self.log(&preflight::line(Some(preflight)));
        if let Some(warning) = preflight::warnings(preflight) {
            self.log(warning);
        }
        if let Some(note) = preflight::engine_error_note(preflight) {
            self.log(&note);
        }
    }

    /// Runs the engine preflight unless an earlier one passed. `false` when
    /// a stop interrupted it and the run paused.
    async fn ensure_preflight(&mut self, allow_weak_engine: bool) -> Result<bool, RunError> {
        // A preflight from before the tool check is measured again.
        if self
            .ledger
            .preflight
            .as_ref()
            .is_some_and(|p| p.ok && (p.tools.is_some() || p.accepted_weak))
        {
            return Ok(true);
        }
        let preflight = self.preflight().await?;
        if self.stopping() {
            // An interrupted preflight says nothing about the engine:
            // not saved, so the next run measures it again.
            self.ledger.paused_at = Some(self.now());
            self.save()?;
            self.journal(JournalRecord::Paused {
                label: Some("preflight".to_owned()),
                role: None,
                task: None,
                attempt: None,
            });
            self.log("PAUSED during the preflight. Run again (no --resume needed) to continue.");
            return Ok(false);
        }
        let (preflight, outcome) =
            preflight::decide(preflight, self.ledger.config.harness, allow_weak_engine);
        self.log_preflight(&preflight);
        self.ledger.preflight = Some(preflight);
        self.save()?;
        match outcome {
            preflight::Outcome::Stop(error) => Err(RunError::Precondition(error)),
            preflight::Outcome::Passed | preflight::Outcome::AcceptedWeak => Ok(true),
        }
    }

    /// `--resume` on a blocked run: back to the phase it blocked in, and
    /// give back what that phase may try only once.
    fn unblock(&mut self) -> Result<(), RunError> {
        self.ledger.phase = self.ledger.phase_before_block.take().unwrap_or(Phase::Loop);
        self.ledger.blocked_reason = None;
        // Whatever the block, the replan for no task ready may run once
        // more: the cards may have been fixed, or a new Tenaz may route
        // them. At worst a resume costs one replan.
        self.ledger.stuck_replanned = false;
        if self.ledger.phase == Phase::Bootstrap {
            // A resumed bootstrap gets its attempts again.
            self.ledger.bootstrap_attempts = 0;
            self.ledger.bootstrap_tool_failures = 0;
            self.ledger.bootstrap_uncounted = 0;
        }
        self.save()?;
        Ok(())
    }

    /// Logs where a run that does not go on stopped, and what would
    /// continue it.
    fn log_stopped(&self) {
        let reason = self
            .ledger
            .blocked_reason
            .clone()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        self.log(&format!("Run is {}{reason}", self.ledger.phase));
        let next = match self.ledger.phase {
            Phase::Blocked => Some(RESUME_ADVICE.to_owned()),
            phase => reopen::hint(phase, &self.project.load_backlog().backlog),
        };
        if let Some(next) = next {
            self.log(&next);
        }
    }

    /// Takes the run lock. `open` read run.json before it was held, so
    /// another tenaz run may have moved a role in between (ADR 0057): a
    /// run.json that changed stops this run rather than be saved over.
    fn lock_run(&mut self) -> Result<(), RunError> {
        self.lock = Some(take_run_lock(&self.project)?);
        if self.project.load_ledger()? != self.ledger {
            return Err(RunError::Precondition(
                "run.json changed while this tenaz run started; run it again".to_owned(),
            ));
        }
        Ok(())
    }

    /// The whole run: preconditions, preflight, then the phases until the run
    /// ends, blocks or pauses.
    pub async fn run(&mut self, options: RunOptions) -> Result<(), RunError> {
        let project = self.project.clone();
        project.create_layout()?;
        self.lock_run()?;
        self.check_pins()?;
        let info = self.deps.harness.info();
        if info.version != self.ledger.config.harness_version {
            return Err(RunError::Precondition(format!(
                "Pinned harness version changed ({} -> {})",
                self.ledger.config.harness_version, info.version
            )));
        }
        match options.restart {
            Restart::Reopen(granted) => self.reopen(granted)?,
            Restart::Resume if self.ledger.phase == Phase::Blocked => self.unblock()?,
            Restart::Resume | Restart::No => {}
        }
        self.refresh_templates(options.refresh_templates.as_ref())?;
        if options.runner_version != self.ledger.runner_version {
            self.journal(JournalRecord::RunnerChanged {
                from: Some(self.ledger.runner_version.clone()),
                to: options.runner_version.clone(),
            });
            self.ledger
                .runner_version
                .clone_from(&options.runner_version);
            self.save()?;
        }
        if !self.ledger.phase.is_running() {
            self.log_stopped();
            return Ok(());
        }
        self.servers_ready().await?;
        if !self.ensure_preflight(options.allow_weak_engine).await? {
            return Ok(());
        }
        if let Some(inflight) = self.ledger.inflight.take() {
            self.journal(JournalRecord::Interrupted {
                label: inflight.label.clone(),
                role: inflight.role,
                task: inflight.task.clone(),
                started_at: inflight.started_at.clone(),
            });
            self.log(&format!(
                "Previous session {} was interrupted; continuing",
                inflight.label
            ));
            self.save()?;
        }
        if let Some(paused_at) = self.ledger.paused_at.take() {
            self.journal(JournalRecord::Resumed {
                paused_at: paused_at.clone(),
            });
            self.log(&format!("Resuming after a pause since {paused_at}"));
            self.save()?;
        }
        if let (Some(probe), true) = (&self.deps.memory, self.params.memory_sample_sec > 0) {
            let sampler = Sampler::new(
                probe.clone(),
                self.deps.clock.clone(),
                self.project.clone(),
                std::time::Duration::from_secs(self.params.memory_sample_sec),
            );
            sampler.start();
            self.sampler = Some(sampler);
        }
        self.notify(&format!(
            "Started ({}). It holds the engine and most memory until it ends.",
            self.ledger.phase
        ));
        let outcome = self.phases().await;
        if let Some(sampler) = self.sampler.take() {
            sampler.stop();
        }
        self.settle(outcome)
    }

    /// Pauses, blocks or stops the run as the phases' `outcome` says.
    fn settle(&mut self, outcome: Result<(), RunError>) -> Result<(), RunError> {
        match outcome {
            Ok(()) => {
                if self.stopping() && self.ledger.phase.is_running() {
                    self.ledger.paused_at = Some(self.now());
                    self.save()?;
                    self.journal(JournalRecord::Paused {
                        label: None,
                        role: None,
                        task: None,
                        attempt: None,
                    });
                    self.log(
                        "PAUSED between sessions. Run again (no --resume needed) to continue.",
                    );
                }
                Ok(())
            }
            Err(RunError::Paused(label)) => {
                self.log(&format!("PAUSED during {label}; its changes are kept. Run again (no --resume needed) to continue."));
                self.notify("Paused. The engine is free; run again to continue.");
                Ok(())
            }
            Err(RunError::EngineUnavailable(reason)) => self.block(&format!(
                "engine unavailable: {reason}. Fix the engine, then run with --resume"
            )),
            Err(RunError::EndpointUnavailable(reason)) => self.block(&format!(
                "endpoint unavailable: {reason}. Check the endpoint and its key, then run with --resume"
            )),
            Err(RunError::HarnessFailed(reason)) => self.block(&format!(
                "harness failed: {reason}. Fix the harness, then run with --resume"
            )),
            Err(RunError::QuotaExhausted(reason)) => self.block(&format!(
                "quota exhausted: {reason}. Once the agent's usage limit resets, run with --resume"
            )),
            Err(error @ RunError::PromptTooLarge(_)) => self.block(&error.to_string()),
            // The ledger is the other run's now: say why, but do not save.
            Err(error @ RunError::LockLost(_)) => {
                self.notify(&format!("Stopped: {error}"));
                Err(error)
            }
            Err(error) => {
                self.ledger.last_error = Some(error.to_string());
                self.ledger.inflight = None;
                let _ = self.save();
                self.notify(&format!("Stopped with an error: {error}"));
                Err(error)
            }
        }
    }

    async fn phases(&mut self) -> Result<(), RunError> {
        while !self.stopping() && self.ledger.phase.is_running() {
            match self.ledger.phase {
                Phase::Bootstrap => self.bootstrap_phase().await?,
                Phase::Loop => self.loop_phase().await?,
                _ => self.final_phase().await?,
            }
        }
        Ok(())
    }
}

/// The project's run lock, in its private folder, made when missing; or
/// the error that names the run holding it.
pub fn take_run_lock(project: &Project) -> Result<RunLock, RunError> {
    project.create_private()?;
    project.lock_run()?.ok_or_else(|| {
        let pid = project
            .active_run()
            .filter(|p| *p > 0)
            .map(|p| format!(" (pid {p})"))
            .unwrap_or_default();
        RunError::Precondition(format!(
            "Another tenaz run is working on this project{pid}; stop it with Ctrl-C or wait for it to end"
        ))
    })
}

/// Whether `error` says the engine did not answer.
fn unreachable(error: &LeaseError) -> bool {
    matches!(error, LeaseError::Engine(EngineError::Unreachable(_)))
}

/// `Model A is` or `Models A, B are`.
fn models_are(ids: &[String]) -> String {
    match ids {
        [one] => format!("Model {one} is"),
        _ => format!("Models {} are", ids.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::models_are;

    #[test]
    fn missing_models_are_named_in_one_sentence() {
        assert_eq!(models_are(&["a".into()]), "Model a is");
        assert_eq!(models_are(&["a".into(), "b".into()]), "Models a, b are");
    }
}
