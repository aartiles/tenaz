//! What the task loop does after a session ends: continue the same work in
//! a fresh session, lower the context budget, retry after an engine error,
//! accept the result, or give up. None of these charge an attempt. The
//! runner journals, logs and waits; this module only decides.

use crate::briefing::{
    CONTINUATION, OUT_OF_MEMORY, Refused, TURN_CONTINUATION, continuation_digest,
    refusal_continuation,
};
use crate::ledger::ServedBy;
use crate::params::RunParams;
use crate::quota::{QuotaStep, QuotaWaits};
use crate::role::Role;
use crate::session::{SessionMetrics, StopReason, UsageLimit};
use crate::trail::Trail;

/// Why a fresh session continues the same work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Continuation {
    /// The session ran out of context: its budget, or a second compaction.
    Context,
    /// The engine refused an image the session read.
    Image(String),
    /// The engine refused a request for what was in it, other than an image.
    Refused(String),
    /// A session that edits code stopped at its turn budget.
    Turns,
}

/// Who ended a session that failed: its harness, the engine, or the
/// endpoint that serves its role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureCause {
    /// The harness ended before the turn settled.
    Harness,
    /// The engine returned an error.
    Engine,
    /// The engine ran out of memory on a request. Journaled as `engine`,
    /// so a script that counts engine reruns still counts it; the log line
    /// and the session's `provider-error` event name the memory.
    OutOfMemory,
    /// Another endpoint, which serves the session's role, returned an
    /// error (ADR 0049): whatever it said, it says nothing of the run's
    /// engine or its memory.
    Endpoint,
    /// An unmetered agent, which is both the harness and what serves the
    /// session's role, failed it (ADR 0054).
    Agent,
}

impl FailureCause {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::Engine | Self::OutOfMemory => "engine",
            Self::Endpoint => "endpoint",
            Self::Agent => "agent",
        }
    }
}

/// Why the loop stops rerunning a session that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GiveUp {
    /// Sessions still overflow after `capacityRetries` lowered budgets.
    Capacity,
    /// This many sessions in a row failed, in the engine or the endpoint
    /// that serves their role; `cause` is why the last one failed.
    Failures { sessions: u32, cause: FailureCause },
}

/// The next thing the loop does, with the count it reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The session's result stands.
    Done,
    /// A fresh session continues the same work; `count` of `contextContinuations`.
    Continue { kind: Continuation, count: u32 },
    /// The engine can hold `limit` tokens: lower the budget and rerun;
    /// `count` of `capacityRetries`.
    LowerCap { limit: u64, count: u32 },
    /// The harness refused the prompt as larger than the model's window: a
    /// rerun would send the same prompt, so the run stops (ADR 0012).
    PromptRefused,
    /// Wait and rerun the same session; `retry` reruns came before it.
    Retry { retry: u32, cause: FailureCause },
    /// Stop rerunning: the run cannot go on with what serves the role.
    GiveUp(GiveUp),
    /// The agent reached its usage limit: wait for it to reset and rerun
    /// the same session, or block ([`crate::quota`], ADR 0054). Neither
    /// counts as a failure.
    Quota(UsageLimit),
}

/// The prompt note a continued session gets. A context stop keeps an image
/// note and drops a turn note; a session that ends without a continuation
/// drops an image note and keeps a turn note, which the rerun of the same
/// session still needs. The loop has always worked this way: keep it unless
/// a run shows a note is wrong.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Note {
    #[default]
    Plain,
    Image(String),
    Refused(String),
    Turns,
}

/// The counts the loop keeps across the reruns of one session.
#[derive(Debug, Default)]
pub(crate) struct Recovery {
    continued: u32,
    capacity: u32,
    retry: u32,
    note: Note,
    /// The session continues one a pause stopped: it and every rerun of
    /// it get the note.
    resumed: bool,
    /// The engine ran out of memory in a builder session, and jobs are on:
    /// every later session of this loop gets the memory note.
    out_of_memory: bool,
    /// Sessions in a row whose harness ended before it reached the engine.
    unstarted: u32,
    /// What the sessions of this work did so far, for the note of the next
    /// ([`continuation_digest`]). A session resumed after a pause starts
    /// with none and gets the note alone.
    trail: Trail,
    /// The usage-limit waits of this session so far (ADR 0054).
    quota: QuotaWaits,
    /// What serves the session's role: the engine, or another endpoint
    /// (ADR 0049) or an unmetered agent (ADR 0054), whose errors are
    /// their own, not the engine's.
    server: Server,
}

/// What serves a session's role, as [`ServedBy`] without the names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Server {
    #[default]
    Engine,
    Endpoint,
    Agent,
}

/// Sessions in a row whose harness never reached the engine before the
/// harness is blamed: one rerun lets a passing fault (a lock, a cache
/// being written) clear.
const UNSTARTED_SESSIONS: u32 = 2;

impl Recovery {
    /// The counts for a session that continues a paused one when
    /// `resumed`, and whose role is `served_by` the engine or another
    /// endpoint (ADR 0049): an endpoint's errors are its own, and what it
    /// says of a context too long lowers no cap.
    pub fn resuming(resumed: bool, served_by: ServedBy<'_>) -> Self {
        Self {
            resumed,
            server: match served_by {
                ServedBy::Engine => Server::Engine,
                ServedBy::Endpoint(_) => Server::Endpoint,
                ServedBy::Agent(_) => Server::Agent,
            },
            ..Self::default()
        }
    }

    /// What follows the usage limit `limit` reached at `now`, when this
    /// session's waits may add up to `max_s` seconds (ADR 0054).
    pub fn quota(&mut self, limit: UsageLimit, now: time::OffsetDateTime, max_s: u64) -> QuotaStep {
        self.quota.next(limit, now, max_s)
    }

    /// Whether the next prompt carries a note: the session continues a
    /// paused one, or already ran once and was continued.
    pub fn carries_note(&self) -> bool {
        self.resumed || self.continued > 0
    }

    /// The note added to the prompt of a session that continues earlier work.
    pub fn note(&self) -> String {
        let note = match &self.note {
            Note::Image(refusal) => refusal_continuation(Refused::Image, refusal),
            Note::Refused(refusal) => refusal_continuation(Refused::Request, refusal),
            Note::Turns => TURN_CONTINUATION.to_owned(),
            Note::Plain => CONTINUATION.to_owned(),
        };
        match continuation_digest(&self.trail) {
            Some(digest) => format!("{note}\n\n{digest}"),
            None => note,
        }
    }

    /// Whether the last session and the one before it ended before they
    /// asked the engine anything. When the engine serves, the harness is at
    /// fault, whatever [`Recovery::next`] said; otherwise its step stands
    /// (ADR 0037).
    pub fn harness_suspect(&self) -> bool {
        self.unstarted >= UNSTARTED_SESSIONS
    }

    /// The note the sessions after an engine out-of-memory get, when they
    /// can move heavy work into a job (ADR 0010).
    pub fn memory_note(&self) -> Option<&'static str> {
        self.out_of_memory.then_some(OUT_OF_MEMORY)
    }

    /// Decides what follows a session of `role` that ended with `metrics`,
    /// and counts it.
    pub fn next(&mut self, metrics: &SessionMetrics, role: Role, params: &RunParams) -> Step {
        self.trail.extend(&metrics.trail);
        // A usage limit is all that stopped the session: its agent reached
        // its backend, and nothing else it did is judged. The rerun gets the
        // prompt the limited session had, less a refusal note; its trail
        // joins the digest of any continuation.
        if let Some(limit) = metrics.usage_limit {
            self.unstarted = 0;
            self.note = std::mem::take(&mut self.note).without_refusal();
            return Step::Quota(limit);
        }
        self.unstarted = if metrics.exit_before_engine().is_some() {
            self.unstarted + 1
        } else {
            0
        };
        if let Some(kind) = continuation(metrics, role)
            && self.continued < params.context_continuations
        {
            return self.continue_with(kind);
        }
        self.note = std::mem::take(&mut self.note).without_refusal();
        if !metrics.engine_failed() {
            return Step::Done;
        }
        self.after_failure(metrics, role, params)
    }

    /// What follows a session of `role` that failed with `metrics`.
    fn after_failure(&mut self, metrics: &SessionMetrics, role: Role, params: &RunParams) -> Step {
        if metrics.prompt_refused() {
            return Step::PromptRefused;
        }
        // A prompt larger than the engine's current memory allows fails the same way
        // after any wait. If the reported maximum is still usable, lower the budget and
        // rerun after a pause; a tiny maximum means something else holds it, so back off.
        // Another endpoint's maximum says nothing of the engine's memory:
        // its session is rerun as after any of its errors.
        match metrics.capacity_limit() {
            Some(limit) if limit >= params.context_floor && self.server == Server::Engine => {
                self.lower_cap(limit, params)
            }
            _ => self.retry(metrics, role, params),
        }
    }

    fn continue_with(&mut self, kind: Continuation) -> Step {
        self.continued += 1;
        self.note = std::mem::take(&mut self.note).after(&kind);
        Step::Continue {
            kind,
            count: self.continued,
        }
    }

    fn lower_cap(&mut self, limit: u64, params: &RunParams) -> Step {
        if self.capacity >= params.capacity_retries {
            return Step::GiveUp(GiveUp::Capacity);
        }
        self.capacity += 1;
        Step::LowerCap {
            limit,
            count: self.capacity,
        }
    }

    fn retry(&mut self, metrics: &SessionMetrics, role: Role, params: &RunParams) -> Step {
        let retry = self.retry;
        let cause = failure_cause(metrics, self.server);
        if retry >= params.engine_retries {
            return Step::GiveUp(GiveUp::Failures {
                sessions: retry + 1,
                cause,
            });
        }
        self.retry += 1;
        // Only a builder can declare a job, and only while jobs are on.
        self.out_of_memory |=
            cause == FailureCause::OutOfMemory && role == Role::Builder && params.jobs_on();
        Step::Retry { retry, cause }
    }
}

/// Who ended a session the engine failed, or the other `server` of its
/// role. An unmetered agent is its own harness: whatever ended its
/// session, it did. What the engine said comes first: fx exits
/// after an engine error, and that exit is its consequence, not its cause.
/// The session's log line ranks an abort reason higher (`outcome` in
/// session/record.rs): it says why the session stopped, this says why it
/// is rerun.
fn failure_cause(metrics: &SessionMetrics, server: Server) -> FailureCause {
    let engine_said =
        metrics.harness_exit.is_none() || metrics.last_stop_reason == Some(StopReason::Error);
    match server {
        Server::Agent => FailureCause::Agent,
        _ if !metrics.engine_out_of_memory && !engine_said => FailureCause::Harness,
        Server::Endpoint => FailureCause::Endpoint,
        Server::Engine if metrics.engine_out_of_memory => FailureCause::OutOfMemory,
        Server::Engine => FailureCause::Engine,
    }
}

impl Note {
    /// The note after a continuation of `kind`. A context stop keeps an
    /// image note: the refused image is still in the work.
    fn after(self, kind: &Continuation) -> Self {
        match kind {
            Continuation::Context => match self {
                Self::Turns => Self::Plain,
                kept => kept,
            },
            Continuation::Image(refusal) => Self::Image(refusal.clone()),
            Continuation::Refused(refusal) => Self::Refused(refusal.clone()),
            Continuation::Turns => Self::Turns,
        }
    }

    /// The note once a session ends without a continuation: a refusal
    /// note is dropped, a turn note stays for the rerun of the same session.
    fn without_refusal(self) -> Self {
        match self {
            Self::Image(_) | Self::Refused(_) => Self::Plain,
            kept => kept,
        }
    }
}

/// The continuation a session's stop calls for, before the budget for them
/// is checked. A session that edits files and ran out of turns was working,
/// not looping (the loop, repeat and idle rules stop those first): its
/// changes are kept, like a context stop, and a fresh session finishes them
/// instead of the attempt counting as failed.
fn continuation(metrics: &SessionMetrics, role: Role) -> Option<Continuation> {
    if metrics.context_stopped() {
        return Some(Continuation::Context);
    }
    if let Some(refusal) = &metrics.image_refusal {
        return Some(Continuation::Image(refusal.clone()));
    }
    if let Some(refusal) = &metrics.request_refusal {
        return Some(Continuation::Refused(refusal.clone()));
    }
    (metrics.turns_stopped() && role.edits_code()).then_some(Continuation::Turns)
}

#[cfg(test)]
mod digest_tests;

#[cfg(test)]
mod tests;
