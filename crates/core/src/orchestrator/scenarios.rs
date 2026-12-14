//! Whole runs against the scripted harness and the in-memory fakes: no
//! git, no shell (ADR 0005).

mod card_scope;
mod conflict;
mod endpoints;
mod external_bootstrap;
mod failed_session;
mod harness_exit;
mod harness_start;
mod job;
mod later_review;
mod lowered_output_limit;
mod output_limit;
mod paused_continuation;
mod preflight;
mod private_removed;
mod prompt_fit;
mod quota;
mod reopen;
mod review_retry;
mod role_harnesses;
mod role_models;
mod scripted_run;
mod sign_in;
mod stop_grace;
mod swap;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{Deps, InitOptions, RunOptions, Runner, init};
use crate::ledger::{HarnessKind, JournalRecord, Launch, ModelConfig, Phase, SessionRecord};
use crate::params::RunParams;
use crate::ports::{Clock, Harness};
use crate::project::{PROTOCOL, Project};
use crate::role::Role;
use crate::testing::{
    ScriptedHarness, ScriptedJobs, ScriptedVerify, SilentNotifier, SnapshotVcs, VirtualClock,
    shipped_templates,
};
use crate::write_scope::WriteScope;

/// A project set up with `overrides`, and the repository it was set up in:
/// the snapshots live in memory, so the run must use the same one.
fn fake_project(work: &Path, overrides: &[&str]) -> (Project, Arc<SnapshotVcs>) {
    try_fake_project(work, overrides).unwrap()
}

/// [`fake_project`], or why `init` refused it.
fn try_fake_project(
    work: &Path,
    overrides: &[&str],
) -> Result<(Project, Arc<SnapshotVcs>), super::RunError> {
    let brief = work.join("brief.md");
    std::fs::write(&brief, "# Fake brief\n\nBuild four trivial files.\n").unwrap();
    // The private folder is out of the project, as a run keeps it in the
    // git directory (ADR 0040).
    let project = Project::new(work.join("project")).with_private_dir(work.join("git/tenaz"));
    let mut params = RunParams::default();
    for pair in ["notify=false", "engineRetryBaseSec=0"]
        .iter()
        .chain(overrides)
    {
        params.apply_override(pair).unwrap();
    }
    let config = ModelConfig {
        harness: HarnessKind::Fake,
        harness_version: "fake-pi 0.0.1".into(),
        model: "fake/fake".into(),
        provider: Some("fake".into()),
        id: "fake".into(),
        base_url: None,
        context_window: 131_072,
        input: vec!["text".into()],
        thinking: Some("medium".into()),
        role_models: BTreeMap::new(),
        role_thinking: BTreeMap::new(),
        endpoints: crate::endpoints::Endpoints::default(),
        role_harnesses: std::collections::BTreeMap::new(),
    };
    let templates = shipped_templates();
    let options = InitOptions {
        launch: Launch::default(),
        brief: Some(brief),
        config,
        params,
        skills: vec![],
        runner_version: "test".into(),
    };
    let vcs = Arc::new(SnapshotVcs::new(project.root()));
    init(&project, &*vcs, &VirtualClock::new(), &templates, options)?;
    Ok((project, vcs))
}

/// The fakes for a run of `project`, with `harness` and `clock`.
fn deps(
    project: &Project,
    vcs: Arc<SnapshotVcs>,
    harness: Arc<dyn Harness>,
    clock: Arc<dyn Clock>,
) -> Deps {
    Deps {
        harness,
        vcs,
        verify: Arc::new(ScriptedVerify::new(project.root())),
        jobs: Arc::new(ScriptedJobs::default()),
        clock,
        notifier: Arc::new(SilentNotifier),
        engine: None,
        lease: None,
        engine_metrics: None,
        memory: None,
        effort: None,
        cache_report: None,
        endpoint: None,
        endpoint_check: None,
        sign_in: None,
        write_scope: Some(WriteScope::new(project.root(), None, Vec::new())),
    }
}

/// Runs the fake goal to the end with `harness`, and checks that it
/// completed; the project.
async fn play_to_completion(harness: ScriptedHarness) -> (tempfile::TempDir, Project) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let deps = deps(
        &project,
        vcs,
        Arc::new(harness),
        Arc::new(VirtualClock::new()),
    );
    run(&project, deps, CancellationToken::new()).await;
    let log = project.read_private("orchestrator.log").unwrap();
    assert_eq!(
        project.load_ledger().unwrap().phase,
        Phase::Complete,
        "{log}"
    );
    (work, project)
}

/// The briefings of `task`'s reviewers, in order.
fn review_prompts(project: &Project, task: &str) -> Vec<String> {
    prompts(project, &format!("-reviewer-{task}"))
}

/// The briefings of the sessions whose label ends in `suffix`, in order.
fn prompts(project: &Project, suffix: &str) -> Vec<String> {
    project
        .journal()
        .iter()
        .filter_map(|e| match &e.record {
            JournalRecord::Session(s) if s.label.ends_with(suffix) => Some(
                project
                    .read_private(&format!("{}.prompt.md", s.label))
                    .unwrap(),
            ),
            _ => None,
        })
        .collect()
}

/// No session of the run of `project` was journaled.
fn no_session(project: &Project) -> bool {
    project
        .journal()
        .iter()
        .all(|e| !matches!(e.record, JournalRecord::Session(_)))
}

/// Opens the run of `project` and runs it until it ends or pauses.
async fn run(project: &Project, deps: Deps, stop: CancellationToken) {
    run_with(project, deps, stop, super::Restart::No).await;
}

/// [`run`] with `--resume`, for a run that blocked.
async fn resume(project: &Project, deps: Deps) {
    run_with(
        project,
        deps,
        CancellationToken::new(),
        super::Restart::Resume,
    )
    .await;
}

/// Opens the run of `project` and runs it, restarted as `restart` says.
async fn run_with(project: &Project, deps: Deps, stop: CancellationToken, restart: super::Restart) {
    let options = RunOptions {
        restart,
        ..RunOptions::default()
    };
    try_run(project, deps, stop, options).await.unwrap();
}

/// Opens the run of `project` and runs it with `options`, giving what the
/// run ended with.
async fn try_run(
    project: &Project,
    deps: Deps,
    stop: CancellationToken,
    options: RunOptions,
) -> Result<(), super::RunError> {
    let mut runner = Runner::open(project.clone(), deps, stop).unwrap();
    // Boxed, so that a scenario's own future stays small.
    Box::pin(runner.run(RunOptions {
        runner_version: "test".into(),
        ..options
    }))
    .await
}

/// The virtual clock, except that a wait as long as [`ENGINE_WAIT`] stops
/// the run, as a person stopping it during the first wait for the engine.
/// The scenarios that use it wait that long for nothing else: their engine
/// backoff is 0 (`engineRetryBaseSec`).
struct StopOnEngineWait {
    clock: VirtualClock,
    stop: CancellationToken,
}

#[async_trait]
impl Clock for StopOnEngineWait {
    fn now(&self) -> time::OffsetDateTime {
        self.clock.now()
    }

    fn monotonic_ms(&self) -> u64 {
        self.clock.monotonic_ms()
    }

    async fn sleep(&self, duration: Duration) {
        if duration == super::ENGINE_WAIT {
            self.stop.cancel();
        }
        self.clock.sleep(duration).await;
    }
}

/// The journaled sessions of `role` for T001.
fn sessions(project: &Project, role: Role) -> impl Iterator<Item = SessionRecord> {
    project
        .journal()
        .into_iter()
        .filter_map(move |e| match e.record {
            JournalRecord::Session(s)
                if s.role == role && s.task.as_ref().is_some_and(|t| t.as_str() == "T001") =>
            {
                Some(s)
            }
            _ => None,
        })
}

/// A blocked run: the project, its log and why.
struct Blocked {
    _work: tempfile::TempDir,
    project: Project,
    log: String,
    reason: String,
}

impl Blocked {
    /// The run of `project`, which must have blocked.
    fn read(work: tempfile::TempDir, project: Project) -> Self {
        let log = project.read_private("orchestrator.log").unwrap();
        let ledger = project.load_ledger().unwrap();
        assert_eq!(ledger.phase, Phase::Blocked, "{log}");
        let reason = ledger.blocked_reason.unwrap_or_default();
        Self {
            _work: work,
            project,
            log,
            reason,
        }
    }

    /// How many sessions of `role` T001 had.
    fn sessions(&self, role: Role) -> usize {
        sessions(&self.project, role).count()
    }

    fn retried(&self) -> bool {
        self.project
            .journal()
            .iter()
            .any(|e| matches!(e.record, JournalRecord::EngineRetry { .. }))
    }

    fn assert_reason_has(&self, parts: &[&str]) {
        for part in parts {
            assert!(
                self.reason.contains(part),
                "{part:?} not in {}",
                self.reason
            );
        }
    }
}

/// The capacity wait the run is given; no other wait of the run is as long.
const WAIT: Duration = Duration::from_secs(4321);

/// The virtual clock, except that being asked to wait [`WAIT`] stops the run.
struct StopOnWait {
    clock: VirtualClock,
    stop: CancellationToken,
}

#[async_trait]
impl Clock for StopOnWait {
    fn now(&self) -> time::OffsetDateTime {
        self.clock.now()
    }

    fn monotonic_ms(&self) -> u64 {
        self.clock.monotonic_ms()
    }

    async fn sleep(&self, duration: Duration) {
        if duration == WAIT {
            self.stop.cancel();
        }
        self.clock.sleep(duration).await;
    }
}

/// The pause before a session is rerun at a lowered context budget lasts
/// `capacityRetryWaitSec`, and a stop during it pauses the run before
/// another session starts. The scripted bootstrap's second session
/// overflows the engine.
#[tokio::test(start_paused = true)]
async fn a_stop_during_the_capacity_wait_pauses_before_the_rerun() {
    let work = tempfile::tempdir().unwrap();
    let wait = format!("capacityRetryWaitSec={}", WAIT.as_secs());
    let (project, vcs) = fake_project(work.path(), &[&wait]);
    let stop = CancellationToken::new();
    let clock = Arc::new(StopOnWait {
        clock: VirtualClock::new(),
        stop: stop.clone(),
    });
    let harness = Arc::new(ScriptedHarness {
        engine_failures: true,
        ..Default::default()
    });
    run(&project, deps(&project, vcs, harness, clock), stop).await;

    let journal = project.journal();
    let capped = journal.iter().find_map(|e| match &e.record {
        JournalRecord::ContextCap { label, .. } => Some(label),
        _ => None,
    });
    let paused = journal.iter().find_map(|e| match &e.record {
        JournalRecord::Paused { label, .. } => label.as_ref(),
        _ => None,
    });
    assert!(capped.is_some(), "the engine never ran out of memory");
    assert_eq!(paused, capped, "the run did not pause in the capacity wait");
}

/// `init` and `--refresh-templates` write the protocol with the run's own
/// `verify` time limit; the ledger pins the hash of the shipped templates.
#[tokio::test(start_paused = true)]
async fn the_written_protocol_names_the_run_s_verify_limit() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &["verifyTimeoutSec=240"]);
    let protocol = || project.read(PROTOCOL).unwrap();
    let pinned = || project.load_ledger().unwrap().templates_sha256;
    assert!(
        protocol().contains("finish within 240 seconds"),
        "{}",
        protocol()
    );
    assert_eq!(pinned(), shipped_templates().sha256());
    project.write(PROTOCOL, "stale\n").unwrap();
    let deps = deps(
        &project,
        vcs,
        Arc::new(ScriptedHarness::default()),
        Arc::new(VirtualClock::new()),
    );
    let options = RunOptions {
        refresh_templates: Some(shipped_templates()),
        ..RunOptions::default()
    };
    // The refresh comes before the first session; the run plays out as
    // the fake goal's happy path.
    try_run(&project, deps, CancellationToken::new(), options)
        .await
        .unwrap();
    assert!(
        protocol().contains("finish within 240 seconds"),
        "{}",
        protocol()
    );
    assert_eq!(pinned(), shipped_templates().sha256());
}
