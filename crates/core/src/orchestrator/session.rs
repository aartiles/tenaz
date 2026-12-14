//! A session with its recovery: the wrapper that reruns it after engine
//! failures, capacity caps and context stops without charging the task an
//! attempt, or pauses it. One session, start to journal record, is in
//! `record`; the harness run itself in `harness`; its requests in
//! `requests`; what the run says when it reruns or stops one in `reasons`.

use std::time::Duration;

use crate::backlog::Backlog;
use crate::briefing::without_map;
use crate::lease::{LeaseError, LeaseManager};
use crate::ledger::{JournalRecord, ModelConfig, ServedBy, SessionRecord};
use crate::memory::MemoryWindow;
use crate::ownership::builder_reverted_note;
use crate::quota::QuotaStep;
use crate::rfc3339;
use crate::role::Role;
use crate::session::{OUTPUT_LIMIT_LOWERED, SessionMetrics, UsageLimit, WatchdogEvent};
use crate::task::TaskId;

use super::recovery::{Continuation, GiveUp, Recovery, Step};
use super::{RunError, Runner};

mod harness;
mod reasons;
mod record;
mod requests;

pub(crate) use harness::{HarnessRun, OUTPUT_LIMIT};
#[cfg(any(test, feature = "testing"))]
pub(crate) use harness::{INVALID_CARDS, PASSING_CONFLICT, REFUSED_REOPENS};
#[cfg(test)]
pub(crate) use harness::{
    INVALID_CARDS_NOTE, OWN_CHECKS_NOTE, PASSING_CONFLICT_NOTE, REFUSED_REOPENS_NOTE,
};
use reasons::{Failure, PromptLimit, give_up_reason, retry_notice, retry_reason};
#[cfg(test)]
pub(crate) use record::lowered_effort_note;

/// macOS memory pressure level `critical`: no time to raise the budget.
const CRITICAL_PRESSURE: u32 = 4;

/// Whether the engine ran short of memory in a session without failing
/// it: under critical pressure, or with a request the proxy sent again at
/// a lower output limit (ADR 0047). Such a session's peak is not one the
/// engine held, and it does not count toward a raise.
fn engine_was_short(memory: Option<&MemoryWindow>, watchdog: &[WatchdogEvent]) -> bool {
    memory.is_some_and(|m| m.pressure_max >= CRITICAL_PRESSURE)
        || watchdog.iter().any(|e| e.kind == OUTPUT_LIMIT_LOWERED)
}

/// What a session is about.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SessionCtx {
    pub task: Option<TaskId>,
    pub attempt: Option<u32>,
    /// A card's turn budget; the run's default otherwise.
    pub turns: Option<u32>,
    /// A card's token budget; the run's default otherwise.
    pub context_tokens: Option<u64>,
    /// A split's or replan's backlog from before it. Cards Tenaz would
    /// throw away, and a blocked task a replan sets back to `todo` that
    /// Tenaz would block again, are pointed out before the session ends,
    /// once each per harness session: a continuation or a retry of the
    /// session is asked again.
    pub planner_before: Option<Backlog>,
}

/// A finished session: its journal record plus the raw metrics.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionResult {
    pub record: SessionRecord,
    pub metrics: SessionMetrics,
}

impl Runner {
    /// A session with the task loop's recovery around it: continuations
    /// after context stops and refused images, capacity caps, engine
    /// retries with backoff, and waits for an agent's usage limit to
    /// reset. None of these charge an attempt. A continuation a pause left
    /// is owed until the session is done.
    pub(crate) async fn session(
        &mut self,
        role: Role,
        prompt: &str,
        ctx: &SessionCtx,
    ) -> Result<SessionResult, RunError> {
        // Owned: the loop below needs `self` mutably.
        let endpoint = self.endpoint_of(role);
        let served_by = serving(&self.ledger.config, role, endpoint.as_deref());
        let mut recovery = Recovery::resuming(self.ledger.pending_continuation, served_by);
        // The last try of this session, which a stop during the next
        // swap pauses at, as a stop after it would.
        let mut last: Option<String> = None;
        loop {
            let text = self.with_reverted_note(role, session_prompt(prompt, &recovery));
            self.check_prompt_fits(role, &text, ctx)?;
            // A role on another endpoint swaps nothing: the engine keeps
            // the model it holds (ADR 0049).
            if served_by == ServedBy::Engine {
                self.swap_for(role, last.as_deref(), ctx).await?;
            }
            let result = self.session_once(role, &text, ctx).await?;
            let label = result.record.label.clone();
            last = Some(label.clone());
            self.pause_if_stopping(&label, role, ctx)?;
            if !result.metrics.engine_failed() {
                self.note_engine_held(&result.record)?;
            }
            let step = recovery.next(&result.metrics, role, &self.params);
            self.check_harness(&result, &recovery).await?;
            match step {
                Step::Done => {
                    self.clear_continuation()?;
                    return Ok(result);
                }
                Step::Continue { kind, count } => self.continue_session(&result, kind, count),
                Step::LowerCap { limit, count } => {
                    self.lower_context_cap(&label, limit, count)?;
                    self.sleep_unless_stopped(self.params.capacity_retry_wait())
                        .await;
                    self.pause_if_stopping(&label, role, ctx)?;
                }
                Step::Retry { retry, cause } => {
                    let failure = Failure { cause, served_by };
                    self.retry_backoff(&label, retry, failure).await;
                    self.pause_if_stopping(&label, role, ctx)?;
                    // The next session meets the engine as it is: a failure
                    // there counts toward the same retries. Another
                    // endpoint's error says nothing of the engine.
                    if served_by == ServedBy::Engine {
                        let _ = self.wait_for_engine("after an engine error").await;
                    }
                }
                Step::PromptRefused => return Err(self.prompt_refused(&result.record, role)),
                Step::GiveUp(why) => return Err(self.give_up(&label, role, why)),
                Step::Quota(limit) => {
                    let now = self.deps.clock.now();
                    let step = recovery.quota(limit, now, self.params.quota_wait_max_sec);
                    let wait = self.quota_wait(&label, role, step)?;
                    self.sleep_unless_stopped(wait).await;
                    self.pause_if_stopping(&label, role, ctx)?;
                }
            }
        }
    }

    /// Stops the run when `recovery` suspects the harness, which ended
    /// the session of `result` before it reached the engine, or the
    /// endpoint that serves its role, and that engine or endpoint serves
    /// (ADR 0037, ADR 0049).
    async fn check_harness(
        &self,
        result: &SessionResult,
        recovery: &Recovery,
    ) -> Result<(), RunError> {
        let Some(exit) = result.metrics.exit_before_engine() else {
            return Ok(());
        };
        if !recovery.harness_suspect() {
            return Ok(());
        }
        let config = &self.ledger.config;
        let role = result.record.role;
        let (serving, endpoint) = match (config.served_by(role), config.endpoints.for_role(role)) {
            // An unmetered agent is what serves its role: its exits are
            // its errors, which its retries count (ADR 0054).
            (ServedBy::Agent(_), _) => return Ok(()),
            (_, None) => (self.engine_serving().await, None),
            (_, Some((name, endpoint))) => {
                (self.endpoint_serving(name, endpoint).await, Some(name))
            }
        };
        match serving {
            Ok(()) => Err(harness_failed(&result.record.label, exit, endpoint)),
            Err(_) => Ok(()),
        }
    }

    /// A builder's `prompt`, with what earlier builder sessions of its task
    /// had reverted, so it does not write there again. Added to every
    /// session, so a continuation within an attempt is told too.
    fn with_reverted_note(&self, role: Role, prompt: String) -> String {
        let reverted = self
            .ledger
            .current
            .as_ref()
            .map_or(&[][..], |c| c.reverted.as_slice());
        if role != Role::Builder || reverted.is_empty() {
            return prompt;
        }
        format!("{prompt}\n\n{}", builder_reverted_note(reverted))
    }

    /// Journals and logs that a fresh session continues the work of `result`.
    fn continue_session(&mut self, result: &SessionResult, kind: Continuation, count: u32) {
        let label = result.record.label.clone();
        let limit = self.params.context_continuations;
        let why = match kind {
            Continuation::Context => {
                self.journal(JournalRecord::ContextContinuation {
                    label: label.clone(),
                    context_peak: result.record.context_peak,
                    context_budget: result.record.context_budget,
                    continuation: count,
                });
                if result.metrics.compaction_stopped() {
                    "stopped at its second context compaction"
                } else {
                    "stopped at its context budget"
                }
            }
            Continuation::Image(refusal) => {
                self.journal(JournalRecord::ImageContinuation {
                    label: label.clone(),
                    refusal: refusal.chars().take(300).collect(),
                    continuation: count,
                });
                "the engine refused an image the session read"
            }
            Continuation::Refused(refusal) => {
                self.journal(JournalRecord::RefusedContinuation {
                    label: label.clone(),
                    refusal: refusal.chars().take(300).collect(),
                    continuation: count,
                });
                "the engine refused a request of the session"
            }
            Continuation::Turns => {
                self.journal(JournalRecord::TurnContinuation {
                    label: label.clone(),
                    turns: result.metrics.turns,
                    continuation: count,
                });
                "stopped at its turn budget"
            }
        };
        self.log(&format!("  {label}: {why}; a fresh session continues the same work ({count}/{limit}, not counted as an attempt)"));
    }

    /// Stops the run before a session of `role` whose `prompt`, with the
    /// harness's reserve, is estimated over its model's budget: the engine
    /// or the harness would refuse it, or leave the session no room to
    /// work (ADR 0012).
    fn check_prompt_fits(
        &self,
        role: Role,
        prompt: &str,
        ctx: &SessionCtx,
    ) -> Result<(), RunError> {
        match self.prompt_limit(role).over(prompt, ctx.task.as_ref()) {
            Some(reason) => Err(RunError::PromptTooLarge(reason)),
            None => Ok(()),
        }
    }

    /// Before each try of a session of `role`, in a run that swaps its
    /// models: makes the role's model the only one loaded (ADR 0015). A
    /// swap that fails is waited for as after an engine error, and one the
    /// engine never takes blocks the run. A stop before, during or after
    /// the swap pauses the run before the session: at `last`, the earlier
    /// try of this session, as a stop after it would, else at the swap.
    async fn swap_for(
        &mut self,
        role: Role,
        last: Option<&str>,
        ctx: &SessionCtx,
    ) -> Result<(), RunError> {
        let Some(lease) = self.deps.lease.clone().filter(|l| l.swaps()) else {
            return Ok(());
        };
        let model = self.ledger.config.model_for(role).id;
        let served = if self.stopping() {
            Ok(())
        } else {
            self.serve(&lease, role, &model).await
        };
        if self.stopping() {
            return Err(match last {
                Some(label) => self.pause(label, role, ctx)?,
                None => self.record_pause(&format!("the swap to {model}"), role, ctx)?,
            });
        }
        served
    }

    /// Serves `model` alone through `lease`, waiting for the engine when
    /// that fails; engine unavailable when it never serves.
    async fn serve(&self, lease: &LeaseManager, role: Role, model: &str) -> Result<(), RunError> {
        let error = match lease.serve_only(model).await {
            Ok(()) => return Ok(()),
            // Cannot happen: the lease holds every model the engine serves
            // (`ModelConfig::engine_model_ids`), and no role on another
            // endpoint swaps. The wait below would serve another model.
            Err(LeaseError::UnknownLlm(id)) => {
                return Err(RunError::Precondition(format!(
                    "the {role} session's model {id} is not one the lease swaps"
                )));
            }
            Err(error) => error,
        };
        self.log(&format!("  could not swap to {model}: {error}"));
        let why = format!("for the {role} session's model {model}");
        match self.wait_for_engine(&why).await {
            None => Ok(()),
            Some(error) => Err(RunError::EngineUnavailable(format!(
                "{model} did not load for the {role} session: {error}"
            ))),
        }
    }

    /// The error that ends the run when the harness refused `record`'s prompt.
    fn prompt_refused(&self, record: &SessionRecord, role: Role) -> RunError {
        RunError::PromptTooLarge(
            self.prompt_limit(role)
                .refused(&record.label, record.prompt_chars),
        )
    }

    /// What a `role` prompt must fit: its model's budget, with the
    /// harness's reserve, and room for a reply of the run's pinned limit.
    fn prompt_limit(&self, role: Role) -> PromptLimit {
        PromptLimit {
            role,
            model: self.ledger.config.model_for(role),
            budget: self.ledger.model_budget_tokens(role),
            reserve: self.params.harness_reserve_tokens,
            output: self.params.max_output_tokens.map(std::num::NonZeroU64::get),
        }
    }

    /// The name of the endpoint that serves `role`; `None` for the run's
    /// engine (ADR 0049).
    fn endpoint_of(&self, role: Role) -> Option<String> {
        match self.ledger.config.served_by(role) {
            ServedBy::Engine | ServedBy::Agent(_) => None,
            ServedBy::Endpoint(name) => Some(name.to_owned()),
        }
    }

    /// The error that ends the run when a session of `role` keeps failing:
    /// in the endpoint that serves it, which it names, else in the engine.
    fn give_up(&self, label: &str, role: Role, why: GiveUp) -> RunError {
        let served_by = self.ledger.config.served_by(role);
        let reason = give_up_reason(label, why, self.ledger.cap_for(role), served_by);
        match served_by {
            ServedBy::Endpoint(name) => RunError::EndpointUnavailable(format!("{name}: {reason}")),
            ServedBy::Engine => RunError::EngineUnavailable(reason),
            ServedBy::Agent(_) => RunError::HarnessFailed(reason),
        }
    }

    /// Records a pause during `label` and returns the error that unwinds the run.
    fn pause(&mut self, label: &str, role: Role, ctx: &SessionCtx) -> Result<RunError, RunError> {
        self.ledger.pending_continuation = true;
        self.record_pause(label, role, ctx)
    }

    /// Saves that no continuation is owed, once a session is done. Not
    /// before: the reruns of a session that continues a paused one get the
    /// note too, a block leaves it to `--resume`, and an error to the next
    /// run. Taking back a paused review clears it too (`take_in_review`).
    fn clear_continuation(&mut self) -> Result<(), RunError> {
        if std::mem::take(&mut self.ledger.pending_continuation) {
            self.save()?;
        }
        Ok(())
    }

    /// Saves and journals a pause at `label`, without telling the next
    /// session it continues a stopped one.
    pub(super) fn record_pause(
        &mut self,
        label: &str,
        role: Role,
        ctx: &SessionCtx,
    ) -> Result<RunError, RunError> {
        self.ledger.paused_at = Some(self.now());
        self.save()?;
        self.journal(JournalRecord::Paused {
            label: Some(label.to_owned()),
            role: Some(role),
            task: ctx.task.clone(),
            attempt: ctx.attempt,
        });
        Ok(RunError::Paused(label.to_owned()))
    }

    /// Pauses the run at `label` when it is stopping: after a session,
    /// or during a wait before the session is rerun.
    fn pause_if_stopping(
        &mut self,
        label: &str,
        role: Role,
        ctx: &SessionCtx,
    ) -> Result<(), RunError> {
        if self.stopping() {
            return Err(self.pause(label, role, ctx)?);
        }
        Ok(())
    }

    /// How long to wait, after `step`, for the usage limit that stopped
    /// the session at `label` to reset before the same session is rerun,
    /// journaled and logged; or the block, when the session's waits would
    /// pass `quotaWaitMaxSec` (ADR 0054). A wait for a reset is notified;
    /// of the tries with no reset, only the first is.
    fn quota_wait(&self, label: &str, role: Role, step: QuotaStep) -> Result<Duration, RunError> {
        let kind = self.ledger.config.harness_for(role);
        let (wait_s, resets_at, until, notify) = match step {
            QuotaStep::Wait {
                wait_s,
                resets_at,
                until,
            } => (wait_s, Some(resets_at), until, true),
            QuotaStep::Retry {
                wait_s,
                until,
                first,
            } => (wait_s, None, until, first),
            QuotaStep::Block(why) => {
                return Err(RunError::QuotaExhausted(format!(
                    "{role} on {kind}: {label} reached the agent's usage limit, and {}",
                    why.why()
                )));
            }
        };
        let until = rfc3339::exact(until);
        self.journal(JournalRecord::QuotaWait {
            label: label.to_owned(),
            role,
            harness: kind,
            resets_at: resets_at.map(rfc3339::exact),
            wait_s,
        });
        let limit = UsageLimit { resets_at };
        self.log(&format!("  {label}: {kind} reached its usage limit ({limit}); rerunning the same session at {until} (not counted as an attempt)"));
        if notify {
            let next = if resets_at.is_some() {
                "waiting until"
            } else {
                "trying again at"
            };
            self.notify(&format!(
                "The {role} on {kind} reached its usage limit; {next} {until}."
            ));
        }
        Ok(Duration::from_secs(wait_s))
    }

    /// Lowers the run's context budget to a share of what the engine said it can hold.
    fn lower_context_cap(&mut self, label: &str, limit: u64, retry: u32) -> Result<(), RunError> {
        let current = self.ledger.lower_cap(self.params.headroom_share(limit));
        self.save()?;
        self.journal(JournalRecord::ContextCap {
            label: label.to_owned(),
            engine_max_context: limit,
            context_cap: current,
            retry,
        });
        self.log(&format!("  {label}: the engine can hold about {limit} tokens now; context budget lowered to {current}; rerunning the same session ({retry}/{}, not counted as an attempt)", self.params.capacity_retries));
        Ok(())
    }

    /// Counts a session the engine held at a lowered budget toward a raise
    /// (`Ledger::note_cap_held`, ADR 0014), and journals the raise when one
    /// is due. A session whose budget was under the cap does not count: it
    /// did not test it. Critical memory pressure starts the count again, and
    /// so does an output limit the engine had no room for: that session
    /// went on only because the proxy lowered it (ADR 0047), so its peak is
    /// not one the engine held. The engine only says how much it can hold
    /// when a prompt overflows it, so memory freed later is found by trying.
    /// A session under no cap, such as one on another endpoint, says
    /// nothing of what the engine holds (ADR 0049).
    fn note_engine_held(&mut self, session: &SessionRecord) -> Result<(), RunError> {
        let Some(cap) = self.ledger.cap_for(session.role) else {
            return Ok(());
        };
        let label = session.label.as_str();
        if engine_was_short(session.memory.as_ref(), &session.watchdog) {
            self.ledger.note_cap_pressed();
            return self.save();
        }
        if self.note_cap_overrun(session)? || self.params.capacity_recover_sessions == 0 {
            return Ok(());
        }
        if session.context_budget < cap {
            return Ok(());
        }
        let Some(raise) = self
            .ledger
            .note_cap_held(self.params.capacity_recover_sessions)
        else {
            return self.save();
        };
        self.save()?;
        self.journal(JournalRecord::ContextCapRaised {
            label: label.to_owned(),
            context_cap: raise.cap,
            clean_sessions: raise.clean_sessions,
        });
        let budget = raise
            .cap
            .unwrap_or_else(|| self.ledger.largest_budget_tokens());
        let past = raise
            .past_ceiling
            .map_or_else(String::new, |c| format!(", past the ceiling of {c}"));
        self.log(&format!("  {label}: {} sessions in a row without the engine running out of memory; context budget raised to {budget}{past}", raise.clean_sessions));
        Ok(())
    }

    /// Lifts the cap to a peak the engine held well past it, its headroom
    /// share over the cap (`Ledger::note_cap_overrun`, ADRs 0026 and 0043).
    /// True when it did: the session did not test the new cap, so it does
    /// not count toward a raise.
    fn note_cap_overrun(&mut self, session: &SessionRecord) -> Result<bool, RunError> {
        let Some(cap) = self.ledger.note_cap_overrun(session.context_peak) else {
            return Ok(false);
        };
        self.save()?;
        let label = session.label.as_str();
        self.journal(JournalRecord::ContextCapOverrun {
            label: label.to_owned(),
            context_peak: session.context_peak,
            context_cap: cap,
        });
        let budget = cap.unwrap_or_else(|| self.ledger.largest_budget_tokens());
        self.log(&format!(
            "  {label}: the engine held {} tokens with no error; context budget raised to {budget}",
            session.context_peak
        ));
        Ok(true)
    }

    /// Waits before rerunning a session the engine, or its endpoint,
    /// failed: the base backoff, doubling per retry up to 15 minutes, cut
    /// short by a pause.
    async fn retry_backoff(&mut self, label: &str, retry: u32, failure: Failure<'_>) {
        let wait = (self.params.engine_retry_base_sec * 2u64.pow(retry)).min(900);
        self.journal(JournalRecord::EngineRetry {
            label: label.to_owned(),
            retry: retry + 1,
            wait_s: wait,
            cause: Some(failure.cause.as_str().to_owned()),
        });
        let what = retry_reason(failure);
        self.log(&format!("  {label}: {what}; retrying the same session in {wait} s ({}/{}, not counted as an attempt)", retry + 1, self.params.engine_retries));
        if retry == 0
            && let Some(notice) = retry_notice(failure)
        {
            self.notify(&notice);
        }
        self.sleep_unless_stopped(Duration::from_secs(wait)).await;
    }

    /// Sleeps `wait`, or less when the run is stopped.
    async fn sleep_unless_stopped(&self, wait: Duration) {
        tokio::select! {
            () = self.deps.clock.sleep(wait) => {}
            () = self.stop.cancelled() => {}
        }
    }
}

/// What serves `role`'s sessions, with the name of its `endpoint`, if
/// any, borrowed from the session loop's own copy.
fn serving<'a>(config: &ModelConfig, role: Role, endpoint: Option<&'a str>) -> ServedBy<'a> {
    match config.served_by(role) {
        ServedBy::Agent(kind) => ServedBy::Agent(kind),
        _ => endpoint.map_or(ServedBy::Engine, ServedBy::Endpoint),
    }
}

/// The error that ends the run when the harness of `label`, and of the
/// session before it, ended before it reached the engine, or the
/// `endpoint` that serves its role, which serves, the last time with
/// `exit`.
fn harness_failed(label: &str, exit: &str, endpoint: Option<&str>) -> RunError {
    let exit = exit.replace('\n', " ");
    let reached = match endpoint {
        None => "sent the engine a request, while the engine serves the run's models".to_owned(),
        Some(name) => format!("sent the endpoint {name} a request, while that endpoint serves"),
    };
    RunError::HarnessFailed(format!(
        "{label} and the session before it ended before the harness {reached}; {exit}"
    ))
}

/// The prompt of a session: `prompt`, with the note a session that
/// continues earlier work gets, and the one a builder rerun after the
/// engine ran out of memory gets.
fn session_prompt(prompt: &str, recovery: &Recovery) -> String {
    let mut text = if recovery.carries_note() {
        format!("{}\n\n{}", without_map(prompt), recovery.note())
    } else {
        prompt.to_owned()
    };
    if let Some(note) = recovery.memory_note() {
        text = format!("{text}\n\n{note}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::PROVIDER_ERROR;

    fn event(kind: &str) -> WatchdogEvent {
        WatchdogEvent {
            kind: kind.to_owned(),
            detail: None,
            turn: 1,
            ms: 0,
        }
    }

    fn pressure(max: u32) -> MemoryWindow {
        MemoryWindow {
            pressure_max: max,
            ..MemoryWindow::default()
        }
    }

    #[test]
    fn critical_pressure_leaves_the_engine_short() {
        assert!(engine_was_short(Some(&pressure(CRITICAL_PRESSURE)), &[]));
        assert!(!engine_was_short(
            Some(&pressure(CRITICAL_PRESSURE - 1)),
            &[]
        ));
    }

    #[test]
    fn a_lowered_output_limit_leaves_the_engine_short() {
        assert!(engine_was_short(None, &[event(OUTPUT_LIMIT_LOWERED)]));
    }

    #[test]
    fn other_events_without_pressure_do_not() {
        assert!(!engine_was_short(None, &[event(PROVIDER_ERROR)]));
        assert!(!engine_was_short(None, &[]));
    }
}
