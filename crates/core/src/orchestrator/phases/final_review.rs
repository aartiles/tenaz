//! The final phase: a review of the whole product against the spec, which
//! completes the run, adds tasks for the loop, or runs again.

use std::collections::BTreeMap;

use crate::backlog::Backlog;
use crate::ledger::{JournalRecord, Phase, Verdict};
use crate::orchestrator::session::SessionCtx;
use crate::orchestrator::{RunError, Runner};
use crate::role::Role;
use crate::spec::{Coverage, coverage};
use crate::task::{TaskId, TaskStatus};
use crate::verify::VerifyOutcome;

use super::{PromptParts, clip_lines, tasks_named};

/// Where the final reviewer writes its review.
const FINAL_REVIEW: &str = ".tenaz/reviews/FINAL.md";

impl Runner {
    /// One final review and what it leads to.
    pub(crate) async fn final_phase(&mut self) -> Result<(), RunError> {
        let tasks = self.project.load_backlog().backlog;
        let done = tasks.ids_with(TaskStatus::Done).cloned().collect();
        // Read now, written once the review is over: a review paused and
        // resumed is checked against the review before it, not itself.
        // A review that left no verdict is not one to check against.
        let progressed = self.ledger.progressed_since_final_review(&done);
        let all = self.run_verify(&["--all"]).await;
        let cov = coverage(&self.project.requirements(), tasks.cards(), true);
        self.final_review_session(&tasks, &all, &cov).await?;
        let (verdict, _) = self.project.verdict(FINAL_REVIEW);
        let added = self.reset_added(&tasks)?;
        self.ledger.final_cycles += 1;
        if verdict.is_some() {
            self.ledger.done_at_final_review = Some(done);
        }
        self.deps
            .vcs
            .commit_all(&format!("tenaz: final review {}", self.ledger.final_cycles))?;
        let added_count = added.len();
        let outcome = final_outcome(&Review {
            accepted: verdict == Some(Verdict::Accept),
            product_ok: all.ok && cov.missing.is_empty(),
            added: added_count,
            cycles_left: self.ledger.final_cycles < self.ledger.final_cycles_allowed(),
            progressed,
        });
        let stalled = matches!(outcome, FinalOutcome::Gaps { stalled: true });
        let note = stalled.then(|| stalled_note(&added));
        self.journal(JournalRecord::FinalReview {
            cycle: self.ledger.final_cycles,
            verdict,
            verify_ok: all.ok,
            coverage: cov,
            added,
            stalled,
        });
        match outcome {
            FinalOutcome::Complete => self.finish(Phase::Complete),
            FinalOutcome::Gaps { .. } => {
                if let Some(note) = &note {
                    self.log(note);
                }
                self.finish(Phase::CompleteWithGaps)
            }
            FinalOutcome::Loop => {
                self.ledger.phase = Phase::Loop;
                self.save()?;
                self.log(&format!("Final review added {added_count} task(s)"));
                Ok(())
            }
            FinalOutcome::Retry => {
                // Keeps the tasks done now for the next review's check.
                self.save()?;
                self.log("Final review did not produce a verdict or new tasks; retrying");
                Ok(())
            }
        }
    }

    /// The final reviewer's session, given the task list, the coverage
    /// and the last `./verify --all`.
    async fn final_review_session(
        &mut self,
        tasks: &Backlog,
        all: &VerifyOutcome,
        cov: &Coverage,
    ) -> Result<(), RunError> {
        self.project.remove(FINAL_REVIEW)?;
        let fields = vec![(
            "Cycle".to_owned(),
            (self.ledger.final_cycles + 1).to_string(),
        )];
        let mut extra = vec![
            ("Task list".to_owned(), tasks.table()),
            ("Coverage".to_owned(), coverage_report(cov)),
            ("./verify --all".to_owned(), all.summary.clone()),
        ];
        if !self.ledger.unreviewed.is_empty() {
            extra.push((
                "Tasks accepted unreviewed".to_owned(),
                // A list of task lines, clipped like a diff's file stat.
                unreviewed_report(&self.ledger.unreviewed, self.params.stat_clip_bytes),
            ));
        }
        let prompt = self.briefing(
            Role::FinalReviewer,
            PromptParts {
                fields,
                extra,
                ..PromptParts::default()
            },
        )?;
        self.session(
            Role::FinalReviewer,
            &prompt,
            &SessionCtx {
                turns: Some(60),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    }

    /// The tasks the final reviewer added to `before`, each put back to
    /// `todo` with no attempts.
    fn reset_added(&self, before: &Backlog) -> Result<Vec<TaskId>, RunError> {
        let after = self.project.load_backlog().backlog;
        let added: Vec<TaskId> = after
            .ids()
            .filter(|id| !before.contains(id))
            .cloned()
            .collect();
        for id in &added {
            self.project.reset_card(id)?;
        }
        Ok(added)
    }
}

/// What a final review leads to.
#[derive(Debug, PartialEq)]
enum FinalOutcome {
    /// The run is complete.
    Complete,
    /// The loop builds the tasks the review added.
    Loop,
    /// The run is complete with gaps: out of final cycles, or `stalled`,
    /// no task done since the final review before, whatever cycles are
    /// left.
    Gaps { stalled: bool },
    /// Another final review.
    Retry,
}

/// What one final review found, and where the run stood.
#[derive(Clone, Copy)]
struct Review {
    /// The reviewer accepted the product.
    accepted: bool,
    /// The suite passes and every non-manual requirement is covered by a
    /// done task.
    product_ok: bool,
    /// The tasks the reviewer added.
    added: usize,
    /// The run may take another final review.
    cycles_left: bool,
    /// A task was done since the final review before, or this is the
    /// first.
    progressed: bool,
}

/// What `review` leads to.
fn final_outcome(review: &Review) -> FinalOutcome {
    if review.accepted && review.product_ok {
        FinalOutcome::Complete
    } else if !review.cycles_left {
        FinalOutcome::Gaps { stalled: false }
    } else if !review.progressed {
        FinalOutcome::Gaps { stalled: true }
    } else if review.added > 0 {
        FinalOutcome::Loop
    } else {
        FinalOutcome::Retry
    }
}

/// The tasks done on `verify` alone although the run reviews, each with
/// why, the list cut to `limit` bytes.
fn unreviewed_report(unreviewed: &BTreeMap<TaskId, String>, limit: usize) -> String {
    let lines: Vec<String> = unreviewed
        .iter()
        .map(|(task, why)| format!("- {task}: {why}"))
        .collect();
    format!(
        "No reviewer judged these tasks, so only `verify` accepted them. Each line says how its reviews ended, as the orchestrator told the next reviewer; that advice was for them, not you:\n{}\n\nJudge their work against their cards and the spec as a task reviewer would.",
        clip_lines(&lines.join("\n"), limit)
    )
}

/// What the log says when a final review followed no task done: the run
/// ends with gaps, and the tasks it `added` wait for `--reopen`.
fn stalled_note(added: &[TaskId]) -> String {
    let todo = if added.is_empty() {
        String::new()
    } else {
        format!(
            "; it added {}, todo for `tenaz run --reopen`",
            tasks_named(added)
        )
    };
    format!(
        "No task was done since the final review before: the run ends with gaps, \
         with final reviews left{todo}"
    )
}

/// The coverage line the final reviewer is given.
fn coverage_report(cov: &Coverage) -> String {
    let list = |ids: &[String]| {
        if ids.is_empty() {
            "none".to_owned()
        } else {
            ids.join(", ")
        }
    };
    format!(
        "Requirements: {}. Manual: {}. Not covered by a done task: {}.",
        cov.total,
        list(&cov.manual),
        list(&cov.missing)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A first final review, with cycles left, that `accepted` (or not)
    /// a product that is `product_ok` (or not) and added `added` tasks.
    fn review(accepted: bool, product_ok: bool, added: usize) -> Review {
        Review {
            accepted,
            product_ok,
            added,
            cycles_left: true,
            progressed: true,
        }
    }

    /// `review`, the last the run may take.
    fn last(review: Review) -> Review {
        Review {
            cycles_left: false,
            ..review
        }
    }

    /// `review`, after no task was done since the final review before.
    fn stalled(review: Review) -> Review {
        Review {
            progressed: false,
            ..review
        }
    }

    #[test]
    fn the_unreviewed_tasks_are_listed_with_why() {
        let unreviewed = BTreeMap::from([
            (
                TaskId::parse("T046").unwrap(),
                "no reviewer gave a verdict (x)".to_owned(),
            ),
            (
                TaskId::parse("T050").unwrap(),
                "no reviewer gave a verdict (y)".to_owned(),
            ),
        ]);
        let report = unreviewed_report(&unreviewed, 1_000);
        assert!(
            report.contains(
                "\n- T046: no reviewer gave a verdict (x)\n- T050: no reviewer gave a verdict (y)\n"
            ),
            "{report}"
        );
        let clipped = unreviewed_report(&unreviewed, 40);
        assert!(clipped.contains("- T046:"), "{clipped}");
        assert!(!clipped.contains("T050"), "{clipped}");
    }

    #[test]
    fn the_stalled_note_names_the_added_tasks_only_when_there_are_some() {
        assert_eq!(
            stalled_note(&[]),
            "No task was done since the final review before: the run ends with gaps, \
             with final reviews left"
        );
        assert_eq!(
            stalled_note(&[
                TaskId::parse("T006").unwrap(),
                TaskId::parse("T007").unwrap()
            ]),
            "No task was done since the final review before: the run ends with gaps, \
             with final reviews left; it added tasks T006, T007, todo for `tenaz run --reopen`"
        );
    }

    #[test]
    fn the_coverage_report_joins_ids_and_says_none_for_an_empty_list() {
        let cov = Coverage {
            total: 3,
            manual: Vec::new(),
            missing: vec!["R2".to_owned(), "R3".to_owned()],
        };
        assert_eq!(
            coverage_report(&cov),
            "Requirements: 3. Manual: none. Not covered by a done task: R2, R3."
        );
    }

    #[test]
    fn an_accepted_review_of_a_passing_product_completes_the_run() {
        assert_eq!(
            final_outcome(&last(review(true, true, 2))),
            FinalOutcome::Complete
        );
    }

    #[test]
    fn an_accepted_review_of_a_failing_product_is_not_complete() {
        assert_eq!(final_outcome(&review(true, false, 0)), FinalOutcome::Retry);
    }

    #[test]
    fn a_rejecting_review_that_adds_nothing_runs_again_while_cycles_are_left() {
        assert_eq!(final_outcome(&review(false, true, 0)), FinalOutcome::Retry);
    }

    #[test]
    fn added_tasks_go_back_to_the_loop_while_cycles_are_left() {
        assert_eq!(final_outcome(&review(false, true, 2)), FinalOutcome::Loop);
    }

    #[test]
    fn a_review_after_no_task_was_done_ends_with_gaps_whatever_cycles_are_left() {
        assert_eq!(
            final_outcome(&stalled(review(false, true, 2))),
            FinalOutcome::Gaps { stalled: true }
        );
        assert_eq!(
            final_outcome(&stalled(review(false, true, 0))),
            FinalOutcome::Gaps { stalled: true }
        );
    }

    #[test]
    fn an_accepted_review_completes_the_run_even_after_no_task_was_done() {
        assert_eq!(
            final_outcome(&stalled(review(true, true, 0))),
            FinalOutcome::Complete
        );
    }

    #[test]
    fn out_of_cycles_is_gaps_whether_or_not_a_task_was_done() {
        assert_eq!(
            final_outcome(&last(stalled(review(false, true, 0)))),
            FinalOutcome::Gaps { stalled: false }
        );
    }

    #[test]
    fn out_of_cycles_the_run_completes_with_gaps() {
        assert_eq!(
            final_outcome(&last(review(false, true, 2))),
            FinalOutcome::Gaps { stalled: false }
        );
    }
}
