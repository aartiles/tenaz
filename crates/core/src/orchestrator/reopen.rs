//! `tenaz run --reopen`: a run that ended with gaps goes back to the loop
//! with its tasks still `todo` (usually those its last final review added),
//! and one more final review (ADR 0052), or as many as `--final-cycles`
//! grants (ADR 0053). Not a replan's reopen of a blocked task (ADR 0018).

use std::num::NonZeroU32;

use crate::backlog::Backlog;
use crate::ledger::{JournalRecord, Phase};
use crate::orchestrator::{RESUME_ADVICE, RunError, Runner};
use crate::task::{TaskId, TaskStatus};

impl Runner {
    /// Sends the run back to the loop with its `todo` tasks; or refuses a
    /// run it cannot reopen, with its ledger as it was. Once the loop has
    /// built them, up to `granted` more final reviews follow: the run's
    /// limit becomes the reviews it took plus `granted`, or stays what it
    /// was if that is more. `maxFinalCycles` stays as `init` pinned it.
    pub(super) fn reopen(&mut self, granted: NonZeroU32) -> Result<(), RunError> {
        let loaded = self.project.load_backlog();
        let tasks = reopenable(self.ledger.phase, &loaded.backlog)
            .map_err(|refusal| RunError::Precondition(refused(&refusal, &loaded.errors)))?;
        let taken = self.ledger.final_cycles;
        self.ledger.phase = Phase::Loop;
        self.ledger.ended_at = None;
        let limit = self.ledger.reopen_final_cycles(granted);
        // As on `--resume`: the replan for no task ready may run once more.
        self.ledger.stuck_replanned = false;
        self.save()?;
        self.log(&format!(
            "Run reopened with {} to build; {}",
            tasks_named(&tasks),
            reviews_allowed(taken, limit)
        ));
        self.journal(JournalRecord::RunReopened {
            tasks,
            final_cycles: taken,
            granted: granted.get(),
        });
        Ok(())
    }
}

/// Why a run cannot be reopened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The run met its goal.
    Complete,
    /// The run blocked: `--resume` continues it.
    Blocked,
    /// The run is running or paused.
    NotEnded(Phase),
    /// The run ended with gaps, but no card is `todo`.
    NothingTodo,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Complete => f.write_str(
                "The run is COMPLETE: there is nothing to reopen. --reopen continues a run \
                 that ended COMPLETE_WITH_GAPS with tasks still to build.",
            ),
            Self::Blocked => write!(f, "The run is BLOCKED, not ended. {RESUME_ADVICE}"),
            Self::NotEnded(phase) => write!(
                f,
                "The run is {phase} and has not ended: run again without --reopen to continue it."
            ),
            Self::NothingTodo => f.write_str(
                "The run is COMPLETE_WITH_GAPS with no task to build: its gaps are failing \
                 checks or requirements no card covers (see .tenaz/reviews/FINAL.md). \
                 --reopen only builds tasks still `todo`; a new run can close the rest.",
            ),
        }
    }
}

/// The `todo` tasks of `backlog` a run in `phase` goes back to the loop
/// with, or why it cannot be reopened.
pub(super) fn reopenable(phase: Phase, backlog: &Backlog) -> Result<Vec<TaskId>, Refusal> {
    match phase {
        Phase::CompleteWithGaps => {}
        Phase::Complete => return Err(Refusal::Complete),
        Phase::Blocked => return Err(Refusal::Blocked),
        running => return Err(Refusal::NotEnded(running)),
    }
    let todo: Vec<TaskId> = backlog.ids_with(TaskStatus::Todo).cloned().collect();
    if todo.is_empty() {
        return Err(Refusal::NothingTodo);
    }
    Ok(todo)
}

/// The refusal of `--reopen`, given the problems Tenaz found in the
/// cards: with no `todo` card, a card it could not read may be one.
fn refused(refusal: &Refusal, card_errors: &[String]) -> String {
    if *refusal != Refusal::NothingTodo || card_errors.is_empty() {
        return refusal.to_string();
    }
    let problems: Vec<&str> = card_errors
        .iter()
        .map(|e| e.trim_end_matches('.'))
        .collect();
    format!(
        "{refusal} Tenaz also found problems in the task cards: {}. A card it cannot \
         read is left out, and may be one still to build.",
        problems.join("; ")
    )
}

/// What a plain `tenaz run` on a run in `phase` with `backlog` says
/// `--reopen` would do, when it can.
pub(super) fn hint(phase: Phase, backlog: &Backlog) -> Option<String> {
    let tasks = reopenable(phase, backlog).ok()?;
    Some(format!(
        "`tenaz run --reopen` builds {} still todo, then reviews the product once more; \
         `--final-cycles N` with it grants up to N more.",
        tasks_named(&tasks)
    ))
}

/// The final reviews that may follow a reopen of a run that took `taken`
/// and may take `limit`: `final review 3 follows, the last` or `final
/// reviews 3 to 5 may follow`.
fn reviews_allowed(taken: u32, limit: u32) -> String {
    let next = taken.saturating_add(1);
    if limit == next {
        format!("final review {next} follows, the last")
    } else {
        format!("final reviews {next} to {limit} may follow")
    }
}

/// `task T014` or `tasks T014, T015`.
pub(crate) fn tasks_named(tasks: &[TaskId]) -> String {
    let ids: Vec<&str> = tasks.iter().map(TaskId::as_str).collect();
    match ids.as_slice() {
        [one] => format!("task {one}"),
        _ => format!("tasks {}", ids.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_requirements;

    /// A backlog of `(id, status)` cards.
    fn backlog(cards: &[(&str, &str)]) -> Backlog {
        let texts: Vec<(String, String)> = cards
            .iter()
            .map(|(id, status)| {
                (
                    format!("{id}.md"),
                    format!(
                        "---\nid: {id}\ntitle: Task {id}\nstatus: {status}\nrequires: [R1]\ndepends: []\n---\n"
                    ),
                )
            })
            .collect();
        let loaded = Backlog::load(
            texts.iter().map(|(f, t)| (f.as_str(), t.as_str())),
            &parse_requirements("- R1: a\n"),
        );
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        loaded.backlog
    }

    fn ids(ids: &[&str]) -> Vec<TaskId> {
        ids.iter().map(|id| TaskId::parse(id).unwrap()).collect()
    }

    #[test]
    fn a_run_with_gaps_reopens_with_its_todo_tasks_only() {
        let tasks = backlog(&[
            ("T001", "done"),
            ("T002", "dropped"),
            ("T014", "todo"),
            ("T015", "todo"),
        ]);
        assert_eq!(
            reopenable(Phase::CompleteWithGaps, &tasks),
            Ok(ids(&["T014", "T015"]))
        );
    }

    #[test]
    fn a_run_with_gaps_and_nothing_todo_is_refused() {
        let tasks = backlog(&[("T001", "done"), ("T002", "dropped")]);
        assert_eq!(
            reopenable(Phase::CompleteWithGaps, &tasks),
            Err(Refusal::NothingTodo)
        );
    }

    #[test]
    fn a_run_that_did_not_end_with_gaps_is_refused_whatever_its_tasks() {
        let todo = backlog(&[("T001", "todo")]);
        for (phase, refusal) in [
            (Phase::Complete, Refusal::Complete),
            (Phase::Blocked, Refusal::Blocked),
            (Phase::Bootstrap, Refusal::NotEnded(Phase::Bootstrap)),
            (Phase::Loop, Refusal::NotEnded(Phase::Loop)),
            (Phase::Final, Refusal::NotEnded(Phase::Final)),
        ] {
            assert_eq!(reopenable(phase, &todo), Err(refusal), "{phase}");
        }
    }

    #[test]
    fn a_refusal_says_what_to_do_instead() {
        assert_eq!(
            Refusal::Blocked.to_string(),
            "The run is BLOCKED, not ended. Fix the cause, then `tenaz run --resume` tries \
             again from where it blocked."
        );
        assert!(
            Refusal::NotEnded(Phase::Loop)
                .to_string()
                .starts_with("The run is LOOP and has not ended: run again without --reopen")
        );
        assert!(Refusal::NothingTodo.to_string().contains("a new run"));
    }

    #[test]
    fn a_refusal_with_nothing_todo_lists_the_problems_in_the_cards() {
        let loaded = Backlog::load(
            [
                ("T001.md", "not a card"),
                (
                    "T002.md",
                    "---\nid: T002\ntitle: Task T002\nstatus: done\nrequires: [R9]\ndepends: []\n---\n",
                ),
            ],
            &parse_requirements("- R1: a\n"),
        );
        assert_eq!(loaded.errors.len(), 2, "{:?}", loaded.errors);
        let message = refused(&Refusal::NothingTodo, &loaded.errors);
        let listed = format!(
            "problems in the task cards: {}; {}. A card it cannot read is left out",
            loaded.errors[0], loaded.errors[1]
        );
        assert!(
            message.starts_with(&Refusal::NothingTodo.to_string()),
            "{message}"
        );
        assert!(message.contains(&listed), "{message}");
    }

    #[test]
    fn a_card_problem_that_ends_with_a_stop_is_listed_with_one_stop() {
        let message = refused(&Refusal::NothingTodo, &["x: broken.".to_owned()]);
        assert!(message.contains("cards: x: broken. A card"), "{message}");
    }

    #[test]
    fn a_refusal_with_nothing_todo_and_no_card_problem_is_the_plain_refusal() {
        assert_eq!(
            refused(&Refusal::NothingTodo, &[]),
            Refusal::NothingTodo.to_string()
        );
    }

    #[test]
    fn only_a_refusal_with_nothing_todo_lists_card_problems() {
        let problems = ["x: broken".to_owned()];
        for refusal in [
            Refusal::Complete,
            Refusal::Blocked,
            Refusal::NotEnded(Phase::Loop),
        ] {
            assert_eq!(
                refused(&refusal, &problems),
                refusal.to_string(),
                "{refusal:?}"
            );
        }
    }

    #[test]
    fn only_a_reopenable_run_gets_the_hint() {
        let todo = backlog(&[("T001", "done"), ("T005", "todo")]);
        assert_eq!(
            hint(Phase::CompleteWithGaps, &todo).as_deref(),
            Some(
                "`tenaz run --reopen` builds task T005 still todo, then reviews the product once more; \
                 `--final-cycles N` with it grants up to N more."
            )
        );
        assert_eq!(hint(Phase::Complete, &todo), None);
        let nothing_todo = backlog(&[("T001", "done")]);
        assert_eq!(hint(Phase::CompleteWithGaps, &nothing_todo), None);
    }

    #[test]
    fn the_log_says_which_final_reviews_may_follow_a_reopen() {
        let taken = 2;
        assert_eq!(
            reviews_allowed(taken, 3),
            "final review 3 follows, the last"
        );
        assert_eq!(reviews_allowed(taken, 5), "final reviews 3 to 5 may follow");
    }

    #[test]
    fn the_reopened_tasks_are_named_in_one_phrase() {
        assert_eq!(tasks_named(&ids(&["T014"])), "task T014");
        assert_eq!(tasks_named(&ids(&["T014", "T015"])), "tasks T014, T015");
    }
}
