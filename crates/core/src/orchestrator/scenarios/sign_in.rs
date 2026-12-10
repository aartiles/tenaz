//! Runs with roles on a subscription agent (ADR 0054): its CLI is asked
//! once, before the first session, how the user is signed in, and the run
//! stops before any session unless it is to their subscription.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{deps, fake_project, no_session, try_run};
use crate::ledger::HarnessKind;
use crate::orchestrator::{Deps, RunError, RunOptions};
use crate::project::Project;
use crate::role::Role;
use crate::role_harnesses::RoleHarness;
use crate::sign_in::SignIn;
use crate::testing::{ScriptedHarness, SignedIn, VirtualClock};

/// A run of the fake goal with `on_codex` on Codex, whose CLI answers as
/// `check` says. The project, kept with its directory, and how the run
/// ended.
async fn run_signed_in(
    on_codex: &[Role],
    check: Arc<SignedIn>,
) -> (tempfile::TempDir, Project, Result<(), RunError>) {
    let on: Vec<(Role, HarnessKind)> = on_codex.iter().map(|r| (*r, HarnessKind::Codex)).collect();
    run_on(&on, check).await
}

/// [`run_signed_in`], with each role on the harness it names.
async fn run_on(
    on: &[(Role, HarnessKind)],
    check: Arc<SignedIn>,
) -> (tempfile::TempDir, Project, Result<(), RunError>) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), &[]);
    let mut ledger = project.load_ledger().unwrap();
    for (role, kind) in on {
        let pinned = RoleHarness {
            kind: *kind,
            version: "1.0.0".into(),
            metered: !kind.is_subscription(),
        };
        ledger.config.role_harnesses.insert(*role, pinned);
    }
    project.save_ledger(&ledger).unwrap();
    let harness = Arc::new(ScriptedHarness::default());
    let deps = Deps {
        sign_in: Some(check),
        ..deps(&project, vcs, harness, Arc::new(VirtualClock::new()))
    };
    let ended = try_run(
        &project,
        deps,
        CancellationToken::new(),
        RunOptions::default(),
    )
    .await;
    (work, project, ended)
}

/// An agent not signed in to the subscription stops the run before its
/// first session, naming the agent, its roles and how to sign in.
#[tokio::test(start_paused = true)]
async fn a_codex_role_not_signed_in_stops_the_run_before_any_session() {
    let check = Arc::new(SignedIn::default().answering(HarnessKind::Codex, Ok(SignIn::Out)));
    let (_work, project, ended) =
        run_signed_in(&[Role::Reviewer, Role::Replan], check.clone()).await;
    let Err(RunError::Precondition(why)) = ended else {
        panic!("{ended:?}");
    };
    assert!(
        why.starts_with("codex is not signed in, for the reviewer, replan."),
        "{why}"
    );
    assert!(no_session(&project));
    assert_eq!(check.asked(), [HarnessKind::Codex], "asked once");
}

/// Signed in to the subscription, the run goes on.
#[tokio::test(start_paused = true)]
async fn a_run_signed_in_to_its_subscription_goes_on() {
    let check = Arc::new(SignedIn::default());
    let (_work, _project, ended) = run_signed_in(&[Role::Reviewer], check.clone()).await;
    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(check.asked(), [HarnessKind::Codex]);
}

/// A run with no role on a subscription agent asks nothing, though a role
/// runs in another agent.
#[tokio::test(start_paused = true)]
async fn a_run_with_no_subscription_role_asks_nothing() {
    let check = Arc::new(SignedIn::default());
    let (_work, _project, ended) =
        run_on(&[(Role::Reviewer, HarnessKind::OpenCode)], check.clone()).await;
    assert!(ended.is_ok(), "{ended:?}");
    assert!(check.asked().is_empty());
}
