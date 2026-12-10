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
use crate::testing::{ScriptedFinal, ScriptedHarness, SnapshotVcs, VirtualClock};

/// The fakes for one `tenaz run` of `project` with `harness`. The fake
/// counts its final reviews in the project, so the count carries over
/// from one run to the next.
fn harness_deps(
    project: &Project,
    vcs: &Arc<SnapshotVcs>,
    harness: ScriptedHarness,
) -> super::Deps {
    deps(
        project,
        vcs.clone(),
        Arc::new(harness),
        Arc::new(VirtualClock::new()),
    )
}

/// A harness whose final reviews do what `final_reviews` says, in order,
/// then accept.
fn scripted(final_reviews: Vec<ScriptedFinal>) -> ScriptedHarness {
    ScriptedHarness {
        final_reviews,
        ..ScriptedHarness::default()
    }
}

/// A harness whose first `gap_reviews` final reviews each add a task
/// (T005, then T006) and ask for changes, then accept.
fn gaps(gap_reviews: usize) -> ScriptedHarness {
    scripted(ScriptedFinal::gaps_then(gap_reviews, &[]))
}

/// A `tenaz run --reopen --final-cycles <granted>`, stopped by `stop`.
struct Reopen {
    granted: NonZeroU32,
    stop: CancellationToken,
}

impl Reopen {
    fn granting(granted: u32) -> Self {
        Self {
            granted: NonZeroU32::new(granted).expect("a reopen grants one review at least"),
            stop: CancellationToken::new(),
        }
    }

    fn stopped_by(self, stop: CancellationToken) -> Self {
        Self { stop, ..self }
    }
}

/// `reopen` on `project` with `harness`.
async fn reopen_with(
    project: &Project,
    vcs: &Arc<SnapshotVcs>,
    harness: ScriptedHarness,
    reopen: Reopen,
) -> Result<(), RunError> {
    let options = RunOptions {
        restart: Restart::Reopen(reopen.granted),
        ..RunOptions::default()
    };
    let deps = harness_deps(project, vcs, harness);
    Box::pin(try_run(project, deps, reopen.stop, options)).await
}

/// A project whose run ended with gaps after one final review, which
/// added T005.
async fn ended_with_gaps(
    work: &tempfile::TempDir,
    gap_reviews: usize,
) -> (Project, Arc<SnapshotVcs>) {
    let (project, vcs) = fake_project(work.path(), &["maxFinalCycles=1"]);
    run(
        &project,
        harness_deps(&project, &vcs, gaps(gap_reviews)),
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
        harness_deps(&project, &vcs, gaps(1)),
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

    reopen_with(&project, &vcs, gaps(1), Reopen::granting(1))
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 2);
    assert_eq!(ledger.params.max_final_cycles, 1, "init's limit is kept");
    assert_eq!(status_of(&project, "T005"), TaskStatus::Done);
    let records = records_after(&project, before);
    let t005 = TaskId::parse("T005").unwrap();
    let reopened = position(&records, "the reopen with T005", |r| {
        matches!(
            r,
            JournalRecord::RunReopened { tasks, final_cycles: 1, granted: 1 }
                if tasks == std::slice::from_ref(&t005)
        )
    });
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
    assert!(reopened < built, "T005 was built before the reopen");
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

    reopen_with(
        &project,
        &vcs,
        gaps(2),
        Reopen::granting(3).stopped_by(stop),
    )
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
        harness_deps(&project, &vcs, gaps(2)),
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

    reopen_with(&project, &vcs, gaps(3), Reopen::granting(3))
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 4);
    assert_eq!(ledger.final_cycle_limit, Some(4));
    assert_eq!(ledger.params.max_final_cycles, 1, "init's limit is kept");
    for id in ["T005", "T006", "T007"] {
        assert_eq!(status_of(&project, id), TaskStatus::Done, "{id}");
    }
    let records = records_after(&project, before);
    let reopened = position(&records, "the reopen, granting 3", |r| {
        matches!(
            r,
            JournalRecord::RunReopened {
                final_cycles: 1,
                granted: 3,
                ..
            }
        )
    });
    let first_review = position(&records, "final review 2", |r| {
        matches!(r, JournalRecord::FinalReview { cycle: 2, .. })
    });
    assert!(
        reopened < first_review,
        "a final review came before the reopen"
    );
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
    let gap_reviews = 2 * usize::try_from(granted).unwrap();
    let (project, vcs) = ended_with_gaps(&work, gap_reviews).await;

    reopen_with(&project, &vcs, gaps(gap_reviews), Reopen::granting(granted))
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(ledger.final_cycles, expected.first_cycles);
    assert_eq!(status_of(&project, expected.built), TaskStatus::Done);
    assert_eq!(status_of(&project, expected.left), TaskStatus::Todo);

    reopen_with(&project, &vcs, gaps(gap_reviews), Reopen::granting(granted))
        .await
        .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, expected.second_cycles);
    assert_eq!(ledger.final_cycles_allowed(), expected.second_cycles);
    let backlog = project.load_backlog().backlog;
    let todo: Vec<_> = backlog.ids_with(TaskStatus::Todo).collect();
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
    let script = ScriptedFinal::gaps_then(1, &[ScriptedFinal::ChangesNoCard; 2]);

    reopen_with(&project, &vcs, scripted(script), Reopen::granting(5))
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
    let script = ScriptedFinal::gaps_then(
        1,
        &[
            ScriptedFinal::NoVerdict,
            ScriptedFinal::ChangesNoCard,
            ScriptedFinal::ChangesNoCard,
        ],
    );

    reopen_with(&project, &vcs, scripted(script), Reopen::granting(5))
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
        final_reviews: ScriptedFinal::gaps_then(2, &[]),
        stop_at_final_review_start: Some((2, stop.clone())),
        ..ScriptedHarness::default()
    };
    reopen_with(
        &project,
        &vcs,
        harness,
        Reopen::granting(3).stopped_by(stop),
    )
    .await
    .unwrap();
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Final);

    run(
        &project,
        harness_deps(&project, &vcs, gaps(2)),
        CancellationToken::new(),
    )
    .await;

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 3);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Done);
    assert_eq!(stalled_cycles(&project), [0_u32; 0], "no review stalled");
}

/// The tasks done when a final review ran again are kept across a stop
/// as the next one starts, and that review is checked against them. The
/// stop saves the ledger, so this does not check the final phase's own
/// save after a retry. Review 1 adds T005; review 2, after
/// T005, asks for changes and adds nothing, so review 3 follows; the
/// reopen is stopped as review 3 starts, and a plain run then holds
/// review 3 with no task done since review 2.
#[tokio::test(start_paused = true)]
async fn the_tasks_done_at_a_retried_review_survive_a_stop() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = ended_with_gaps(&work, 1).await;
    let script = ScriptedFinal::gaps_then(1, &[ScriptedFinal::ChangesNoCard; 2]);
    let stop = CancellationToken::new();
    let harness = ScriptedHarness {
        final_reviews: script.clone(),
        stop_at_final_review_start: Some((3, stop.clone())),
        ..ScriptedHarness::default()
    };
    reopen_with(
        &project,
        &vcs,
        harness,
        Reopen::granting(5).stopped_by(stop),
    )
    .await
    .unwrap();
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Final);

    run(
        &project,
        harness_deps(&project, &vcs, scripted(script)),
        CancellationToken::new(),
    )
    .await;

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(ledger.final_cycles, 3);
    assert_eq!(stalled_cycles(&project), [3]);
}

/// The final reviews of [`stalled_with_a_task`]: review 1 adds T005;
/// review 2, after T005, asks for changes and adds nothing; review 3
/// adds T006 with no task done since review 2, and stalls; review 4
/// accepts.
fn stalls_with_a_task() -> Vec<ScriptedFinal> {
    ScriptedFinal::gaps_then(1, &[ScriptedFinal::ChangesNoCard, ScriptedFinal::Gap])
}

/// A project whose run a reopen granting 5 reviews (a limit of 6) took to
/// review 3, which stalled and added T006.
async fn stalled_with_a_task(work: &tempfile::TempDir) -> (Project, Arc<SnapshotVcs>) {
    let (project, vcs) = ended_with_gaps(work, 1).await;
    reopen_with(
        &project,
        &vcs,
        scripted(stalls_with_a_task()),
        Reopen::granting(5),
    )
    .await
    .unwrap();
    (project, vcs)
}

/// A stalled final review that adds a task ends the run with gaps and
/// leaves the task todo, named in the log and the journal.
#[tokio::test(start_paused = true)]
async fn a_stalled_review_names_the_task_it_added() {
    let work = tempfile::tempdir().unwrap();

    let (project, _vcs) = stalled_with_a_task(&work).await;

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::CompleteWithGaps);
    assert_eq!(stalled_cycles(&project), [3]);
    assert_eq!(status_of(&project, "T006"), TaskStatus::Todo);
    let t006 = TaskId::parse("T006").unwrap();
    position(&records_after(&project, 0), "review 3 adding T006", |r| {
        matches!(
            r,
            JournalRecord::FinalReview { cycle: 3, added, stalled: true, .. }
                if added == std::slice::from_ref(&t006)
        )
    });
    let log = project.read_private("orchestrator.log").unwrap();
    assert!(
        log.contains("with final reviews left; it added task T006, todo for `tenaz run --reopen`"),
        "{log}"
    );
}

/// A reopen after a stalled review builds the task it added, and keeps
/// the limit of 6 the reopen before set: review 4 accepts.
#[tokio::test(start_paused = true)]
async fn a_reopen_keeps_the_limit_an_earlier_reopen_set() {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = stalled_with_a_task(&work).await;

    reopen_with(
        &project,
        &vcs,
        scripted(stalls_with_a_task()),
        Reopen::granting(1),
    )
    .await
    .unwrap();

    let ledger = project.load_ledger().unwrap();
    assert_eq!(ledger.phase, Phase::Complete);
    assert_eq!(ledger.final_cycles, 4);
    assert_eq!(
        ledger.final_cycles_allowed(),
        6,
        "the reopen kept the limit"
    );
    assert_eq!(status_of(&project, "T006"), TaskStatus::Done);
    let log = project.read_private("orchestrator.log").unwrap();
    assert!(log.contains("final reviews 4 to 6 may follow"), "{log}");
}

#[tokio::test(start_paused = true)]
async fn a_complete_run_is_not_reopened() {
    let work = tempfile::tempdir().unwrap();
    // The first final review adds T005; the second accepts.
    let (project, vcs) = fake_project(work.path(), &["maxFinalCycles=2"]);
    run(
        &project,
        harness_deps(&project, &vcs, gaps(1)),
        CancellationToken::new(),
    )
    .await;
    let before = project.load_ledger().unwrap();
    assert_eq!(before.phase, Phase::Complete);
    let journaled = project.journal().len();

    let refusal = reopen_with(&project, &vcs, gaps(1), Reopen::granting(1))
        .await
        .unwrap_err();

    assert!(
        matches!(&refusal, RunError::Precondition(m) if m.starts_with("The run is COMPLETE:")),
        "{refusal}"
    );
    assert_eq!(project.load_ledger().unwrap(), before);
    assert_eq!(project.journal().len(), journaled);
}
