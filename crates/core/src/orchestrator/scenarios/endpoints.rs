//! Runs where a role is served by an endpoint other than the run's
//! engine: the dial names it while that role's harness runs, and names
//! none before any harness closes (ADR 0049).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{deps, fake_project, no_session, try_run};
use crate::endpoints::{EndpointDial, Endpoints};
use crate::ledger::JournalRecord;
use crate::metrics::EngineCounters;
use crate::metrics::RequestRecord;
use crate::orchestrator::{Deps, RunError, RunOptions};
use crate::ports::{
    EndpointCheckError, EngineAdapter, EngineError, EngineMetricsSource, Harness, HarnessError,
    HarnessInfo, ModelState, PermissionDecision, Session, SessionExit, SessionSpec,
};
use crate::role::Role;
use crate::session::{SessionEvent, StopReason, Usage};
use crate::testing::{
    ListedEndpoints, ScriptedHarness, ScriptedUnstartable, SnapshotVcs, VirtualClock,
};

/// What the dial named, by session label.
type Readings = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// How the sessions of the role on the endpoint `cloud` go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cloud {
    Works,
    /// Its agent does not start.
    FailsToOpen,
    /// Its agent starts, then refuses the first prompt.
    FailsOnceOpen,
    /// Every request it sends fails at its endpoint with [`ENDPOINT_ERROR`].
    Errs,
}

/// What the endpoint answers when [`Cloud::Errs`]: a context
/// too long, as an engine out of memory would say it.
const ENDPOINT_ERROR: &str = "503: not enough memory; Maximum context: 60000 tokens";

/// The scripted harness, keeping what the dial named as each session
/// opened, as it was prompted (when it sends its requests) and as it
/// closed.
struct Recording {
    scripted: ScriptedHarness,
    /// The role on the endpoint `cloud`.
    role: Role,
    cloud: Cloud,
    dial: EndpointDial,
    opened: Readings,
    prompted: Readings,
    closed: Readings,
}

#[async_trait]
impl Harness for Recording {
    fn info(&self) -> HarnessInfo {
        self.scripted.info()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        let label = spec.label.clone();
        self.opened
            .lock()
            .unwrap()
            .push((label.clone(), self.dial.current()));
        let on_cloud = label.contains(&format!("-{}", self.role.as_str()));
        if on_cloud && self.cloud == Cloud::FailsToOpen {
            return Err(HarnessError::Spawn(
                "the reviewer's agent did not start".into(),
            ));
        }
        let inner = self.scripted.open(spec).await?;
        Ok(Box::new(Closing {
            inner,
            label,
            fails: on_cloud && self.cloud == Cloud::FailsOnceOpen,
            errs: on_cloud && self.cloud == Cloud::Errs,
            events: VecDeque::new(),
            dial: self.dial.clone(),
            prompted: self.prompted.clone(),
            closed: self.closed.clone(),
        }))
    }
}

/// A scripted session that notes what the dial named when it was
/// prompted and when it was closed, refuses its first prompt when it
/// `fails`, and answers each with its endpoint's error when it `errs`.
struct Closing {
    inner: Box<dyn Session>,
    label: String,
    fails: bool,
    errs: bool,
    /// The events of an error, played before the inner session's.
    events: VecDeque<SessionEvent>,
    dial: EndpointDial,
    prompted: Readings,
    closed: Readings,
}

#[async_trait]
impl Session for Closing {
    async fn prompt(&mut self, text: &str) -> Result<(), HarnessError> {
        self.prompted
            .lock()
            .unwrap()
            .push((self.label.clone(), self.dial.current()));
        if self.fails {
            return Err(HarnessError::Protocol("the agent went away".into()));
        }
        if self.errs {
            self.events.extend([
                SessionEvent::TurnStart,
                SessionEvent::MessageEnd {
                    usage: Usage::default(),
                    stop_reason: StopReason::Error,
                    error_message: Some(ENDPOINT_ERROR.to_owned()),
                    thinking_chars: 0,
                    text: String::new(),
                    server: None,
                    sent: None,
                },
                SessionEvent::TurnEnd,
                SessionEvent::Settled { aborted: false },
            ]);
            return Ok(());
        }
        self.inner.prompt(text).await
    }

    async fn next_event(&mut self) -> Option<SessionEvent> {
        match self.events.pop_front() {
            Some(event) => Some(event),
            None => self.inner.next_event().await,
        }
    }

    async fn steer(&mut self, text: &str) -> Result<(), HarnessError> {
        self.inner.steer(text).await
    }

    async fn abort(&mut self) -> Result<(), HarnessError> {
        self.inner.abort().await
    }

    async fn answer_permission(
        &mut self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<(), HarnessError> {
        self.inner.answer_permission(request_id, decision).await
    }

    async fn close(&mut self, grace: Duration) -> SessionExit {
        self.closed
            .lock()
            .unwrap()
            .push((self.label.clone(), self.dial.current()));
        self.inner.close(grace).await
    }
}

/// An engine whose counters can always be read.
struct Counters;

#[async_trait]
impl EngineMetricsSource for Counters {
    async fn counters(&self) -> Option<EngineCounters> {
        Some(EngineCounters::from([("requests".to_owned(), 0.0)]))
    }
}

/// An engine that serves the run's model and counts how often it was
/// asked to list its models: the engine check.
#[derive(Default)]
struct Probed {
    checks: AtomicU32,
}

#[async_trait]
impl EngineAdapter for Probed {
    fn name(&self) -> &str {
        "probed"
    }

    async fn models(&self) -> Result<Vec<ModelState>, EngineError> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        Ok(vec![ModelState {
            id: "fake".into(),
            loaded: true,
            ready: true,
            context_length: None,
        }])
    }

    async fn load(&self, _model: &str) -> Result<(), EngineError> {
        Ok(())
    }

    async fn unload(&self, _model: &str) -> Result<(), EngineError> {
        Ok(())
    }
}

/// A run with the harness's role on the endpoint `cloud`, played to its end
/// over `harness`, with the dial on its deps and the engine's counters
/// readable; whether it ended well.
async fn played(
    project: &crate::project::Project,
    vcs: Arc<SnapshotVcs>,
    harness: Arc<Recording>,
) -> Result<(), RunError> {
    played_on(project, vcs, harness, Fakes::default()).await
}

/// What a run of these scenarios asks besides its harness.
#[derive(Default)]
struct Fakes {
    /// Asked whether it serves the run's models.
    engine: Option<Arc<dyn EngineAdapter>>,
    /// Asked for the models of the endpoint `cloud`.
    check: Option<Arc<ListedEndpoints>>,
}

/// [`played`], with the engine and the endpoint check of `fakes`.
async fn played_on(
    project: &crate::project::Project,
    vcs: Arc<SnapshotVcs>,
    harness: Arc<Recording>,
    fakes: Fakes,
) -> Result<(), RunError> {
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.endpoints = Endpoints::one(
        "cloud",
        "https://api.example.com/v1",
        "CLOUD_KEY",
        &[harness.role],
    );
    project.save_ledger(&ledger).unwrap();
    let deps = Deps {
        endpoint: Some(harness.dial.clone()),
        engine_metrics: Some(Arc::new(Counters)),
        engine: fakes.engine,
        endpoint_check: fakes
            .check
            .map(|c| c as Arc<dyn crate::ports::EndpointCheck>),
        ..deps(project, vcs, harness.clone(), Arc::new(VirtualClock::new()))
    };
    try_run(
        project,
        deps,
        CancellationToken::new(),
        RunOptions::default(),
    )
    .await
}

/// The scripted harness, with the reviewer on `cloud`.
fn recording(cloud: Cloud) -> Arc<Recording> {
    recording_for(Role::Reviewer, cloud)
}

/// The scripted harness, with `role` on `cloud`.
fn recording_for(role: Role, cloud: Cloud) -> Arc<Recording> {
    recording_over(ScriptedHarness::default(), role, cloud)
}

/// `scripted`, with `role` on `cloud`.
fn recording_over(scripted: ScriptedHarness, role: Role, cloud: Cloud) -> Arc<Recording> {
    Arc::new(Recording {
        scripted,
        role,
        cloud,
        dial: EndpointDial::new(),
        opened: Readings::default(),
        prompted: Readings::default(),
        closed: Readings::default(),
    })
}

/// The reviewer's sessions are opened and prompted while the dial names
/// its endpoint, and journaled with it; every other session, the
/// preflight's included, while it names none. Every session closes while
/// it names none.
#[tokio::test(start_paused = true)]
async fn the_reviewer_s_harness_runs_while_the_dial_names_its_endpoint() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let harness = recording(Cloud::Works);
    played(&project, vcs, harness.clone()).await.unwrap();

    let opened = harness.opened.lock().unwrap().clone();
    assert_eq!(opened[0], ("preflight".to_owned(), None));
    let prompted = harness.prompted.lock().unwrap().clone();
    let sessions: Vec<_> = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Session(s) => Some(s),
            _ => None,
        })
        .collect();
    assert!(sessions.iter().any(|s| s.role == Role::Reviewer));
    assert!(sessions.iter().any(|s| s.role == Role::Builder));
    for session in &sessions {
        let expected = (session.role == Role::Reviewer).then(|| "cloud".to_owned());
        let label = &session.label;
        assert_eq!(session.endpoint, expected, "{label}");
        let at_open = opened.iter().find(|(l, _)| l == label).unwrap();
        assert_eq!(at_open.1, expected, "{label}");
        let at_prompts: Vec<_> = prompted.iter().filter(|(l, _)| l == label).collect();
        assert!(!at_prompts.is_empty(), "{label}");
        for (_, named) in at_prompts {
            assert_eq!(*named, expected, "{label}");
        }
    }
    let closed = harness.closed.lock().unwrap().clone();
    assert_eq!(closed.len(), opened.len());
    assert!(
        closed.iter().all(|(_, named)| named.is_none()),
        "{closed:?}"
    );
    assert_eq!(harness.dial.current(), None);
}

/// The reviewer's requests are recorded with its endpoint and no engine
/// counters, which say nothing of a request the engine never saw; every
/// other session's, with the engine's.
#[tokio::test(start_paused = true)]
async fn the_reviewer_s_requests_are_recorded_with_its_endpoint_and_no_engine_counters() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    played(&project, vcs, recording(Cloud::Works))
        .await
        .unwrap();

    let roles: Vec<(String, Role)> = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Session(s) => Some((s.label, s.role)),
            _ => None,
        })
        .collect();
    let lines = project.read_private("requests.jsonl").unwrap();
    let records: Vec<RequestRecord> = lines
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // A session on the engine writes no `endpoint` at all.
    for (line, record) in lines.lines().zip(&records) {
        if record.endpoint.is_none() {
            assert!(!line.contains("\"endpoint\""), "{line}");
        }
    }
    let role = |r: &RequestRecord| {
        roles.iter().find(|(l, _)| *l == r.session).map_or_else(
            || panic!("no session {} in the journal", r.session),
            |(_, role)| *role,
        )
    };
    let (reviewer, other): (Vec<_>, Vec<_>) =
        records.iter().partition(|r| role(r) == Role::Reviewer);
    assert!(!reviewer.is_empty() && !other.is_empty(), "{lines}");
    for record in reviewer {
        assert_eq!(record.endpoint.as_deref(), Some("cloud"), "{record:?}");
        assert_eq!(record.engine, None, "{record:?}");
    }
    for record in other {
        assert_eq!(record.endpoint, None, "{record:?}");
        assert!(record.engine.is_some(), "{record:?}");
    }
}

/// A reviewer's agent that fails to start leaves the dial naming no
/// endpoint: what is sent next goes to the engine, without the key. No
/// session opens after it to name another.
#[tokio::test(start_paused = true)]
async fn an_agent_that_fails_to_start_leaves_no_endpoint_named() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let harness = recording(Cloud::FailsToOpen);
    let ended = played(&project, vcs, harness.clone()).await;
    assert!(
        matches!(ended, Err(RunError::Harness(HarnessError::Spawn(_)))),
        "{ended:?}"
    );

    let opened = harness.opened.lock().unwrap().clone();
    let last = opened.last().unwrap();
    assert!(last.0.contains("reviewer"), "{opened:?}");
    assert_eq!(last.1.as_deref(), Some("cloud"));
    assert_eq!(harness.dial.current(), None);
}

/// A reviewer's session that fails once its agent started is closed
/// while the dial names no endpoint: what the agent sends as it stops
/// goes to the engine, without the key.
#[tokio::test(start_paused = true)]
async fn a_session_that_fails_closes_with_no_endpoint_named() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let harness = recording(Cloud::FailsOnceOpen);
    let ended = played(&project, vcs, harness.clone()).await;
    assert!(
        matches!(ended, Err(RunError::Harness(HarnessError::Protocol(_)))),
        "{ended:?}"
    );

    let closed = harness.closed.lock().unwrap().clone();
    let reviewers: Vec<_> = closed
        .iter()
        .filter(|(label, _)| label.contains("reviewer"))
        .collect();
    assert!(!reviewers.is_empty(), "{closed:?}");
    assert!(
        reviewers.iter().all(|(_, named)| named.is_none()),
        "{closed:?}"
    );
}

/// A reviewer whose endpoint keeps failing, with an error that would read
/// as the engine out of memory and holding 60000 tokens, is rerun as the
/// endpoint's: the run's cap stays, the engine is not checked between the
/// reruns, and the run blocks naming the endpoint (ADR 0049).
#[tokio::test(start_paused = true)]
async fn an_endpoint_s_errors_are_its_own_not_the_engine_s() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let engine = Arc::new(Probed::default());
    let harness = recording(Cloud::Errs);
    let fakes = Fakes {
        engine: Some(engine.clone()),
        ..Fakes::default()
    };
    let ended = played_on(&project, vcs, harness, fakes).await;
    assert!(ended.is_ok(), "{ended:?}");

    let journal: Vec<JournalRecord> = project.journal().into_iter().map(|e| e.record).collect();
    let retries: Vec<(&str, Option<&str>)> = journal
        .iter()
        .filter_map(|r| match r {
            JournalRecord::EngineRetry { label, cause, .. } => {
                Some((label.as_str(), cause.as_deref()))
            }
            _ => None,
        })
        .collect();
    let ledger = project.load_ledger().unwrap();
    let allowed = ledger.params.engine_retries;
    assert_eq!(retries.len(), allowed as usize, "{retries:?}");
    for (label, cause) in &retries {
        assert!(label.contains("-reviewer-"), "{label}");
        assert_eq!(*cause, Some("endpoint"), "{label}");
    }
    let caps: Vec<_> = journal
        .iter()
        .filter(|r| matches!(r, JournalRecord::ContextCap { .. }))
        .collect();
    assert!(caps.is_empty(), "{caps:#?}");
    assert_eq!(ledger.context_cap, None);
    let reason = ledger.blocked_reason.clone().unwrap_or_default();
    let gave_up = format!(
        "endpoint unavailable: cloud: {} sessions in a row on their endpoint failed",
        allowed + 1
    );
    assert!(reason.starts_with(&gave_up), "{reason}");
    assert!(
        reason.ends_with("Check the endpoint and its key, then run with --resume"),
        "{reason}"
    );
    // The engine check before the first session is the only time the run
    // asks the engine: no rerun waits for it.
    assert_eq!(engine.checks.load(Ordering::SeqCst), 1);
    // The log names the endpoint, not the engine, for each failed session
    // and each rerun.
    let log = project.read_private("orchestrator.log").unwrap();
    let reruns = log
        .matches("error from the endpoint cloud; retrying")
        .count();
    assert_eq!(reruns, allowed as usize, "{log}");
    assert!(
        log.contains("failed (endpoint cloud out of memory)"),
        "{log}"
    );
    assert!(!log.contains("engine out of memory"), "{log}");
}

/// A builder whose endpoint keeps failing blocks the run as that
/// endpoint's, and keeps its attempt: the task did not fail, its server
/// did.
#[tokio::test(start_paused = true)]
async fn a_builder_whose_endpoint_fails_keeps_its_attempt() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let harness = recording_for(Role::Builder, Cloud::Errs);
    let ended = played(&project, vcs, harness).await;
    assert!(ended.is_ok(), "{ended:?}");

    let builder_reruns = project
        .journal()
        .into_iter()
        .filter(|e| match &e.record {
            JournalRecord::EngineRetry { label, cause, .. } => {
                label.contains("-builder-") && cause.as_deref() == Some("endpoint")
            }
            _ => false,
        })
        .count();
    assert!(builder_reruns > 0, "no builder session was rerun");
    let ledger = project.load_ledger().unwrap();
    let reason = ledger.blocked_reason.unwrap_or_default();
    assert!(
        reason.starts_with("endpoint unavailable: cloud: "),
        "{reason}"
    );
    let backlog = project.load_backlog().backlog;
    let attempts: Vec<u32> = backlog.cards().map(|c| c.attempts).collect();
    assert!(
        !attempts.is_empty() && attempts.iter().all(|a| *a == 0),
        "{attempts:?}"
    );
}

/// Before the first session the run asks each endpoint for its models,
/// with its key, once; one that lists the model of its role lets the run
/// go on.
#[tokio::test(start_paused = true)]
async fn an_endpoint_that_serves_is_asked_once_before_the_first_session() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let check = Arc::new(ListedEndpoints::default().listing("cloud", &["fake"]));
    let fakes = Fakes {
        check: Some(check.clone()),
        ..Fakes::default()
    };
    let ended = played_on(&project, vcs, recording(Cloud::Works), fakes).await;
    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(check.asked(), ["cloud"]);
}

/// An endpoint that refuses its key stops the run before any session,
/// naming the endpoint and the key's variable.
#[tokio::test(start_paused = true)]
async fn an_endpoint_that_refuses_its_key_stops_the_run_before_any_session() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let refused = EndpointCheckError::KeyRefused(401);
    let check = ListedEndpoints::default().failing("cloud", refused);
    let fakes = Fakes {
        check: Some(Arc::new(check)),
        ..Fakes::default()
    };
    let ended = played_on(&project, vcs, recording(Cloud::Works), fakes).await;
    let Err(RunError::Precondition(why)) = ended else {
        panic!("not refused: {ended:?}");
    };
    assert_eq!(
        why,
        "the endpoint cloud refused its key (401). Check its URL and the key in CLOUD_KEY, then run again"
    );
    assert!(no_session(&project));
}

/// A builder on an endpoint whose harness keeps ending before it sends a
/// request is blamed once its endpoint still serves: the run asks the
/// endpoint, not the engine (ADR 0037, ADR 0049).
#[tokio::test(start_paused = true)]
async fn a_harness_that_never_reaches_its_endpoint_is_blamed_while_it_serves() {
    let check = Arc::new(ListedEndpoints::default().listing("cloud", &["fake"]));
    let engine = Arc::new(Probed::default());
    let reason = unstartable_builder_on_cloud(&check, &engine).await;
    assert!(reason.starts_with("harness failed: "), "{reason}");
    assert!(
        reason.contains(
            "before the harness sent the endpoint cloud a request, while that endpoint serves"
        ),
        "{reason}"
    );
    // Once before the first session, once to decide to blame the harness.
    assert_eq!(check.asked(), ["cloud", "cloud"]);
    assert_eq!(engine.checks.load(Ordering::SeqCst), 1);
}

/// The harness is not blamed while its endpoint fails: the endpoint is.
#[tokio::test(start_paused = true)]
async fn a_harness_is_not_blamed_while_its_endpoint_fails() {
    let down = EndpointCheckError::Unreachable("connection refused".into());
    let check = ListedEndpoints::default()
        .listing("cloud", &["fake"])
        .failing("cloud", down);
    let check = Arc::new(check);
    let engine = Arc::new(Probed::default());
    let reason = unstartable_builder_on_cloud(&check, &engine).await;
    assert!(
        reason.starts_with("endpoint unavailable: cloud: "),
        "{reason}"
    );
    let asked = check.asked();
    assert!(asked.len() >= 2, "{asked:?}");
    // The engine is asked before the first session only, never to blame.
    assert_eq!(engine.checks.load(Ordering::SeqCst), 1);
}

/// The blocked reason of a run whose builder, on `cloud`, never starts on
/// T001, with the endpoint `check` and the `engine`.
async fn unstartable_builder_on_cloud(
    check: &Arc<ListedEndpoints>,
    engine: &Arc<Probed>,
) -> String {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &["maxAttempts=1"]);
    let scripted = ScriptedHarness {
        unstartable: Some(ScriptedUnstartable {
            task: "T001".into(),
            times: u32::MAX,
            engine_down: None,
        }),
        ..Default::default()
    };
    let harness = recording_over(scripted, Role::Builder, Cloud::Works);
    let fakes = Fakes {
        engine: Some(engine.clone()),
        check: Some(check.clone()),
    };
    let ended = played_on(&project, vcs, harness, fakes).await;
    assert!(ended.is_ok(), "{ended:?}");
    project
        .load_ledger()
        .unwrap()
        .blocked_reason
        .unwrap_or_default()
}
