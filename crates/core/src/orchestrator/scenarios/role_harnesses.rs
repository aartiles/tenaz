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
use crate::testing::{ScriptedHarness, VirtualClock};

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
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.role_harnesses.insert(
        Role::Reviewer,
        RoleHarness {
            kind: HarnessKind::OpenCode,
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
