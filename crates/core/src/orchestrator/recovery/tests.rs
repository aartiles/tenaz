use super::*;
use crate::ledger::HarnessKind;
use crate::session::StopReason;

/// Each budget differs, so a test fails if one is read for another.
const REFUSAL: &str = "at most 1 images";

pub(super) fn params() -> RunParams {
    RunParams {
        context_continuations: 2,
        capacity_retries: 1,
        engine_retries: 3,
        context_floor: 1000,
        ..RunParams::default()
    }
}

fn settled() -> SessionMetrics {
    SessionMetrics {
        settled: true,
        exit_code: Some(0),
        ..SessionMetrics::default()
    }
}

fn aborted(reason: &str) -> SessionMetrics {
    SessionMetrics {
        abort_reason: Some(reason.to_owned()),
        ..SessionMetrics::default()
    }
}

pub(super) fn context_stop() -> SessionMetrics {
    aborted("context budget exceeded: 9000 > 8000")
}

pub(super) fn turns_stop() -> SessionMetrics {
    aborted("turn budget exceeded: 45 > 30")
}

pub(super) fn engine_error() -> SessionMetrics {
    SessionMetrics {
        last_stop_reason: Some(StopReason::Error),
        ..SessionMetrics::default()
    }
}

/// The watchdog records a refusal only from an engine error.
fn image_refused() -> SessionMetrics {
    SessionMetrics {
        image_refusal: Some(REFUSAL.to_owned()),
        ..engine_error()
    }
}

fn overflow(limits: &[u64]) -> SessionMetrics {
    SessionMetrics {
        capacity_limits: limits.to_vec(),
        ..engine_error()
    }
}

fn harness_ended() -> SessionMetrics {
    SessionMetrics {
        harness_exit: Some("the harness ended".to_owned()),
        ..SessionMetrics::default()
    }
}

fn continued(kind: Continuation, count: u32) -> Step {
    Step::Continue { kind, count }
}

fn image_note() -> String {
    refusal_continuation(Refused::Image, REFUSAL)
}

fn image() -> Continuation {
    Continuation::Image(REFUSAL.to_owned())
}

fn retry(retry: u32, cause: FailureCause) -> Step {
    Step::Retry { retry, cause }
}

fn engine_retry(retry: u32) -> Step {
    Step::Retry {
        retry,
        cause: FailureCause::Engine,
    }
}

fn lower_cap(limit: u64) -> Step {
    Step::LowerCap { limit, count: 1 }
}

/// Runs `sessions` through one recovery and returns the steps.
pub(super) fn steps(role: Role, sessions: &[SessionMetrics]) -> (Recovery, Vec<Step>) {
    steps_with(&params(), role, sessions)
}

/// [`steps`] with `params`.
fn steps_with(
    params: &RunParams,
    role: Role,
    sessions: &[SessionMetrics],
) -> (Recovery, Vec<Step>) {
    played(Recovery::default(), params, role, sessions)
}

/// Runs `sessions` through `recovery` and returns it with the steps.
fn played(
    mut recovery: Recovery,
    params: &RunParams,
    role: Role,
    sessions: &[SessionMetrics],
) -> (Recovery, Vec<Step>) {
    let steps = sessions
        .iter()
        .map(|m| recovery.next(m, role, params))
        .collect();
    (recovery, steps)
}

#[test]
fn a_settled_session_is_done() {
    let (_, steps) = steps(Role::Builder, &[settled()]);
    assert_eq!(steps, [Step::Done]);
}

#[test]
fn a_continuation_carries_a_note_and_an_engine_retry_does_not() {
    let (retried, _) = steps(Role::Builder, &[engine_error()]);
    assert!(!retried.carries_note());
    let (continued, _) = steps(Role::Builder, &[context_stop()]);
    assert!(continued.carries_note());
}

#[test]
fn a_resumed_session_keeps_its_note_through_its_reruns() {
    let mut recovery = Recovery::resuming(true, ServedBy::Engine);
    assert!(recovery.carries_note());
    assert_eq!(recovery.note(), CONTINUATION);
    let step = recovery.next(&engine_error(), Role::Builder, &params());
    assert!(matches!(step, Step::Retry { .. }), "{step:?}");
    assert!(recovery.carries_note());
    assert_eq!(recovery.note(), CONTINUATION);
}

#[test]
fn context_stops_continue_until_the_budget_for_them_is_spent() {
    let (_, steps) = steps(
        Role::Reviewer,
        &[context_stop(), context_stop(), context_stop()],
    );
    assert_eq!(
        steps,
        [
            continued(Continuation::Context, 1),
            continued(Continuation::Context, 2),
            Step::Done
        ]
    );
}

#[test]
fn the_three_kinds_of_continuation_share_one_budget() {
    let (_, steps) = steps(
        Role::Builder,
        &[image_refused(), context_stop(), turns_stop()],
    );
    assert_eq!(
        steps,
        [
            continued(image(), 1),
            continued(Continuation::Context, 2),
            Step::Done
        ]
    );
}

const REFUSED: &str = "400: video could not be decoded";

fn request_refused() -> SessionMetrics {
    SessionMetrics {
        request_refusal: Some(REFUSED.to_owned()),
        ..engine_error()
    }
}

/// Past the continuation budget a refused request is retried as an
/// engine error, as before.
#[test]
fn a_refused_request_past_the_budget_is_retried_as_an_engine_error() {
    let budget = params().context_continuations as usize;
    let (_, steps) = steps(Role::Builder, &vec![request_refused(); budget + 1]);
    assert_eq!(steps.last(), Some(&engine_retry(0)));
}

/// A refused image or request is not retried as it was: a fresh
/// session goes on, told what was refused.
#[test]
fn a_refusal_continues_with_the_refusal_in_the_note() {
    let request = Continuation::Refused(REFUSED.to_owned());
    let cases = [
        (image_refused(), image(), Refused::Image, REFUSAL),
        (request_refused(), request, Refused::Request, REFUSED),
    ];
    for (metrics, continuation, refused, refusal) in cases {
        let (recovery, steps) = steps(Role::Builder, &[metrics]);
        assert_eq!(steps, [continued(continuation, 1)], "{refused:?}");
        assert_eq!(
            recovery.note(),
            refusal_continuation(refused, refusal),
            "{refused:?}"
        );
    }
}

#[test]
fn an_image_refusal_after_the_budget_is_retried_without_the_image_note() {
    let (recovery, steps) = steps(
        Role::Builder,
        &[context_stop(), image_refused(), image_refused()],
    );
    assert_eq!(
        steps,
        [
            continued(Continuation::Context, 1),
            continued(image(), 2),
            engine_retry(0)
        ]
    );
    assert_eq!(recovery.note(), CONTINUATION);
}

#[test]
fn a_context_stop_wins_over_an_image_refusal() {
    let both = SessionMetrics {
        image_refusal: Some(REFUSAL.to_owned()),
        ..context_stop()
    };
    let (recovery, steps) = steps(Role::Builder, &[both]);
    assert_eq!(steps, [continued(Continuation::Context, 1)]);
    assert_eq!(recovery.note(), CONTINUATION);
}

#[test]
fn a_context_stop_keeps_the_image_note() {
    let (recovery, steps) = steps(Role::Builder, &[image_refused(), context_stop()]);
    assert_eq!(
        steps,
        [continued(image(), 1), continued(Continuation::Context, 2)]
    );
    assert_eq!(recovery.note(), image_note());
}

#[test]
fn a_retried_session_drops_the_image_note() {
    let (recovery, steps) = steps(Role::Builder, &[image_refused(), engine_error()]);
    assert_eq!(steps, [continued(image(), 1), engine_retry(0)]);
    assert_eq!(recovery.note(), CONTINUATION);
}

#[test]
fn a_turn_stop_continues_for_a_role_that_edits_code() {
    let (recovery, steps) = steps(Role::Builder, &[turns_stop()]);
    assert_eq!(steps, [continued(Continuation::Turns, 1)]);
    assert_eq!(recovery.note(), TURN_CONTINUATION);
}

#[test]
fn a_turn_stop_is_the_result_for_a_role_that_does_not_edit_code() {
    let (_, steps) = steps(Role::Reviewer, &[turns_stop()]);
    assert_eq!(steps, [Step::Done]);
}

#[test]
fn a_turn_stop_after_the_budget_is_the_result() {
    let (_, steps) = steps(Role::Builder, &[turns_stop(), turns_stop(), turns_stop()]);
    assert_eq!(
        steps,
        [
            continued(Continuation::Turns, 1),
            continued(Continuation::Turns, 2),
            Step::Done
        ]
    );
}

#[test]
fn a_turn_stop_replaces_the_image_note() {
    let (recovery, steps) = steps(Role::Builder, &[image_refused(), turns_stop()]);
    assert_eq!(
        steps,
        [continued(image(), 1), continued(Continuation::Turns, 2)]
    );
    assert_eq!(recovery.note(), TURN_CONTINUATION);
}

#[test]
fn an_image_refusal_replaces_the_turn_note() {
    let (recovery, steps) = steps(Role::Builder, &[turns_stop(), image_refused()]);
    assert_eq!(
        steps,
        [continued(Continuation::Turns, 1), continued(image(), 2)]
    );
    assert_eq!(recovery.note(), image_note());
}

#[test]
fn the_turn_note_survives_an_engine_retry() {
    let (recovery, steps) = steps(Role::Builder, &[turns_stop(), engine_error()]);
    assert_eq!(steps, [continued(Continuation::Turns, 1), engine_retry(0)]);
    assert_eq!(recovery.note(), TURN_CONTINUATION);
}

#[test]
fn a_context_stop_replaces_the_turn_note() {
    let (recovery, steps) = steps(Role::Builder, &[turns_stop(), context_stop()]);
    assert_eq!(
        steps,
        [
            continued(Continuation::Turns, 1),
            continued(Continuation::Context, 2)
        ]
    );
    assert_eq!(recovery.note(), CONTINUATION);
}

#[test]
fn engine_errors_retry_counting_up_then_give_up() {
    let (_, steps) = steps(Role::Builder, &vec![engine_error(); 4]);
    assert_eq!(
        steps,
        [
            engine_retry(0),
            engine_retry(1),
            engine_retry(2),
            Step::GiveUp(GiveUp::Failures {
                sessions: 4,
                cause: FailureCause::Engine
            })
        ]
    );
}

/// The session's `harness_exit` after `engine`: fx exits once the engine
/// fails a request.
fn after_harness_exit(engine: SessionMetrics) -> SessionMetrics {
    SessionMetrics {
        harness_exit: Some("the agent connection ended: ProviderError".to_owned()),
        ..engine
    }
}

/// The engine's error names the cause, not the exit that followed it.
#[test]
fn an_engine_error_before_the_harness_exit_is_the_cause() {
    let (_, steps) = steps(Role::Builder, &[after_harness_exit(engine_error())]);
    assert_eq!(steps, [engine_retry(0)]);
}

#[test]
fn an_engine_out_of_memory_before_the_harness_exit_is_named() {
    let out_of_memory = SessionMetrics {
        engine_out_of_memory: true,
        ..engine_error()
    };
    let (_, steps) = steps(Role::Builder, &[after_harness_exit(out_of_memory)]);
    assert_eq!(steps, [retry(0, FailureCause::OutOfMemory)]);
}

/// fx refused a reviewer prompt seven times in the Digger 3D run of
/// 2026-10-29: the first refusal stops the reruns.
#[test]
fn a_prompt_the_harness_refused_is_not_rerun() {
    let refused = SessionMetrics {
        harness_exit: Some(crate::testing::fx_context_exceeded_exit()),
        exit_code: Some(1),
        ..SessionMetrics::default()
    };
    let (_, alone) = steps(Role::Reviewer, std::slice::from_ref(&refused));
    assert_eq!(alone, [Step::PromptRefused]);
    // Ahead of a capacity limit the engine may also have named.
    let with_limit = SessionMetrics {
        capacity_limits: vec![61_488],
        ..refused
    };
    let (_, limited) = steps(Role::Reviewer, &[with_limit]);
    assert_eq!(limited, [Step::PromptRefused]);
}

/// After a reply the prompt fitted: fx failed on what came later, and
/// the session is rerun as any harness exit.
#[test]
fn a_context_exceeded_after_a_reply_is_rerun() {
    let after_a_reply = SessionMetrics {
        harness_exit: Some(crate::testing::fx_context_exceeded_exit()),
        exit_code: Some(1),
        assistant: vec![crate::session::AssistantTurn {
            stop_reason: StopReason::ToolUse,
            usage: crate::session::Usage::default(),
            thinking: 0,
        }],
        last_stop_reason: Some(StopReason::ToolUse),
        ..SessionMetrics::default()
    };
    let (_, steps) = steps(Role::Builder, &[after_a_reply]);
    assert_eq!(steps, [retry(0, FailureCause::Harness)]);
}

/// The cause is the last session's, whatever came before it.
#[test]
fn giving_up_names_the_last_cause() {
    let last_cause = |sessions: &[SessionMetrics]| match steps(Role::Reviewer, sessions).1.last() {
        Some(Step::GiveUp(GiveUp::Failures { cause, .. })) => Some(*cause),
        _ => None,
    };
    let memory_then_engine = [
        out_of_memory(),
        out_of_memory(),
        out_of_memory(),
        engine_error(),
    ];
    assert_eq!(last_cause(&memory_then_engine), Some(FailureCause::Engine));
    let engine_then_memory = [
        engine_error(),
        engine_error(),
        engine_error(),
        out_of_memory(),
    ];
    assert_eq!(
        last_cause(&engine_then_memory),
        Some(FailureCause::OutOfMemory)
    );
}

fn out_of_memory() -> SessionMetrics {
    SessionMetrics {
        engine_out_of_memory: true,
        ..engine_error()
    }
}

/// In the Lotion Pump run the engine ran out of memory beside a render
/// the builder left in the background. Its rerun is told to declare a
/// job instead.
#[test]
fn a_builder_rerun_after_an_out_of_memory_is_told_to_declare_a_job() {
    let (builder, _) = steps(Role::Builder, &[out_of_memory()]);
    assert_eq!(builder.memory_note(), Some(OUT_OF_MEMORY));
}

/// The note stays for the rest of the loop: a continuation of the rerun
/// gets it beside its own note, as the heavy work is still to do.
#[test]
fn the_memory_note_stays_beside_a_later_continuation() {
    let (builder, _) = steps(Role::Builder, &[out_of_memory(), context_stop()]);
    assert_eq!(builder.memory_note(), Some(OUT_OF_MEMORY));
    assert_eq!(builder.note(), CONTINUATION);
}

/// Only a builder can declare a job.
#[test]
fn a_reviewer_rerun_after_an_out_of_memory_is_told_nothing() {
    let (reviewer, _) = steps(Role::Reviewer, &[out_of_memory()]);
    assert_eq!(reviewer.memory_note(), None);
}

#[test]
fn a_builder_rerun_after_another_engine_error_is_told_nothing() {
    let (builder, _) = steps(Role::Builder, &[engine_error()]);
    assert_eq!(builder.memory_note(), None);
}

/// With `jobMinutes=0` a job would not run, so none is asked for.
#[test]
fn with_jobs_off_a_builder_rerun_is_told_nothing() {
    let off = RunParams {
        job_minutes: 0,
        ..params()
    };
    let (builder, steps) = steps_with(&off, Role::Builder, &[out_of_memory()]);
    assert_eq!(steps, [retry(0, FailureCause::OutOfMemory)]);
    assert_eq!(builder.memory_note(), None);
}

/// `cause` in the journal is read by scripts: an out-of-memory rerun
/// keeps the value they count engine reruns by.
#[test]
fn an_out_of_memory_rerun_is_journaled_as_engine() {
    assert_eq!(FailureCause::OutOfMemory.as_str(), "engine");
}

#[test]
fn harness_and_engine_failures_share_the_retry_budget() {
    let (_, steps) = steps(Role::Builder, &[harness_ended(), engine_error()]);
    assert_eq!(steps, [retry(0, FailureCause::Harness), engine_retry(1)]);
}

/// Whether the harness is suspect after each of `sessions`, with
/// `params`.
fn suspects(params: &RunParams, sessions: &[SessionMetrics]) -> Vec<bool> {
    let mut recovery = Recovery::default();
    sessions
        .iter()
        .map(|m| {
            recovery.next(m, Role::Builder, params);
            recovery.harness_suspect()
        })
        .collect()
}

/// A harness that ends before it reaches the engine twice in a row is
/// suspect, whatever the engine retries left: with none left the step
/// gives up, but the runner asks about the harness first.
#[test]
fn a_harness_that_twice_never_reaches_the_engine_is_suspect() {
    let twice = [harness_ended(), harness_ended()];
    assert_eq!(suspects(&params(), &twice), [false, true]);
    let no_retries = RunParams {
        engine_retries: 1,
        ..params()
    };
    assert_eq!(suspects(&no_retries, &twice), [false, true]);
    let (_, gave_up) = steps_with(&no_retries, Role::Builder, &twice);
    assert!(
        matches!(gave_up[1], Step::GiveUp(GiveUp::Failures { .. })),
        "{gave_up:?}"
    );
}

/// A session that reached the engine starts the count again, an engine
/// error or an overflow alike.
#[test]
fn a_session_that_reaches_the_engine_clears_the_suspicion() {
    for between in [engine_error(), overflow(&[4000])] {
        let sessions = [harness_ended(), between, harness_ended()];
        assert_eq!(suspects(&params(), &sessions), [false, false, false]);
    }
}

/// A harness that died after its turn started had asked the engine:
/// it is rerun as before, however often, and never suspect.
#[test]
fn a_harness_that_dies_in_a_started_turn_is_not_suspect() {
    let in_turn = SessionMetrics {
        turn_started: true,
        ..harness_ended()
    };
    let sessions = [in_turn.clone(), in_turn];
    assert_eq!(suspects(&params(), &sessions), [false, false]);
    let (_, reruns) = steps(Role::Builder, &sessions);
    assert_eq!(
        reruns,
        [
            retry(0, FailureCause::Harness),
            retry(1, FailureCause::Harness)
        ]
    );
}

#[test]
fn a_usable_capacity_limit_lowers_the_cap_then_gives_up() {
    let (_, steps) = steps(Role::Builder, &[overflow(&[4000]), overflow(&[4000])]);
    assert_eq!(steps, [lower_cap(4000), Step::GiveUp(GiveUp::Capacity)]);
}

/// Sushi's refusal of an output limit is also memory run out: the
/// room it names comes first, and the rerun is not told to declare
/// a job. Pins the order of the two; the watchdog test
/// `an_output_limit_refusal_records_the_prompt_s_room` reads both from
/// the recorded message.
#[test]
fn a_capacity_limit_outranks_an_out_of_memory() {
    let refused = SessionMetrics {
        engine_out_of_memory: true,
        ..overflow(&[83_456])
    };
    let (recovery, steps) = steps(Role::Builder, &[refused]);
    assert_eq!(steps, [lower_cap(83_456)]);
    assert_eq!(recovery.memory_note(), None);
}

#[test]
fn the_smallest_limit_the_engine_named_is_lowered_to() {
    let (_, steps) = steps(Role::Builder, &[overflow(&[6000, 4000])]);
    assert_eq!(steps, [lower_cap(4000)]);
}

#[test]
fn a_limit_at_the_floor_is_still_usable() {
    let (_, steps) = steps(Role::Builder, &[overflow(&[1000])]);
    assert_eq!(steps, [lower_cap(1000)]);
}

#[test]
fn a_limit_below_the_floor_backs_off_like_an_engine_error() {
    let (_, steps) = steps(Role::Builder, &[overflow(&[999])]);
    assert_eq!(steps, [engine_retry(0)]);
}

#[test]
fn a_retry_leaves_the_capacity_budget_whole() {
    let (_, steps) = steps(Role::Builder, &[engine_error(), overflow(&[4000])]);
    assert_eq!(steps, [engine_retry(0), lower_cap(4000)]);
}

#[test]
fn a_lowered_cap_leaves_the_retry_budget_whole() {
    let (_, steps) = steps(Role::Builder, &[overflow(&[4000]), engine_error()]);
    assert_eq!(steps, [lower_cap(4000), engine_retry(0)]);
}

#[test]
fn engine_failures_leave_the_continuation_budget_whole() {
    let (_, steps) = steps(
        Role::Builder,
        &[
            overflow(&[4000]),
            engine_error(),
            context_stop(),
            context_stop(),
        ],
    );
    assert_eq!(
        steps,
        [
            lower_cap(4000),
            engine_retry(0),
            continued(Continuation::Context, 1),
            continued(Continuation::Context, 2)
        ]
    );
}

/// Runs `sessions` of a role another endpoint serves through one
/// recovery, and returns the steps.
fn steps_on_endpoint(role: Role, sessions: &[SessionMetrics]) -> (Recovery, Vec<Step>) {
    played(
        Recovery::resuming(false, ServedBy::Endpoint("cloud")),
        &params(),
        role,
        sessions,
    )
}

fn endpoint_retry(count: u32) -> Step {
    retry(count, FailureCause::Endpoint)
}

/// Another endpoint that says its context is too long says nothing of
/// the engine's memory: the session is rerun as after any of its
/// errors, and the run's cap is not lowered (ADR 0049).
#[test]
fn an_endpoint_s_context_too_long_lowers_no_cap() {
    let (_, steps) = steps_on_endpoint(Role::Reviewer, &[overflow(&[60_000])]);
    assert_eq!(steps, [endpoint_retry(0)]);
}

/// An endpoint out of memory is the endpoint's error: no builder after
/// it is told to move heavy work into a job, which runs beside the
/// engine, not the endpoint.
#[test]
fn an_endpoint_out_of_memory_is_its_error_and_asks_for_no_job() {
    let (builder, steps) = steps_on_endpoint(Role::Builder, &[out_of_memory()]);
    assert_eq!(steps, [endpoint_retry(0)]);
    assert_eq!(builder.memory_note(), None);
}

/// An endpoint's errors are retried as an engine's are, then given up
/// on as the endpoint's.
#[test]
fn endpoint_errors_retry_counting_up_then_give_up() {
    let (_, steps) = steps_on_endpoint(Role::Reviewer, &vec![engine_error(); 4]);
    let give_up = Step::GiveUp(GiveUp::Failures {
        sessions: 4,
        cause: FailureCause::Endpoint,
    });
    assert_eq!(
        steps,
        [
            endpoint_retry(0),
            endpoint_retry(1),
            endpoint_retry(2),
            give_up
        ]
    );
}

/// A harness that ended on its own is still the harness, whatever
/// serves its role, up to the run giving up on it.
#[test]
fn a_harness_that_ends_is_the_harness_on_an_endpoint_too() {
    let (_, steps) = steps_on_endpoint(Role::Reviewer, &vec![harness_ended(); 4]);
    let harness = FailureCause::Harness;
    let give_up = Step::GiveUp(GiveUp::Failures {
        sessions: 4,
        cause: harness,
    });
    assert_eq!(
        steps,
        [
            retry(0, harness),
            retry(1, harness),
            retry(2, harness),
            give_up
        ]
    );
}

/// Retries count every failure of the session in a row, whatever ended
/// each: endpoint errors then a harness exit give up on the last cause,
/// and the session's error names its endpoint (`give_up` in session.rs).
#[test]
fn mixed_failures_on_an_endpoint_share_their_retries() {
    let mut sessions = vec![engine_error(); 3];
    sessions.push(harness_ended());
    let (_, steps) = steps_on_endpoint(Role::Reviewer, &sessions);
    let give_up = Step::GiveUp(GiveUp::Failures {
        sessions: 4,
        cause: FailureCause::Harness,
    });
    assert_eq!(
        steps,
        [
            endpoint_retry(0),
            endpoint_retry(1),
            endpoint_retry(2),
            give_up
        ]
    );
}

/// An unmetered agent is its own harness and what serves its role
/// (ADR 0054): whatever ended its session, an error, an overflow or an
/// exit, is the agent's, lowers no cap and asks for no job.
#[test]
fn an_agent_s_failures_are_the_agent_s() {
    let agent = |sessions: &[SessionMetrics]| {
        played(
            Recovery::resuming(false, ServedBy::Agent(HarnessKind::OpenCode)),
            &params(),
            Role::Reviewer,
            sessions,
        )
        .1
    };
    let cause = FailureCause::Agent;
    assert_eq!(agent(&[overflow(&[60_000])]), [retry(0, cause)]);
    assert_eq!(agent(&[out_of_memory()]), [retry(0, cause)]);
    assert_eq!(
        agent(&[
            engine_error(),
            harness_ended(),
            engine_error(),
            harness_ended()
        ]),
        [
            retry(0, cause),
            retry(1, cause),
            retry(2, cause),
            Step::GiveUp(GiveUp::Failures { sessions: 4, cause })
        ]
    );
    assert_eq!(cause.as_str(), "agent");
}

/// A session stopped at its agent's usage limit, after it had also run
/// out of context and seen an engine error, as an agent may report both.
fn quota_reached(limit: UsageLimit) -> SessionMetrics {
    SessionMetrics {
        usage_limit: Some(limit),
        ..context_stop()
    }
}

/// A usage limit is all that is judged of the session: no continuation,
/// no retry, and no count of either is spent (ADR 0054).
#[test]
fn a_usage_limit_is_waited_for_and_counts_nothing() {
    let limit = UsageLimit::default();
    let (_, steps) = steps(
        Role::Builder,
        &[
            quota_reached(limit),
            quota_reached(limit),
            context_stop(),
            engine_error(),
        ],
    );
    assert_eq!(
        steps,
        [
            Step::Quota(limit),
            Step::Quota(limit),
            continued(Continuation::Context, 1),
            engine_retry(0)
        ]
    );
}

/// A usage limit after a session that never reached its backend clears
/// the count of such sessions: the agent reached it this time.
#[test]
fn a_usage_limit_clears_the_sessions_that_never_started() {
    let ended = SessionMetrics {
        harness_exit: Some("exit 1".to_owned()),
        ..SessionMetrics::default()
    };
    let (recovery, _) = steps(
        Role::Builder,
        &[ended.clone(), quota_reached(UsageLimit::default()), ended],
    );
    assert!(!recovery.harness_suspect());
}

/// The session rerun after a usage limit is not told of a refusal the
/// session before it met: it starts again from the same place.
#[test]
fn a_usage_limit_drops_the_refusal_note() {
    let limit = UsageLimit::default();
    let (recovery, steps) = steps(Role::Builder, &[image_refused(), quota_reached(limit)]);
    assert_eq!(steps, [continued(image(), 1), Step::Quota(limit)]);
    assert_eq!(recovery.note(), CONTINUATION);
}
