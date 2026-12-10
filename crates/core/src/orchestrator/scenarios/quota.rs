//! Runs whose reviewer or builder is a subscription agent that reaches
//! its usage limit (ADR 0054): the run waits for the reset the agent
//! gives and reruns the session, counting no failure, whether the limit
//! ends a prompt or refuses `session/new`; it blocks when the agent gives
//! no reset, or when a session's waits would pass `quotaWaitMaxSec`; and
//! a stop during the wait pauses it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{Blocked, deps, fake_project, run, sessions};
use crate::ledger::{HarnessKind, JournalRecord, Phase};
use crate::ports::Clock;
use crate::project::Project;
use crate::quota;
use crate::rfc3339;
use crate::role::Role;
use crate::role_harnesses::RoleHarness;
use crate::testing::{ScriptedHarness, ScriptedQuota, VirtualClock};

/// When the agent's window resets in the scenarios that wait for it.
const RESETS_IN: time::Duration = time::Duration::hours(1);

/// How long into the wait for the reset the stop comes.
const STOP_AFTER: Duration = Duration::from_secs(600);

/// The virtual clock, except that `STOP_AFTER` into the first sleep
/// longer than that, the wait for the reset, a stop comes, as Ctrl-C
/// would.
struct StopDuringWait {
    clock: Arc<VirtualClock>,
    stop: CancellationToken,
    armed: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl Clock for StopDuringWait {
    fn now(&self) -> time::OffsetDateTime {
        self.clock.now()
    }

    fn monotonic_ms(&self) -> u64 {
        self.clock.monotonic_ms()
    }

    async fn sleep(&self, duration: Duration) {
        // Once: a later long sleep must not bring a second stop.
        if duration > STOP_AFTER && !self.armed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let stop = self.stop.clone();
            tokio::spawn(async move {
                tokio::time::sleep(STOP_AFTER).await;
                stop.cancel();
            });
        }
        self.clock.sleep(duration).await;
    }
}

/// Which sessions of T001 report the agent's usage limit, when it resets
/// after the run starts if they say, and whether `session/new` refuses
/// it.
#[derive(Clone, Copy)]
struct Limit {
    role: Role,
    times: u32,
    resets_in: Option<time::Duration>,
    at_open: bool,
}

impl Limit {
    /// The first T001 review reports a limit that resets after `resets_in`.
    fn review(resets_in: Option<time::Duration>) -> Self {
        Self {
            role: Role::Reviewer,
            times: 1,
            resets_in,
            at_open: false,
        }
    }
}

/// A run of the fake goal with `overrides`, whose `limit.role` is an
/// unmetered agent in `OpenCode` that reports `limit`; `stop` pauses the
/// run during its wait. The project, kept with its directory, and the
/// clock.
async fn run_with_quota(
    overrides: &[&str],
    limit: Limit,
    stop: Option<CancellationToken>,
) -> (tempfile::TempDir, Project, Arc<VirtualClock>) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = fake_project(work.path(), overrides);
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.role_harnesses.insert(
        limit.role,
        RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1.2.0".into(),
            metered: false,
        },
    );
    project.save_ledger(&ledger).unwrap();
    let clock = Arc::new(VirtualClock::new());
    let started = clock.now();
    let scripted = ScriptedHarness {
        quota: Some(ScriptedQuota {
            role: limit.role,
            task: "T001".into(),
            times: limit.times,
            resets_at: limit.resets_in.map(|after| started + after),
            at_open: limit.at_open,
        }),
        ..ScriptedHarness::default()
    };
    let run_clock: Arc<dyn Clock> = match &stop {
        Some(stop) => Arc::new(StopDuringWait {
            clock: clock.clone(),
            stop: stop.clone(),
            armed: std::sync::atomic::AtomicBool::new(false),
        }),
        None => clock.clone(),
    };
    let deps = deps(&project, vcs, Arc::new(scripted), run_clock);
    run(&project, deps, stop.unwrap_or_default()).await;
    (work, project, clock)
}

/// T001's attempts, as its card says.
fn t001_attempts(project: &Project) -> u32 {
    let backlog = project.load_backlog().backlog;
    backlog
        .cards()
        .find(|card| card.id.to_string() == "T001")
        .map(|card| card.attempts)
        .unwrap()
}

/// The run's `quota-wait` records, as a script reads them.
fn quota_waits(project: &Project) -> Vec<serde_json::Value> {
    let journal = std::fs::read_to_string(project.root().join(".tenaz/journal.jsonl")).unwrap();
    journal
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| entry["type"] == "quota-wait")
        .collect()
}

/// When the session of `role` that started second for T001 started: its
/// journal time, less how long it ran.
fn second_start(project: &Project, role: Role) -> time::OffsetDateTime {
    let (at, ran) = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Session(s) if s.role == role && s.task.is_some() => {
                Some((e.at, s.duration_ms))
            }
            _ => None,
        })
        .nth(1)
        .expect("a second session");
    rfc3339::parse(&at).unwrap() - Duration::from_millis(ran)
}

/// Checks a run whose `role` waited once for a reset `RESETS_IN` after
/// it started, then reran the session after the wait and finished: no
/// failure counted, no attempt charged, no continuation.
fn assert_waited_out(project: &Project, role: Role) {
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    let waits = quota_waits(project);
    assert_eq!(waits.len(), 1, "{waits:?}");
    let wait = &waits[0];
    assert_eq!(wait["role"], role.to_string());
    assert_eq!(wait["harness"], "opencode");
    assert!(
        wait["label"]
            .as_str()
            .unwrap()
            .contains(&format!("-{role}-")),
        "{wait}"
    );
    let resets_at = wait["resets_at"].as_str().unwrap();
    assert!(resets_at.ends_with('Z'), "{wait}");
    let wait_s = wait["wait_s"].as_u64().unwrap();
    let longest = u64::try_from(RESETS_IN.whole_seconds()).unwrap() + quota::RESET_MARGIN_SEC;
    assert!(
        (quota::RESET_MARGIN_SEC..=longest).contains(&wait_s),
        "{wait_s}"
    );
    // The rerun starts once the wait, which ends past the reset, is over.
    let waited_from = rfc3339::parse(wait["at"].as_str().unwrap()).unwrap();
    let rerun = second_start(project, role);
    // The journal writes times to the millisecond, the reset to the
    // nanosecond.
    let margin = Duration::from_millis(quota::RESET_MARGIN_SEC * 1000 - 1);
    assert!(
        rerun >= rfc3339::parse(resets_at).unwrap() + margin,
        "{rerun}"
    );
    assert!(
        rerun >= waited_from + Duration::from_secs(wait_s),
        "{rerun}"
    );
    let runs: Vec<_> = sessions(project, role).collect();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].attempt, runs[1].attempt);
    assert!(
        project.journal().iter().all(|e| !matches!(
            e.record,
            JournalRecord::EngineRetry { .. } | JournalRecord::ContextContinuation { .. }
        )),
        "a usage limit was counted as a failure or continued"
    );
}

#[tokio::test(start_paused = true)]
async fn a_usage_limit_is_waited_out_and_the_review_rerun() {
    for at_open in [false, true] {
        let limit = Limit {
            at_open,
            ..Limit::review(Some(RESETS_IN))
        };
        let (_work, project, _) = run_with_quota(&[], limit, None).await;
        assert_waited_out(&project, Role::Reviewer);
    }
}

#[tokio::test(start_paused = true)]
async fn a_builder_s_usage_limit_is_waited_out_and_the_build_rerun() {
    for at_open in [false, true] {
        let limit = Limit {
            role: Role::Builder,
            at_open,
            ..Limit::review(Some(RESETS_IN))
        };
        let (_work, project, _) = run_with_quota(&[], limit, None).await;
        assert_waited_out(&project, Role::Builder);
        assert_eq!(t001_attempts(&project), 1, "at_open={at_open}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_usage_limit_with_no_reset_blocks_the_run() {
    let (work, project, _) = run_with_quota(&[], Limit::review(None), None).await;
    assert!(quota_waits(&project).is_empty());
    let blocked = Blocked::read(work, project);
    blocked.assert_reason_has(&[
        "quota exhausted: reviewer on opencode",
        "did not say when it resets",
        "run with --resume",
    ]);
    assert!(!blocked.retried());
    assert_eq!(blocked.sessions(Role::Reviewer), 1);
}

#[tokio::test(start_paused = true)]
async fn a_reset_past_quota_wait_max_sec_blocks_the_run() {
    let (work, project, _) = run_with_quota(
        &["quotaWaitMaxSec=600"],
        Limit::review(Some(RESETS_IN)),
        None,
    )
    .await;
    assert!(quota_waits(&project).is_empty());
    let blocked = Blocked::read(work, project);
    blocked.assert_reason_has(&[
        "quota exhausted: reviewer on opencode",
        "quotaWaitMaxSec (600 s)",
    ]);
    assert!(!blocked.retried());
    assert_eq!(blocked.sessions(Role::Reviewer), 1);
}

#[tokio::test(start_paused = true)]
async fn a_session_s_waits_together_stay_under_quota_wait_max_sec() {
    // A reset that has passed is waited for the margin alone: one such
    // wait fits in a limit just under two, the second does not.
    let limit = Limit {
        times: 2,
        ..Limit::review(Some(time::Duration::ZERO))
    };
    let max = format!("quotaWaitMaxSec={}", 2 * quota::RESET_MARGIN_SEC - 1);
    let (work, project, _) = run_with_quota(&[&max], limit, None).await;
    let waits = quota_waits(&project);
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(waits[0]["wait_s"], quota::RESET_MARGIN_SEC);
    let blocked = Blocked::read(work, project);
    blocked.assert_reason_has(&["quotaWaitMaxSec (119 s)"]);
    assert_eq!(blocked.sessions(Role::Reviewer), 2);
}

#[tokio::test(start_paused = true)]
async fn a_builder_blocked_at_its_usage_limit_keeps_its_attempt() {
    let limit = Limit {
        role: Role::Builder,
        ..Limit::review(None)
    };
    let (work, project, _) = run_with_quota(&[], limit, None).await;
    assert_eq!(t001_attempts(&project), 0);
    let blocked = Blocked::read(work, project);
    blocked.assert_reason_has(&["quota exhausted: builder on opencode"]);
    assert!(!blocked.retried());
}

#[tokio::test(start_paused = true)]
async fn a_stop_during_the_wait_pauses_the_run() {
    let stop = CancellationToken::new();
    let (_work, project, clock) =
        run_with_quota(&[], Limit::review(Some(RESETS_IN)), Some(stop.clone())).await;
    assert!(stop.is_cancelled());
    let ledger = project.load_ledger().unwrap();
    assert!(ledger.paused_at.is_some());
    assert!(ledger.pending_continuation);
    assert_eq!(quota_waits(&project).len(), 1);
    let paused: Vec<_> = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Paused { label, role, .. } => Some((label, role)),
            _ => None,
        })
        .collect();
    assert_eq!(paused.len(), 1, "{paused:?}");
    assert_eq!(paused[0].1, Some(Role::Reviewer));
    // It slept until the stop woke it, well before the reset.
    let slept = clock.monotonic_ms();
    let stop_ms = u64::try_from(STOP_AFTER.as_millis()).unwrap();
    assert!((stop_ms..3_600_000).contains(&slept), "{slept}");
}
