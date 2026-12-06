//! Runs where a role is served by an endpoint other than the run's
//! engine: the dial names it while that role's harness runs, and names
//! none before any harness closes (ADR 0049).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{deps, fake_project, try_run};
use crate::endpoints::{EndpointDial, Endpoints};
use crate::ledger::JournalRecord;
use crate::metrics::EngineCounters;
use crate::metrics::RequestRecord;
use crate::orchestrator::{Deps, RunError, RunOptions};
use crate::ports::{
    EngineMetricsSource, Harness, HarnessError, HarnessInfo, PermissionDecision, Session,
    SessionExit, SessionSpec,
};
use crate::role::Role;
use crate::session::SessionEvent;
use crate::testing::{ScriptedHarness, SnapshotVcs, VirtualClock};

/// What the dial named, by session label.
type Readings = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// How the reviewer's sessions go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reviewer {
    Works,
    /// Its agent does not start.
    FailsToOpen,
    /// Its agent starts, then refuses the first prompt.
    FailsOnceOpen,
}

/// The scripted harness, keeping what the dial named as each session
/// opened, as it was prompted (when it sends its requests) and as it
/// closed.
struct Recording {
    scripted: ScriptedHarness,
    reviewer: Reviewer,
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
        let reviewer = label.contains("reviewer");
        if reviewer && self.reviewer == Reviewer::FailsToOpen {
            return Err(HarnessError::Spawn(
                "the reviewer's agent did not start".into(),
            ));
        }
        let inner = self.scripted.open(spec).await?;
        Ok(Box::new(Closing {
            inner,
            label,
            fails: reviewer && self.reviewer == Reviewer::FailsOnceOpen,
            dial: self.dial.clone(),
            prompted: self.prompted.clone(),
            closed: self.closed.clone(),
        }))
    }
}

/// A scripted session that notes what the dial named when it was
/// prompted and when it was closed, and refuses its first prompt when it
/// `fails`.
struct Closing {
    inner: Box<dyn Session>,
    label: String,
    fails: bool,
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
        self.inner.prompt(text).await
    }

    async fn next_event(&mut self) -> Option<SessionEvent> {
        self.inner.next_event().await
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

/// A run with the reviewer on the endpoint `cloud`, played to its end
/// over `harness`, with the dial on its deps and the engine's counters
/// readable; whether it ended well.
async fn played(
    project: &crate::project::Project,
    vcs: Arc<SnapshotVcs>,
    harness: Arc<Recording>,
) -> Result<(), RunError> {
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.endpoints = Endpoints::one(
        "cloud",
        "https://api.example.com/v1",
        "CLOUD_KEY",
        &[Role::Reviewer],
    );
    project.save_ledger(&ledger).unwrap();
    let deps = Deps {
        endpoint: Some(harness.dial.clone()),
        engine_metrics: Some(Arc::new(Counters)),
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

fn recording(reviewer: Reviewer) -> Arc<Recording> {
    Arc::new(Recording {
        scripted: ScriptedHarness::default(),
        reviewer,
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
    let harness = recording(Reviewer::Works);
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
    played(&project, vcs, recording(Reviewer::Works))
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
    let harness = recording(Reviewer::FailsToOpen);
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
    let harness = recording(Reviewer::FailsOnceOpen);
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
