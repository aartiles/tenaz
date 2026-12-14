//! Runs where a role on a subscription agent reaches its usage limit
//! (ADR 0054): the run waits for the reset the agent
//! gives and reruns the session, counting no failure, whether the limit
//! ends a prompt or the harness refuses to open the session with it
//! (`HarnessError::UsageLimit`); it tries the session again every
//! `quota::PROBE_SEC` when the agent gives no reset; it blocks when a
//! session's waits would pass `quotaWaitMaxSec`; and a stop during the
//! wait pauses it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{Blocked, deps, fake_project, resume, run, sessions};
use crate::ledger::{BootstrapStep, HarnessKind, JournalRecord, Phase, SessionRecord};
use crate::orchestrator::Deps;
use crate::ports::{Clock, Harness, HarnessError, HarnessInfo, Session, SessionSpec};
use crate::project::Project;
use crate::quota;
use crate::rfc3339;
use crate::role::Role;
use crate::role_harnesses::RoleHarness;
use crate::session::UsageLimit;
use crate::testing::{ScriptedHarness, ScriptedQuota, SignedIn, SnapshotVcs, VirtualClock};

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

/// Which sessions report the agent's usage limit (those of `role` on
/// `task`, `None` for a role with none), when it resets after the run
/// starts if they say, and whether the harness refuses to open them
/// with it rather than their prompt failing.
#[derive(Clone, Copy)]
struct Limit {
    role: Role,
    task: Option<&'static str>,
    times: u32,
    resets_in: Option<time::Duration>,
    at_open: bool,
}

impl Limit {
    /// The first session of `role` on `task` reports a limit that resets
    /// after `resets_in`.
    fn of(role: Role, task: Option<&'static str>, resets_in: Option<time::Duration>) -> Self {
        Self {
            role,
            task,
            times: 1,
            resets_in,
            at_open: false,
        }
    }

    /// The first T001 review reports a limit that resets after `resets_in`.
    fn review(resets_in: Option<time::Duration>) -> Self {
        Self::of(Role::Reviewer, Some("T001"), resets_in)
    }
}

/// A run of the fake goal with `overrides`, whose `limit.role` is on a
/// subscription agent, Codex, that reports `limit`; `stop` pauses the
/// run during its wait. The project, kept with its directory, and the
/// clock.
async fn run_with_quota(
    overrides: &[&str],
    limit: Limit,
    stop: Option<CancellationToken>,
) -> (tempfile::TempDir, Project, Arc<VirtualClock>) {
    run_with_quota_on(ScriptedHarness::default(), overrides, limit, stop).await
}

/// [`run_with_quota`], with the rest of the script `base`'s.
async fn run_with_quota_on(
    base: ScriptedHarness,
    overrides: &[&str],
    limit: Limit,
    stop: Option<CancellationToken>,
) -> (tempfile::TempDir, Project, Arc<VirtualClock>) {
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = on_codex(work.path(), overrides, limit.role);
    let clock = Arc::new(VirtualClock::new());
    let mut scripted = reporting(base, limit, clock.now());
    let harness: Arc<dyn Harness> = if limit.at_open {
        // The harness refuses the limit at open; the sessions it opens
        // play without it.
        let quota = scripted.quota.take().expect("reporting sets the quota");
        Arc::new(RefusingOpen {
            inner: scripted,
            quota,
            opened: std::sync::atomic::AtomicU32::new(0),
        })
    } else {
        Arc::new(scripted)
    };
    let run_clock: Arc<dyn Clock> = match &stop {
        Some(stop) => Arc::new(StopDuringWait {
            clock: clock.clone(),
            stop: stop.clone(),
            armed: std::sync::atomic::AtomicBool::new(false),
        }),
        None => clock.clone(),
    };
    let deps = deps(&project, vcs, harness, run_clock);
    run(&project, deps, stop.unwrap_or_default()).await;
    (work, project, clock)
}

/// The fake goal in `dir` with `overrides`, whose `role` is on Codex.
fn on_codex(dir: &Path, overrides: &[&str], role: Role) -> (Project, Arc<SnapshotVcs>) {
    let (project, vcs) = fake_project(dir, overrides);
    let mut ledger = project.load_ledger().unwrap();
    ledger.config.role_harnesses.insert(
        role,
        RoleHarness {
            kind: HarnessKind::Codex,
            version: "1.2.0".into(),
        },
    );
    project.save_ledger(&ledger).unwrap();
    (project, vcs)
}

/// `base`'s script, with the sessions `limit` names reporting it to a run
/// that started at `started`.
fn reporting(
    base: ScriptedHarness,
    limit: Limit,
    started: time::OffsetDateTime,
) -> ScriptedHarness {
    ScriptedHarness {
        quota: Some(ScriptedQuota {
            role: limit.role,
            task: limit.task.map(str::to_owned),
            times: limit.times,
            resets_at: limit.resets_in.map(|after| started + after),
        }),
        ..base
    }
}

/// `inner`, except that the sessions `quota` limits are refused at
/// open with the agent's usage limit, as Codex's adapter refuses
/// `session/new` at it.
struct RefusingOpen {
    inner: ScriptedHarness,
    quota: ScriptedQuota,
    /// The sessions of `quota`'s role and task opened so far.
    opened: std::sync::atomic::AtomicU32,
}

#[async_trait]
impl Harness for RefusingOpen {
    fn info(&self) -> HarnessInfo {
        self.inner.info()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        let quota = &self.quota;
        // A session's label ends in its role, then its task if it has one.
        let task = spec
            .label
            .split_once(&format!("-{}-", quota.role))
            .map(|(_, task)| task);
        if spec.role == Some(quota.role) && task == quota.task.as_deref() {
            let nth = self
                .opened
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            if quota.limits(quota.role, task, nth) {
                let limit = UsageLimit {
                    resets_at: quota.resets_at,
                };
                return Err(HarnessError::UsageLimit(limit));
            }
        }
        self.inner.open(spec).await
    }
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

/// The first session journaled after the run's first wait for a reset.
fn session_after_wait(project: &Project) -> Option<SessionRecord> {
    project
        .journal()
        .into_iter()
        .skip_while(|e| !matches!(e.record, JournalRecord::QuotaWait { .. }))
        .find_map(|e| match e.record {
            JournalRecord::Session(s) => Some(s),
            _ => None,
        })
}

/// The sessions `limit` names, with their journal times, in order.
fn limited_sessions(project: &Project, limit: Limit) -> Vec<(String, SessionRecord)> {
    project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Session(s)
                if s.role == limit.role
                    && s.task.as_ref().map(crate::task::TaskId::as_str) == limit.task =>
            {
                Some((e.at, s))
            }
            _ => None,
        })
        .collect()
}

/// Checks a run whose `limit.role` waited once for a reset `RESETS_IN`
/// after it started, then reran the session after the wait and finished:
/// no failure counted, no attempt charged, no continuation. `case` names
/// the run in a failure.
fn assert_waited_out(project: &Project, limit: Limit, case: &str) {
    let role = limit.role;
    assert_eq!(
        project.load_ledger().unwrap().phase,
        Phase::Complete,
        "{case}"
    );
    let waits = quota_waits(project);
    assert_eq!(waits.len(), 1, "{case}: {waits:?}");
    let wait = &waits[0];
    assert_eq!(wait["role"], role.to_string(), "{case}");
    assert_eq!(wait["harness"], "codex", "{case}");
    let runs = limited_sessions(project, limit);
    assert!(runs.len() >= 2, "{case}: no rerun");
    let (at, rerun) = &runs[1];
    assert_eq!(wait["label"], runs[0].1.label, "{case}");
    // The session after the wait is the one that reached the limit, rerun.
    assert_eq!(
        session_after_wait(project).map(|s| s.label),
        Some(rerun.label.clone()),
        "{case}"
    );
    let resets_at = wait["resets_at"].as_str().unwrap();
    assert!(resets_at.ends_with('Z'), "{case}: {wait}");
    let wait_s = wait["wait_s"].as_u64().unwrap();
    let longest = u64::try_from(RESETS_IN.whole_seconds()).unwrap() + quota::RESET_MARGIN_SEC;
    assert!(
        (quota::RESET_MARGIN_SEC..=longest).contains(&wait_s),
        "{case}: {wait_s}"
    );
    // The rerun starts once the wait, which ends past the reset, is over.
    let rerun_start = rfc3339::parse(at).unwrap() - Duration::from_millis(rerun.duration_ms);
    let waited_from = rfc3339::parse(wait["at"].as_str().unwrap()).unwrap();
    // The journal writes times to the millisecond, the reset to the
    // nanosecond.
    let margin = Duration::from_millis(quota::RESET_MARGIN_SEC * 1000 - 1);
    assert!(
        rerun_start >= rfc3339::parse(resets_at).unwrap() + margin,
        "{case}: {rerun_start}"
    );
    assert!(
        rerun_start >= waited_from + Duration::from_secs(wait_s),
        "{case}: {rerun_start}"
    );
    assert_eq!(runs[0].1.attempt, rerun.attempt, "{case}");
    assert_eq!(
        runs[0].1.abort_reason.as_deref(),
        Some("usage limit reached"),
        "{case}"
    );
    assert!(
        project.journal().iter().all(|e| !matches!(
            e.record,
            JournalRecord::EngineRetry { .. } | JournalRecord::ContextContinuation { .. }
        )),
        "{case}: a usage limit was counted as a failure or continued"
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
        assert_waited_out(&project, limit, &format!("at_open={at_open}"));
        assert_eq!(
            sessions(&project, Role::Reviewer).count(),
            2,
            "at_open={at_open}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_builder_s_usage_limit_is_waited_out_and_the_build_rerun() {
    for at_open in [false, true] {
        let limit = Limit {
            at_open,
            ..Limit::of(Role::Builder, Some("T001"), Some(RESETS_IN))
        };
        let (_work, project, _) = run_with_quota(&[], limit, None).await;
        assert_waited_out(&project, limit, &format!("at_open={at_open}"));
        assert_eq!(
            sessions(&project, Role::Builder).count(),
            2,
            "at_open={at_open}"
        );
        assert_eq!(t001_attempts(&project), 1, "at_open={at_open}");
    }
}

/// A split, a replan or a final review on a subscription agent is waited
/// out and rerun, as a review is, in a run of `base`'s script with
/// `overrides`.
async fn assert_planner_waited_out(
    role: Role,
    task: Option<&'static str>,
    base: ScriptedHarness,
    overrides: &[&str],
) {
    let limit = Limit::of(role, task, Some(RESETS_IN));
    let (_work, project, _) = run_with_quota_on(base, overrides, limit, None).await;
    assert_waited_out(&project, limit, &role.to_string());
}

/// T003 fails twice, so it is split.
#[tokio::test(start_paused = true)]
async fn a_split_s_usage_limit_is_waited_out_and_the_split_rerun() {
    let failing = ScriptedHarness {
        failing_task: Some("T003".into()),
        ..ScriptedHarness::default()
    };
    assert_planner_waited_out(Role::Split, Some("T003"), failing, &["maxAttempts=2"]).await;
}

#[tokio::test(start_paused = true)]
async fn a_replan_s_usage_limit_is_waited_out_and_the_replan_rerun() {
    let base = ScriptedHarness::default();
    assert_planner_waited_out(Role::Replan, None, base, &["replanEvery=2"]).await;
}

#[tokio::test(start_paused = true)]
async fn a_final_review_s_usage_limit_is_waited_out_and_the_review_rerun() {
    let base = ScriptedHarness::default();
    assert_planner_waited_out(Role::FinalReviewer, None, base, &[]).await;
}

/// A bootstrap step's usage limit is waited out like a review's: the same
/// step reruns, as the same attempt, and is validated once, after it.
#[tokio::test(start_paused = true)]
async fn a_bootstrap_s_usage_limit_is_waited_out_and_the_step_rerun() {
    let stepwise = ScriptedHarness {
        stepwise_bootstrap: true,
        ..ScriptedHarness::default()
    };
    let limit = Limit::of(Role::Bootstrap, None, Some(RESETS_IN));
    let (_work, project, _) = run_with_quota_on(stepwise, &[], limit, None).await;
    assert_waited_out(&project, limit, "bootstrap");
    let validations: Vec<(BootstrapStep, u32)> = project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::BootstrapValidation { step, attempt, .. } => Some((step, attempt)),
            _ => None,
        })
        .collect();
    let once = [
        (BootstrapStep::Spec, 1),
        (BootstrapStep::Verify, 1),
        (BootstrapStep::Tasks, 1),
    ];
    assert_eq!(validations, once);
}

/// Checks that the run tried the session `limit` names again `tries`
/// times, each `PROBE_SEC` after a wait with no `resets_at`, and counted
/// no failure. `case` names the run in a failure.
fn assert_tried_again(project: &Project, limit: Limit, tries: usize, case: &str) {
    let waits = quota_waits(project);
    assert_eq!(waits.len(), tries, "{case}: {waits:?}");
    let runs = limited_sessions(project, limit);
    assert_eq!(runs.len(), tries + 1, "{case}: {runs:?}");
    for (wait, (at, rerun)) in waits.iter().zip(&runs[1..]) {
        assert_eq!(wait["wait_s"], quota::PROBE_SEC, "{case}: {wait}");
        assert!(wait.get("resets_at").is_none(), "{case}: {wait}");
        assert_eq!(wait["role"], limit.role.to_string(), "{case}: {wait}");
        let waited_from = rfc3339::parse(wait["at"].as_str().unwrap()).unwrap();
        let rerun_start = rfc3339::parse(at).unwrap() - Duration::from_millis(rerun.duration_ms);
        assert!(
            rerun_start >= waited_from + Duration::from_secs(quota::PROBE_SEC),
            "{case}: {rerun_start}"
        );
    }
    assert!(
        project
            .journal()
            .iter()
            .all(|e| !matches!(e.record, JournalRecord::EngineRetry { .. })),
        "{case}: a usage limit was counted as a failure"
    );
}

/// An agent that does not say when it resets is tried again every
/// `PROBE_SEC` until it has, counting no failure, whether the limit ends
/// a prompt or refuses the open.
#[tokio::test(start_paused = true)]
async fn a_usage_limit_with_no_reset_is_tried_again_until_it_resets() {
    for at_open in [false, true] {
        let case = format!("at_open={at_open}");
        let limit = Limit {
            times: 2,
            at_open,
            ..Limit::review(None)
        };
        let (_work, project, _) = run_with_quota(&[], limit, None).await;
        assert_eq!(
            project.load_ledger().unwrap().phase,
            Phase::Complete,
            "{case}"
        );
        assert_tried_again(&project, limit, 2, &case);
    }
}

/// The tries stop at `quotaWaitMaxSec`, the last one at the bound, and
/// the run blocks.
#[tokio::test(start_paused = true)]
async fn a_usage_limit_with_no_reset_blocks_at_quota_wait_max_sec() {
    for at_open in [false, true] {
        let case = format!("at_open={at_open}");
        let limit = Limit {
            times: u32::MAX,
            at_open,
            ..Limit::review(None)
        };
        let max = format!("quotaWaitMaxSec={}", 2 * quota::PROBE_SEC);
        let (work, project, _) = run_with_quota(&[&max], limit, None).await;
        assert_tried_again(&project, limit, 2, &case);
        let blocked = Blocked::read(work, project);
        let limit_text = format!("quotaWaitMaxSec ({} s)", 2 * quota::PROBE_SEC);
        blocked.assert_reason_has(&[
            "quota exhausted: reviewer on codex",
            "gave no reset",
            &limit_text,
            "run with --resume",
        ]);
        assert!(!blocked.retried(), "{case}");
        assert_eq!(blocked.sessions(Role::Reviewer), 3, "{case}");
    }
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
        "quota exhausted: reviewer on codex",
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
    let max_s = 2 * quota::RESET_MARGIN_SEC - 1;
    let max = format!("quotaWaitMaxSec={max_s}");
    let (work, project, _) = run_with_quota(&[&max], limit, None).await;
    let waits = quota_waits(&project);
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(waits[0]["wait_s"], quota::RESET_MARGIN_SEC);
    let blocked = Blocked::read(work, project);
    let limit_text = format!("quotaWaitMaxSec ({max_s} s)");
    blocked.assert_reason_has(&[&limit_text]);
    assert_eq!(blocked.sessions(Role::Reviewer), 2);
}

#[tokio::test(start_paused = true)]
async fn a_builder_blocked_at_its_usage_limit_keeps_its_attempt() {
    // A reset an hour off, past a bound of 600 s, blocks.
    let limit = Limit::of(Role::Builder, Some("T001"), Some(RESETS_IN));
    let (work, project, _) = run_with_quota(&["quotaWaitMaxSec=600"], limit, None).await;
    assert_eq!(t001_attempts(&project), 0);
    let blocked = Blocked::read(work, project);
    blocked.assert_reason_has(&["quota exhausted: builder on codex"]);
    assert!(!blocked.retried());
}

/// `--resume` after the block asks Codex again whether the user is signed
/// in, then reruns the build as the same attempt.
#[tokio::test(start_paused = true)]
async fn a_resumed_run_reruns_the_blocked_build_as_the_same_attempt() {
    // A reset an hour off, past a bound of 600 s, blocks.
    let limit = Limit::of(Role::Builder, Some("T001"), Some(RESETS_IN));
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = on_codex(work.path(), &["quotaWaitMaxSec=600"], limit.role);
    let clock = Arc::new(VirtualClock::new());
    let limited = Arc::new(reporting(ScriptedHarness::default(), limit, clock.now()));
    let first = deps(&project, vcs.clone(), limited, clock.clone());
    run(&project, first, CancellationToken::new()).await;
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Blocked);
    // By the resume the agent's window has reset: no session reports it.
    let reset = Arc::new(ScriptedHarness::default());
    let signed_in = Arc::new(SignedIn::default());
    let again = Deps {
        sign_in: Some(signed_in.clone()),
        ..deps(&project, vcs, reset, clock.clone())
    };
    resume(&project, again).await;
    assert_eq!(signed_in.asked(), [HarnessKind::Codex]);
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    let builds = limited_sessions(&project, limit);
    assert_eq!(builds.len(), 2, "{builds:?}");
    assert_eq!(builds[0].1.attempt, builds[1].1.attempt);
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

/// A run stopped while it waits for a reset resumes as a review that
/// was waited out: it asks the sign-in again, waits no more, reruns the
/// review as the same attempt, and continues nothing.
#[tokio::test(start_paused = true)]
async fn a_run_paused_during_the_wait_resumes_and_completes() {
    let limit = Limit::review(Some(RESETS_IN));
    let work = tempfile::tempdir().unwrap();
    let (project, vcs) = on_codex(work.path(), &[], limit.role);
    let clock = Arc::new(VirtualClock::new());
    let stop = CancellationToken::new();
    let stopping = Arc::new(StopDuringWait {
        clock: clock.clone(),
        stop: stop.clone(),
        armed: std::sync::atomic::AtomicBool::new(false),
    });
    let limited = Arc::new(reporting(ScriptedHarness::default(), limit, clock.now()));
    run(
        &project,
        deps(&project, vcs.clone(), limited, stopping),
        stop.clone(),
    )
    .await;
    assert!(project.load_ledger().unwrap().paused_at.is_some());
    // By the resume the agent's window has reset: no session reports it.
    let signed_in = Arc::new(SignedIn::default());
    let again = Deps {
        sign_in: Some(signed_in.clone()),
        ..deps(&project, vcs, Arc::new(ScriptedHarness::default()), clock)
    };
    resume(&project, again).await;
    assert_eq!(signed_in.asked(), [HarnessKind::Codex]);
    assert_eq!(project.load_ledger().unwrap().phase, Phase::Complete);
    assert_eq!(quota_waits(&project).len(), 1);
    let reviews = limited_sessions(&project, limit);
    // The one that reached the limit, and its rerun after the resume.
    assert_eq!(reviews.len(), 2, "{reviews:?}");
    assert!(
        reviews
            .iter()
            .all(|(_, s)| s.attempt == reviews[0].1.attempt),
        "{reviews:?}"
    );
    assert!(
        project
            .journal()
            .iter()
            .all(|e| !matches!(e.record, JournalRecord::ContextContinuation { .. })),
        "the resume continued the review"
    );
    // Nor is the rerun told to continue the paused review: the run owes
    // no continuation once the review is rerun from the start.
    let rerun = project
        .read_private(&format!("{}.prompt.md", reviews[1].1.label))
        .unwrap();
    assert!(!rerun.contains("## Continuation"), "{rerun}");
    assert!(!project.load_ledger().unwrap().pending_continuation);
}
