//! `tenaz run --reopen` (ADR 0052): a run whose last final review added a
//! task and ran out of cycles builds that task, is reviewed once more, or
//! as many times as `--final-cycles` grants (ADR 0053), and ends; a
//! complete run is refused.

use std::num::NonZeroU32;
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
    stalling_deps(project, vcs, gap_reviews, 0)
}

/// [`gap_deps`], whose next `stalled_reviews` final reviews then ask for
/// changes and add no task.
fn stalling_deps(
    project: &Project,
    vcs: &Arc<SnapshotVcs>,
    gap_reviews: u32,
    stalled_reviews: u32,
) -> super::Deps {
    let harness = ScriptedHarness {
        gap_reviews,
        stalled_reviews,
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
    reopen_granting(project, vcs, gap_reviews, 1).await
}

/// `tenaz run --reopen --final-cycles <granted>` on `project`.
async fn reopen_granting(
    project: &Project,
    vcs: &Arc<SnapshotVcs>,
    gap_reviews: u32,
    granted: u32,
) -> Result<(), RunError> {
    let options = RunOptions {
        restart: Restart::Reopen(NonZeroU32::new(granted).unwrap()),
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
            Some(JournalRecord::RunReopened { tasks, final_cycles: 1, granted: 1 })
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
/// not ended, with the reviews it granted, and a plain run then finishes
/// it.
#[tokio::test(start_paused = true)]
async fn a_reopen_stopped_before_its_first_session_is_continued_by_a_plain_run() {
    let work = tempfile::tempdir().unwrap();
    // Reviews 1 and 2 add T005 and T006; review 3 accepts.
    let (project, vcs) = ended_with_gaps(&work, 2).await;
    // A replan for no task ready ran before the gaps.
    let mut ledger = project.load_ledger().unwrap();
    ledger.stuck_replanned = true;
    project.save_ledger(&ledger).unwrap();
    let stop = CancellationToken::new();
    stop.cancel();
    let options = RunOptions {
        restart: Restart::Reopen(NonZeroU32::new(3).unwrap()),
        ..RunOptions::default()
    };

    try_run(&project, gap_deps(&project, &vcs, 2), stop, options)
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Loop);
    assert_eq!(ledger.ended_at, None);
    assert!(
        !ledger.stuck_replanned,
        "the replan for no task ready is given back"
    );
    assert_eq!(ledger.final_cycle_limit, Some(4));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.path(".tenaz/run.json")).unwrap())
            .unwrap();
    assert_eq!(saved["final_cycle_limit"], 4, "run.json names the limit");
    assert_eq!(status_of(&project, "T005"), TaskStatus::Todo);

    run(
        &project,
        gap_deps(&project, &vcs, 2),
        CancellationToken::new(),
    )
    .await;

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 3, "the granted reviews were kept");
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Done);
}

/// A reopen that grants three final reviews builds what each adds
/// without another reopen, until one accepts.
#[tokio::test(start_paused = true)]
async fn a_reopen_granting_three_reviews_builds_what_each_adds_until_one_accepts() {
    let work = tempfile::tempdir().unwrap();
    // Reviews 1 to 3 add T005 to T007; review 4 accepts.
    let (project, vcs) = ended_with_gaps(&work, 3).await;
    let before = project.journal().len();

    reopen_granting(&project, &vcs, 3, 3).await.unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 4);
    assert_eq!(ledger.final_cycle_limit, Some(4));
    assert_eq!(ledger.params.max_final_cycles, 1, "init's limit is kept");
    for id in ["T005", "T006", "T007"] {
        assert_eq!(status_of(&project, id), TaskStatus::Done, "{id}");
    }
    let records = records_after(&project, before);
    assert!(
        matches!(
            records.first(),
            Some(JournalRecord::RunReopened {
                final_cycles: 1,
                granted: 3,
                ..
            })
        ),
        "{records:#?}"
    );
}

/// A reopen never lowers the limit: a run allowed 4 final reviews that
/// ended with gaps at review 1 keeps them. The limit is set by hand, as a
/// stalled review would leave it. Review 1 added T005; review 2 accepts.
#[tokio::test(start_paused = true)]
async fn a_reopen_keeps_the_final_reviews_a_run_had_left() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let mut ledger = project.load_ledger().unwrap();
    ledger.final_cycle_limit = Some(4);
    project.save_ledger(&ledger).unwrap();
    let before = project.journal().len();

    reopen(&project, &vcs, 1).await.unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 2);
    assert_eq!(ledger.final_cycle_limit, Some(4), "the limit was kept");
    let records = records_after(&project, before);
    position(&records, "the reopen, granting 1", |r| {
        matches!(
            r,
            JournalRecord::RunReopened {
                final_cycles: 1,
                granted: 1,
                ..
            }
        )
    });
    let log = project.read_private("orchestrator.log").unwrap();
    assert!(log.contains("final reviews 2 to 4 may follow"), "{log}");
}

/// What two reopens of a run lead to: after the first, the final reviews
/// taken, the task built and the task left `todo`; after the second, the
/// final reviews taken.
struct TwoReopens {
    first_cycles: u32,
    built: &'static str,
    left: &'static str,
    second_cycles: u32,
}

/// Reopens twice, granting `granted` reviews each time, a run whose fake
/// final reviews each add a task but the last: the first reopen runs out
/// and ends with gaps; the second builds what was left and is accepted.
async fn two_reopens_granting(granted: u32, expected: TwoReopens) {
    let work = tempfile::tempdir().unwrap();
    let gap_reviews = 2 * granted;
    let (project, vcs) = ended_with_gaps(&work, gap_reviews).await;

    reopen_granting(&project, &vcs, gap_reviews, granted)
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(ledger.final_cycles, expected.first_cycles);
    assert_eq!(status_of(&project, expected.built), TaskStatus::Done);
    assert_eq!(status_of(&project, expected.left), TaskStatus::Todo);

    reopen_granting(&project, &vcs, gap_reviews, granted)
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, expected.second_cycles);
    assert_eq!(ledger.final_cycles_allowed(), expected.second_cycles);
    let todo: Vec<_> = project
        .load_backlog()
        .backlog
        .cards()
        .filter(|card| card.status == TaskStatus::Todo)
        .map(|card| card.id.clone())
        .collect();
    assert!(todo.is_empty(), "every added task was built: {todo:?}");
}

/// A plain reopen grants one final review. Reviews 1 and 2 add T005 and
/// T006; review 3 accepts.
#[tokio::test(start_paused = true)]
async fn each_reopen_grants_one_final_review() {
    let expected = TwoReopens {
        first_cycles: 2,
        built: "T005",
        left: "T006",
        second_cycles: 3,
    };
    two_reopens_granting(1, expected).await;
}

/// The reviews `--final-cycles` grants run out as `maxFinalCycles` does.
/// Reviews 1 to 4 add T005 to T008; review 5 accepts.
#[tokio::test(start_paused = true)]
async fn a_reopen_whose_granted_reviews_run_out_ends_with_gaps_again() {
    let expected = TwoReopens {
        first_cycles: 3,
        built: "T006",
        left: "T007",
        second_cycles: 5,
    };
    two_reopens_granting(2, expected).await;
}

/// A run granted more final reviews than it can use ends with gaps once a
/// review follows no task done since the review before, with reviews left.
/// Review 1 adds T005; reviews 2 and 3 ask for changes and add nothing.
#[tokio::test(start_paused = true)]
async fn a_final_review_after_no_task_was_done_ends_with_gaps_whatever_cycles_are_left() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let options = RunOptions {
        restart: Restart::Reopen(NonZeroU32::new(5).unwrap()),
        ..RunOptions::default()
    };

    try_run(
        &project,
        stalling_deps(&project, &vcs, 1, 2),
        CancellationToken::new(),
        options,
    )
    .await
    .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
    assert_eq!(
        ledger.final_cycles, 3,
        "review 2 followed T005; review 3 nothing"
    );
    assert_eq!(ledger.final_cycles_allowed(), 6, "reviews were left");
    assert_eq!(stalled_cycles(&project), [3]);
    let log = project.read_private("orchestrator.log").unwrap();
    assert!(
        log.contains("No task was done since the final review before: the run ends with gaps"),
        "{log}"
    );
}

/// A final review that left no verdict is not one the next is checked
/// against. Review 1 adds T005; review 2 leaves no verdict; review 3,
/// after T005, asks for changes and adds nothing; review 4 does the same
/// and is the one that stalls.
#[tokio::test(start_paused = true)]
async fn a_final_review_with_no_verdict_is_not_checked_against() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let harness = ScriptedHarness {
        gap_reviews: 1,
        no_verdict_final_reviews: 1,
        stalled_reviews: 2,
        ..ScriptedHarness::default()
    };
    let deps = deps(
        &project,
        vcs.clone(),
        Arc::new(harness),
        Arc::new(VirtualClock::new()),
    );
    let options = RunOptions {
        restart: Restart::Reopen(NonZeroU32::new(5).unwrap()),
        ..RunOptions::default()
    };

    try_run(&project, deps, CancellationToken::new(), options)
        .await
        .unwrap();

    assert_eq!(
        project.load_ledger().unwrap().phase,
        Phase::CompleteWithGaps
    );
    assert_eq!(stalled_cycles(&project), [4]);
}

/// The final reviews the journal marks as stalled.
fn stalled_cycles(project: &Project) -> Vec<u32> {
    project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::FinalReview {
                cycle,
                stalled: true,
                ..
            } => Some(cycle),
            _ => None,
        })
        .collect()
}

/// A final review stopped and then continued is checked against the
/// review before it, not against itself. Review 1 adds T005, the reopen
/// is stopped as review 2 starts, review 2 then adds T006 and review 3
/// accepts.
#[tokio::test(start_paused = true)]
async fn a_final_review_stopped_and_continued_is_not_stalled() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let stop = CancellationToken::new();
    let harness = ScriptedHarness {
        gap_reviews: 2,
        stop_at_final_review: Some((2, stop.clone())),
        ..ScriptedHarness::default()
    };
    let deps = deps(
        &project,
        vcs.clone(),
        Arc::new(harness),
        Arc::new(VirtualClock::new()),
    );
    let options = RunOptions {
        restart: Restart::Reopen(NonZeroU32::new(3).unwrap()),
        ..RunOptions::default()
    };
    try_run(&project, deps, stop, options).await.unwrap();
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Final);

    run(
        &project,
        gap_deps(&project, &vcs, 2),
        CancellationToken::new(),
    )
    .await;

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 3);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Done);
    assert_eq!(stalled_cycles(&project), [0_u32; 0], "no review stalled");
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
