//! Runs where a role runs in a harness of its own (ADR 0054): each
//! session is opened with the role it plays, so the run's harness can
//! open it in that role's; the journal names the harness of a session
//! that ran in another than the run's; and a role's harness that cannot
//! open a session blocks the run rather than ending it.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{Blocked, deps, fake_project, run};
use crate::ledger::{HarnessKind, JournalRecord, Phase};
use crate::ports::{Harness, HarnessError, HarnessInfo, Session, SessionSpec};
use crate::project::Project;
use crate::role::Role;
use crate::role_harnesses::RoleHarness;
use crate::testing::{ScriptedHarness, ScriptedUnstartable, VirtualClock};

/// The scripted harness, noting the role each session was opened with,
/// and failing to open the sessions of `refused`.
struct ByRole {
    scripted: ScriptedHarness,
    refused: Option<Role>,
    opened: Mutex<Vec<Option<Role>>>,
}

#[async_trait]
impl Harness for ByRole {
    fn info(&self) -> HarnessInfo {
        self.scripted.info()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        self.opened.lock().unwrap().push(spec.role);
        if spec.role.is_some() && spec.role == self.refused {
            return Err(HarnessError::Spawn("opencode: not found".into()));
        }
        self.scripted.open(spec).await
    }
}

/// The fake goal with the reviewer in `OpenCode`, run on a harness that
/// refuses `refused`'s sessions; the project, kept with its directory,
/// and the roles the sessions were opened with.
async fn run_with_reviewer_in_opencode(
    refused: Option<Role>,
) -> (tempfile::TempDir, Project, Vec<Option<Role>>) {
    run_with_reviewer_in(refused, HarnessKind::OpenCode).await
}

/// [`run_with_reviewer_in_opencode`], with the reviewer on `kind`.
async fn run_with_reviewer_in(
    refused: Option<Role>,
    kind: HarnessKind,
) -> (tempfile::TempDir, Project, Vec<Option<Role>>) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.role_harnesses.insert(
        Role::Reviewer,
        RoleHarness {
            kind,
            version: "1.2.0".into(),
        },
    );
    project.save_ledger(&ledger).unwrap();
    let harness = Arc::new(ByRole {
        scripted: ScriptedHarness::default(),
        refused,
        opened: Mutex::new(Vec::new()),
    });
    let deps = deps(
        &project,
        vcs,
        harness.clone(),
        Arc::new(VirtualClock::new()),
    );
    run(&project, deps, CancellationToken::new()).await;
    let opened = harness.opened.lock().unwrap().clone();
    (work, project, opened)
}

#[tokio::test(start_paused = true)]
async fn a_role_s_sessions_are_opened_with_its_role_and_journal_its_harness() {
    let (_work, project, opened) = run_with_reviewer_in_opencode(None).await;
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    // The preflight opens first, in the run's harness.
    assert_eq!(opened.first(), Some(&None), "{opened:?}");
    assert!(opened.contains(&Some(Role::Reviewer)), "{opened:?}");
    assert!(opened.contains(&Some(Role::Builder)), "{opened:?}");
    let mut reviews = 0;
    for entry in project.journal() {
        if let JournalRecord::Session(s) = entry.record {
            let expected = (s.role == Role::Reviewer).then_some(HarnessKind::OpenCode);
            assert_eq!(s.harness, expected, "{}", s.label);
            reviews += usize::from(s.role == Role::Reviewer);
        }
    }
    assert!(reviews > 0, "no review was journaled");
}

#[tokio::test(start_paused = true)]
async fn a_role_s_harness_that_cannot_open_a_session_blocks_the_run() {
    let (work, project, _) = run_with_reviewer_in_opencode(Some(Role::Reviewer)).await;
    let blocked = Blocked::read(work, project);
    assert!(
        blocked.reason.contains("opencode could not open ")
            && blocked.reason.contains("-reviewer-"),
        "{}",
        blocked.reason
    );
    assert!(
        blocked
            .reason
            .contains("cannot start the harness: opencode: not found"),
        "{}",
        blocked.reason
    );
}

/// Runs the fake goal with the reviewer on `kind` and checks, as a
/// script reads `journal.jsonl`, that its sessions are `metered` as said,
/// and that the engine recorded its requests only then (ADR 0054); the
/// run's own sessions are metered either way.
async fn assert_reviews_journaled(kind: HarnessKind, metered: bool) {
    let (_work, project, _) = run_with_reviewer_in(None, kind).await;
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    let journal = std::fs::read_to_string(project.root().join(".tenaz/journal.jsonl")).unwrap();
    let sessions: Vec<serde_json::Value> = journal
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|entry: &serde_json::Value| entry["type"] == "session")
        .collect();
    assert!(
        sessions.iter().any(|s| s["role"] == "reviewer"),
        "no review was journaled"
    );
    let expect_unmetered: Vec<bool> = sessions
        .iter()
        .map(|s| s["role"] == "reviewer" && !metered)
        .collect();
    let unmetered: Vec<bool> = sessions
        .iter()
        .map(|s| s.get("metered") == Some(&serde_json::Value::Bool(false)))
        .collect();
    assert_eq!(unmetered, expect_unmetered);
    let requests = project
        .read_private_if(crate::project::REQUESTS)
        .unwrap_or_default();
    assert_eq!(requests.contains("-reviewer-"), metered, "{requests}");
    assert!(requests.contains("-builder-"), "{requests}");
}

/// A subscription agent's sessions are journaled as unmetered, so a
/// script that adds up `usage` leaves them out.
#[tokio::test(start_paused = true)]
async fn a_subscription_agent_s_sessions_are_journaled_as_unmetered() {
    assert_reviews_journaled(HarnessKind::Codex, false).await;
}

/// Another agent's sessions are metered, as the run's are.
#[tokio::test(start_paused = true)]
async fn another_agent_s_sessions_are_journaled_as_metered() {
    assert_reviews_journaled(HarnessKind::OpenCode, true).await;
}

/// A builder on a subscription agent whose sessions keep ending before
/// they start: the agent is what serves the builder, so its exits are
/// its errors, rerun with the cause `agent` until the run gives up on
/// them, and the harness is not blamed for missing the engine (ADR 0054).
#[tokio::test(start_paused = true)]
async fn a_subscription_agent_s_exits_are_its_errors() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &["maxAttempts=1"]);
    let mut ledger = project.load_ledger().unwrap();
    let agent = RoleHarness {
        kind: HarnessKind::Codex,
        version: "1.2.0".into(),
    };
    ledger.config.role_harnesses.insert(Role::Builder, agent);
    project.save_ledger(&ledger).unwrap();
    let scripted = ScriptedHarness {
        unstartable: Some(ScriptedUnstartable {
            task: "T001".into(),
            times: u32::MAX,
            engine_down: None,
        }),
        ..Default::default()
    };
    let clock = Arc::new(VirtualClock::new());
    let deps = deps(&project, vcs, Arc::new(scripted), clock);
    run(&project, deps, CancellationToken::new()).await;
    let causes: Vec<_> = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::EngineRetry { cause, .. } => cause,
            _ => None,
        })
        .collect();
    assert!(!causes.is_empty(), "no session was rerun");
    assert!(causes.iter().all(|c| c == "agent"), "{causes:?}");
    let blocked = Blocked::read(work, project);
    assert!(
        blocked.reason.contains("sessions in a row in codex failed"),
        "{}",
        blocked.reason
    );
}

/// A run whose `run.json` changed after it was opened and before it took
/// the run lock, as when another `tenaz run` moved a role in between,
/// stops rather than run, and later save over, what it read (ADR 0057).
#[tokio::test(start_paused = true)]
async fn a_run_whose_run_json_changed_before_its_lock_stops() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let deps = deps(
        &project,
        vcs,
        Arc::new(ScriptedHarness::default()),
        Arc::new(VirtualClock::new()),
    );
    let mut runner =
        crate::orchestrator::Runner::open(project.clone(), deps, CancellationToken::new()).unwrap();
    let mut moved = project.load_ledger().unwrap();
    moved.config.role_harnesses.insert(
        Role::Reviewer,
        RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1.2.0".into(),
        },
    );
    project.save_ledger(&moved).unwrap();
    let why = Box::pin(runner.run(crate::orchestrator::RunOptions::default()))
        .await
        .unwrap_err();
    assert!(why.to_string().contains("run.json changed"), "{why}");
    assert_eq!(project.load_ledger().unwrap(), moved);
}
