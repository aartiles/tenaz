//! `tenaz run --reopen` (ADR 0050): a run whose last final review added a
//! task and ran out of cycles builds that task, is reviewed once more and
//! ends; a complete run is refused.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{deps, fake_project, run, try_run};
use crate::ledger::{JournalRecord, Phase, TaskOutcome, Verdict};
use crate::orchestrator::{Restart, RunError, RunOptions};
use crate::project::Project;
use crate::task::{TaskId, TaskStatus};
use crate::testing::{ScriptedHarness, SnapshotVcs, VirtualClock};

/// The fakes for one `tenaz run` of `project`, whose first `gap_reviews`
/// final reviews each add a task (T005, then T006) and ask for changes.
/// The fake counts its final reviews in the project, so the count carries
/// over from one run to the next.
fn gap_deps(project: &Project, vcs: &Arc<SnapshotVcs>, gap_reviews: u32) -> super::Deps {
    let harness = ScriptedHarness {
        gap_reviews,
        ..ScriptedHarness::default()
    };
    deps(
        project,
        vcs.clone(),
        Arc::new(harness),
        Arc::new(VirtualClock::new()),
    )
}

/// `tenaz run --reopen` on `project`.
async fn reopen(
    project: &Project,
    vcs: &Arc<SnapshotVcs>,
    gap_reviews: u32,
) -> Result<(), RunError> {
    let options = RunOptions {
        restart: Restart::Reopen,
        ..RunOptions::default()
    };
    try_run(
        project,
        gap_deps(project, vcs, gap_reviews),
        CancellationToken::new(),
        options,
    )
    .await
}

/// A project whose run ended with gaps after one final review, which
/// added T005.
async fn ended_with_gaps(
    work: &tempfile::TempDir,
    gap_reviews: u32,
) -> (Project, Arc<SnapshotVcs>) {
    let (project, vcs) = fake_project(work.path(), &["maxFinalCycles=1"]);
    run(
        &project,
        gap_deps(&project, &vcs, gap_reviews),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(
        project.load_ledger().unwrap().phase,
        Phase::CompleteWithGaps
    );
    assert_eq!(status_of(&project, "T005"), TaskStatus::Todo);
    (project, vcs)
}

fn status_of(project: &Project, id: &str) -> TaskStatus {
    let backlog = project.load_backlog().backlog;
    let id = TaskId::parse(id).unwrap();
    backlog.cards().find(|c| c.id == id).unwrap().status
}

/// The journal's records after the first `skip`.
fn records_after(project: &Project, skip: usize) -> Vec<JournalRecord> {
    project
        .journal()
        .into_iter()
        .skip(skip)
        .map(|e| e.record)
        .collect()
}

/// Where in `records` the first record that passes `test` is.
fn position(records: &[JournalRecord], what: &str, test: impl Fn(&JournalRecord) -> bool) -> usize {
    records
        .iter()
        .position(test)
        .unwrap_or_else(|| panic!("no record of {what} in {records:#?}"))
}

#[tokio::test(start_paused = true)]
async fn a_plain_run_leaves_a_run_with_gaps_as_it_is_and_names_reopen() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let journaled = project.journal().len();

    run(
        &project,
        gap_deps(&project, &vcs, 1),
        CancellationToken::new(),
    )
    .await;

    assert_eq!(
        project.load_ledger().unwrap().phase,
        Phase::CompleteWithGaps
    );
    assert_eq!(project.journal().len(), journaled);
    let log = project.read_private("orchestrator.log").unwrap();
    assert!(
        log.contains("`tenaz run --reopen` builds task T005 still todo"),
        "{log}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reopened_run_builds_its_todo_task_and_ends_after_one_more_review() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let before = project.journal().len();

    reopen(&project, &vcs, 1).await.unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 2);
    assert_eq!(ledger.params.max_final_cycles, 1, "init's limit is kept");
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
    let records = records_after(&project, before);
    let t005 = TaskId::parse("T005").unwrap();
    assert!(
        matches!(
            records.first(),
            Some(JournalRecord::RunReopened { tasks, final_cycles: 1 })
                if tasks == std::slice::from_ref(&t005)
        ),
        "{records:#?}"
    );
    let built = position(
        &records,
        "T005 done",
        |r| matches!(r, JournalRecord::Task { task, outcome: TaskOutcome::Done, .. } if task == &t005),
    );
    let final_review = position(&records, "final review 2 accepted", |r| {
        matches!(
            r,
            JournalRecord::FinalReview { cycle: 2, verdict: Some(Verdict::Accept), added, .. }
                if added.is_empty()
        )
    });
    let ended = position(
        &records,
        "the run complete",
        |r| matches!(r, JournalRecord::Run { outcome, .. } if outcome == "COMPLETE"),
    );
    assert!(built < final_review, "the final review came before T005");
    assert!(
        final_review < ended,
        "the run ended before its final review"
    );
}

/// A reopen stopped before its first session leaves the run in the loop,
/// not ended, and a plain run then finishes it.
#[tokio::test(start_paused = true)]
async fn a_reopen_stopped_before_its_first_session_is_continued_by_a_plain_run() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    // A replan for no task ready ran before the gaps.
    let mut ledger = project.load_ledger().unwrap();
    ledger.stuck_replanned = true;
    project.save_ledger(&ledger).unwrap();
    let stop = CancellationToken::new();
    stop.cancel();
    let options = RunOptions {
        restart: Restart::Reopen,
        ..RunOptions::default()
    };

    try_run(&project, gap_deps(&project, &vcs, 1), stop, options)
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Loop);
    assert_eq!(ledger.ended_at, None);
    assert!(
        !ledger.stuck_replanned,
        "the replan for no task ready is given back"
    );
    assert_eq!(status_of(&project, "T005"), TaskStatus::Todo);

    run(
        &project,
        gap_deps(&project, &vcs, 1),
        CancellationToken::new(),
    )
    .await;

    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
}

/// Each reopen grants one final review: one that adds a task again ends
/// with gaps, and a second reopen builds that task.
#[tokio::test(start_paused = true)]
async fn each_reopen_grants_one_final_review() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 2).await;

    reopen(&project, &vcs, 2).await.unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(ledger.final_cycles, 2);
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Todo);

    reopen(&project, &vcs, 2).await.unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 3);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Done);
}

#[tokio::test(start_paused = true)]
async fn a_complete_run_is_not_reopened() {
    let work = tempfile::tempdir().unwrap();
    // The first final review adds T005; the second accepts.
    let (project, vcs) = fake_project(work.path(), &["maxFinalCycles=2"]);
    run(
        &project,
        gap_deps(&project, &vcs, 1),
        CancellationToken::new(),
    )
    .await;
    let before = project.load_ledger().unwrap();
    assert_eq!(before.phase, Phase::Complete);
    let journaled = project.journal().len();

    let refusal = reopen(&project, &vcs, 1).await.unwrap_err();

    assert!(
        matches!(&refusal, RunError::Precondition(m) if m.starts_with("The run is COMPLETE:")),
        "{refusal}"
    );
    assert_eq!(project.load_ledger().unwrap(), before);
    assert_eq!(project.journal().len(), journaled);
}
