//! The scripted harness: a stand-in agent that plays a small goal without
//! a model, with each recovery the orchestrator handles opt-in.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::ports::{
    Harness, HarnessError, HarnessInfo, PermissionDecision, Session, SessionExit, SessionSpec,
};
use crate::session::SessionEvent;

use super::abort::Abort;
use super::paced::{self, PacedReceiver, PacedSender};
use super::player::{Player, field};

/// The scripted stand-in for an agent harness. By default it plays the
/// happy path of a four-task goal: a bootstrap that writes the spec, map,
/// `verify` and cards, builders that write their file and check, reviews
/// that accept, replans that change nothing, and a final review that
/// accepts. Each field below adds one thing to recover from;
/// [`ScriptedHarness::every_recovery`] is the script `tenaz demo` plays.
#[derive(Clone, Debug, Default)]
pub struct ScriptedHarness {
    /// The first two bootstrap sessions read a large file, then fail in
    /// the engine: out of memory, then a prompt over the most context it
    /// can hold now.
    pub engine_failures: bool,
    /// The bootstrap also writes the brief, which is not its to change:
    /// the edit is reverted.
    pub tampered_brief: bool,
    /// A replan and this task's builder also write this task's card, which
    /// is not theirs to change: the edits are reverted.
    pub tampered_card: Option<String>,
    /// The first review of this task asks for changes with a MAJOR finding.
    pub rejected_review: Option<String>,
    /// The first review of this task ends without a verdict.
    pub no_verdict_review: Option<String>,
    /// The first reviews of this task, this many, crash during a shell call
    /// (`crash_in_tool_command`), as fx does on output that is not UTF-8:
    /// 1 for a crash the retry recovers from, 2 for both reviews.
    pub crashed_reviews: Option<(String, u32)>,
    /// The first attempt of this task repeats one tool call until it is
    /// aborted.
    pub looping_task: Option<String>,
    /// Every attempt of this task writes a failing check, and a note saying
    /// it cannot pass, so it is split.
    pub failing_task: Option<String>,
    /// This task's builder finishes, then circles between two calls with
    /// the same results until it is aborted.
    pub alternating_task: Option<String>,
    /// The first builder session of this task that does the work then
    /// reads past its context stop, so a fresh session continues it.
    pub context_stop_task: Option<String>,
    /// The first builder session of this task writes its file, then the
    /// harness compacts its context twice, as Pi does near the window.
    pub compact_task: Option<String>,
    /// When a builder session for this task starts, it cancels this token
    /// (a test's Ctrl-C) and waits until its turn is aborted.
    pub stop_at: Option<(String, tokio_util::sync::CancellationToken)>,
    /// When a review of this task starts, it cancels this token and waits
    /// until its turn is aborted.
    pub stop_at_review: Option<(String, tokio_util::sync::CancellationToken)>,
    /// The first builder session for this task dies mid-turn between tool
    /// calls: it writes to stderr and exits with code 1.
    pub crash_task: Option<String>,
    /// Builder sessions that end before their first turn.
    pub unstartable: Option<ScriptedUnstartable>,
    /// A builder session that removes the private folder, part of it, or
    /// the scratch folder `.tenaz/private`.
    pub remove_private: Option<ScriptedRemoval>,
    /// The first builder session for this task dies while a shell call runs,
    /// as fx does on output that is not UTF-8.
    pub crash_in_tool_task: Option<String>,
    /// The shell command that crash runs; `None` is
    /// `head -c 400 checks/result.json`.
    pub crash_in_tool_command: Option<String>,
    /// Where bootstrap writes `verify`; `None` is `verify` at the root.
    pub verify_path: Option<String>,
    /// Every builder session for this task grows its context past the stop
    /// without writing anything, so its attempt outgrows the budget.
    pub outgrow_task: Option<String>,
    /// The first builder session for this task that does the work leaves
    /// out its check, and adds it when the orchestrator asks.
    pub forget_checks_task: Option<String>,
    /// The harness of this task's builder dies, between tool calls, the
    /// first time the orchestrator asks it for its checks; with
    /// `forget_checks_task` naming the same task, so that it is asked.
    pub crash_on_checks_task: Option<String>,
    /// A builder that declares a conflict, and the replan that resolves it.
    pub conflict: Option<ScriptedConflict>,
    /// The first builder session of this task does its work, so the
    /// attempt passes, and also declares a conflict (ADR 0034).
    /// Boxed, as the script is held in the futures of whole runs.
    pub passing_conflict: Option<Box<ScriptedPassingConflict>>,
    /// This task's check (`T000` is the bootstrap's) writes `out/<task>.png`
    /// on every run of `verify`, with new content each time; a session told
    /// that `verify` changed the working tree moves it to `shots/`, which
    /// it lists in `.gitignore` (ADR 0035).
    pub stamping_task: Option<String>,
    /// A builder that declares a heavy job.
    pub job: Option<ScriptedJob>,
    /// The engine runs out of memory in the first builder session of this
    /// task, as Sushi does with a render beside it.
    pub out_of_memory_task: Option<String>,
    /// The first builder session for this task reasons until its reply is
    /// cut at the output limit, and the harness exits, as fx does.
    pub truncate_task: Option<String>,
    /// The first builder session for this task writes its work and its
    /// check, then is cut the same way: `verify` passes, so a review runs
    /// before the next builder.
    pub truncate_after_work_task: Option<String>,
    /// The first bootstrap session after the engine failures does the same.
    pub truncate_bootstrap: bool,
    /// The first bootstrap session writes the spec and a new file, then
    /// ends without the rest.
    pub partial_bootstrap: bool,
    /// The first bootstrap session writes the spec and map outside the
    /// project, to [`super::OUTSIDE`]'s `.tenaz/`, then ends. The files are not
    /// written: only the calls are.
    pub outside_bootstrap: bool,
    /// Each bootstrap session writes only the files of the step its prompt
    /// names. Otherwise the first one writes them all.
    pub stepwise_bootstrap: bool,
    /// The first reviews or builds of a task report their agent's usage
    /// limit, as a subscription agent does (ADR 0054).
    pub quota: Option<ScriptedQuota>,
    /// Every review of this task is refused before its first turn, as fx
    /// refuses a prompt larger than the model's window.
    pub oversize_review: Option<String>,
    /// Every builder session of this task is refused the same way.
    pub oversize_task: Option<String>,
    /// Every builder session of this task fails in the engine: its prompt
    /// is over the most context the engine can hold now.
    pub over_capacity_task: Option<String>,
    /// The first builder session of this task does its work, after the
    /// engine refused its first request for the output limit and the
    /// engine proxy sent it again with the limit the engine had room for.
    pub lowered_limit_task: Option<String>,
    /// The first review of this task reads until its context is stopped.
    pub outgrow_review: Option<String>,
    /// The first review of this task asks for changes with a MINOR finding.
    pub minor_review: Option<String>,
    /// The first review of this task writes its verdict, then keeps
    /// working until it is stopped at its turn budget. With
    /// `rejected_review` on the same task, that verdict is CHANGES.
    pub long_review: Option<String>,
    /// The builder of this task also writes an image, `assets/<task>.png`.
    pub image_task: Option<String>,
    /// The first attempt of this task deletes T001's check (any task but
    /// T001); later ones put it back.
    pub drop_check_task: Option<String>,
    /// The first builder session of this task keeps writing new files until
    /// it is stopped at its turn budget.
    pub long_task: Option<String>,
    /// The first `hang_times` builder turns of this task start a shell call
    /// that never ends until the turn is aborted.
    pub hang_task: Option<String>,
    /// How many of `hang_task`'s turns hang.
    pub hang_times: u32,
    /// The first builder session of this task writes its file in one reply
    /// that crosses the context stop, in Pi's order: the reply ends, then
    /// its write runs, unless the turn was aborted by then.
    pub big_write_task: Option<String>,
    /// No reply reads anything from the prompt cache, as Pi reports an
    /// engine that leaves cached tokens out of its usage.
    pub uncached: bool,
    /// The engine fails every request of a session without a role (the
    /// preflight's) with this message, as mlx-serve refuses work it has no
    /// memory for.
    pub refused_preflight: Option<String>,
    /// What the final reviews do, in order: the first does the first,
    /// and so on; every review past the list accepts. A session stopped by
    /// `stop_at_final_review_start` does not take an entry.
    pub final_reviews: Vec<ScriptedFinal>,
    /// When the final review session with this number starts (1 for the
    /// first, counting sessions that were stopped), it cancels this token
    /// and waits until its turn is aborted.
    pub stop_at_final_review_start: Option<(u32, tokio_util::sync::CancellationToken)>,
}

impl ScriptedHarness {
    /// Every recovery of a whole run at once, as `tenaz demo` plays it:
    /// engine failures and a capacity cap in the bootstrap, a context stop
    /// in T001, a loop in T002, a task that fails until it is split (T003),
    /// an alternating loop and a review without a verdict in T004, a review
    /// rejection of T001, and out-of-role edits.
    pub fn every_recovery() -> Self {
        Self {
            engine_failures: true,
            tampered_brief: true,
            tampered_card: Some("T001".into()),
            rejected_review: Some("T001".into()),
            no_verdict_review: Some("T004".into()),
            looping_task: Some("T002".into()),
            failing_task: Some("T003".into()),
            alternating_task: Some("T004".into()),
            context_stop_task: Some("T001".into()),
            ..Self::default()
        }
    }

    /// The version pinned in the ledger of a fake run.
    pub fn version(&self) -> String {
        "fake-pi 0.0.1".to_owned()
    }
}

#[async_trait]
impl Harness for ScriptedHarness {
    fn info(&self) -> HarnessInfo {
        HarnessInfo {
            name: "fake".to_owned(),
            version: self.version(),
        }
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        let (events, rx) = paced::channel();
        Ok(Box::new(ScriptedSession {
            label: spec.label,
            cwd: spec.cwd,
            raw_log: spec.raw_log,
            stderr_log: spec.stderr_log,
            exit_code: Some(0),
            events,
            rx,
            abort: Arc::default(),
            prompts: 0,
            first: String::new(),
            role: String::new(),
            play: None,
            script: self.clone(),
        }))
    }
}

struct ScriptedSession {
    label: String,
    cwd: PathBuf,
    raw_log: Option<PathBuf>,
    stderr_log: Option<PathBuf>,
    exit_code: Option<i32>,
    events: PacedSender,
    rx: PacedReceiver,
    abort: Arc<Abort>,
    prompts: u32,
    /// The first prompt, which a prompt after a stopped tool call continues.
    first: String,
    /// The `Role` field of the first prompt.
    role: String,
    play: Option<tokio::task::JoinHandle<()>>,
    script: ScriptedHarness,
}

/// Appends `line` and a line break to the file at `path`; a fake's log is
/// best effort, so an error is ignored.
fn append_line(path: &Path, line: &str) {
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes()));
}

impl ScriptedSession {
    /// A prompt after the first is appended to
    /// `.tenaz/private/fake-prompts.log`, after the session's label, not
    /// its role as steers are, so a test can tell sessions apart. Line
    /// breaks in the prompt are written as `\n`, so each prompt is one
    /// line and keeps its label.
    fn log_follow_up(&self, text: &str) {
        let text = text.replace('\n', "\\n");
        append_line(
            &self.cwd.join(".tenaz/private/fake-prompts.log"),
            &format!("{}: {text}", self.label),
        );
    }
}

#[async_trait]
impl Session for ScriptedSession {
    async fn prompt(&mut self, text: &str) -> Result<(), HarnessError> {
        self.prompts += 1;
        self.abort.clear();
        if self.first.is_empty() {
            text.clone_into(&mut self.first);
        } else {
            self.log_follow_up(text);
        }
        // After a stopped tool call the session goes on with its first task.
        let text = if text.contains("was stopped") {
            self.first.clone()
        } else {
            text.to_owned()
        };
        if let Some(role) = field(&text, "Role")
            && self.role.is_empty()
        {
            role.clone_into(&mut self.role);
        }
        let player = Player {
            cwd: self.cwd.clone(),
            stderr_log: self.stderr_log.clone(),
            events: self.events.clone(),
            abort: self.abort.clone(),
            prompts: self.prompts,
            call: 0,
            script: self.script.clone(),
            told_writes: false,
        };
        let prompt = text;
        self.play = Some(tokio::spawn(async move { player.play(&prompt).await }));
        Ok(())
    }

    async fn next_event(&mut self) -> Option<SessionEvent> {
        let event = self.rx.recv().await?;
        if let SessionEvent::Exited { code } = event {
            self.exit_code = code;
        }
        if let Some(log) = &self.raw_log
            && let Ok(line) = serde_json::to_string(&event)
        {
            append_line(log, &line);
        }
        Some(event)
    }

    /// Steers are appended to `.tenaz/private/fake-steers.log`, after the role.
    async fn steer(&mut self, text: &str) -> Result<(), HarnessError> {
        append_line(
            &self.cwd.join(".tenaz/private/fake-steers.log"),
            &format!("{}: {text}", self.role),
        );
        Ok(())
    }

    async fn abort(&mut self) -> Result<(), HarnessError> {
        self.abort.set();
        Ok(())
    }

    async fn answer_permission(
        &mut self,
        _request_id: &str,
        _decision: PermissionDecision,
    ) -> Result<(), HarnessError> {
        Ok(())
    }

    async fn close(&mut self, _grace: Duration) -> SessionExit {
        // The runner reads no more: a turn that waits on it ends.
        self.rx.close();
        if let Some(play) = self.play.take() {
            let _ = play.await;
        }
        SessionExit {
            code: self.exit_code,
        }
    }
}

/// The first `times` builder sessions of `task` end before their first
/// turn: the harness writes [`super::PI_MODEL_NOT_FOUND`] to stderr and
/// exits 1, as Pi 1.4.0 does when its agent directory is gone. With
/// `engine_down: Some((n, flag))`, the `n`th such exit sets `flag`, as if
/// the engine went down with the harness.
#[derive(Clone, Debug)]
pub struct ScriptedUnstartable {
    pub task: String,
    pub times: u32,
    pub engine_down: Option<(u32, Arc<std::sync::atomic::AtomicBool>)>,
}

/// The first `times` sessions of `role` on `task` (`None` for a replan
/// or a final review, which have none) report their agent's usage limit,
/// which resets at `resets_at` if they say, and end once the runner has
/// handled it, as the agent's prompt failing with it.
#[derive(Clone, Debug)]
pub struct ScriptedQuota {
    pub role: crate::role::Role,
    pub task: Option<String>,
    pub times: u32,
    pub resets_at: Option<time::OffsetDateTime>,
}

impl ScriptedQuota {
    /// Whether session number `nth` of `role` on `task` reports the limit.
    pub(crate) fn limits(&self, role: crate::role::Role, task: Option<&str>, nth: u32) -> bool {
        self.role == role && self.task.as_deref() == task && nth <= self.times
    }
}

/// What one scripted final review does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptedFinal {
    /// Asks for changes and adds a card for R2 that depends on T004, with
    /// the ID after the highest in `.tenaz/tasks/`.
    Gap,
    /// Ends without a verdict, as a review whose session was cut.
    NoVerdict,
    /// Asks for changes and adds no card, as a review of a gap no task
    /// closes.
    ChangesNoCard,
    /// Accepts the product, as every review past the script does.
    Accept,
}

impl ScriptedFinal {
    /// `gaps` reviews that each add a card, then `then`.
    pub fn gaps_then(gaps: usize, then: &[Self]) -> Vec<Self> {
        let mut script = vec![Self::Gap; gaps];
        script.extend_from_slice(then);
        script
    }
}

/// The first builder session of `task` that does its work first removes
/// `what` with a shell command, once in the run: `done` keeps the count,
/// as the counts in `.tenaz/private` may go with it. `private` is the
/// run's private folder. The next builder session sets `lock_held` to
/// whether a run still holds the project's run lock. `another_run` keeps
/// the lock [`Removed::LockForAnotherRun`] takes.
#[derive(Clone, Debug, Default)]
pub struct ScriptedRemoval {
    pub task: String,
    pub what: Removed,
    pub private: std::path::PathBuf,
    pub done: Arc<std::sync::atomic::AtomicBool>,
    pub lock_held: Arc<std::sync::OnceLock<bool>>,
    pub another_run: Arc<std::sync::Mutex<Option<crate::project::RunLock>>>,
}

impl ScriptedRemoval {
    /// The first builder session of `task` removes `what` of the run whose
    /// private folder is `private`.
    pub fn new(task: &str, what: Removed, private: std::path::PathBuf) -> Self {
        Self {
            task: task.to_owned(),
            what,
            private,
            ..Self::default()
        }
    }
}

/// What a [`ScriptedRemoval`] removes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Removed {
    /// All of the private folder.
    #[default]
    Folder,
    /// All of `.tenaz/private`, the agent's scratch folder.
    Scratch,
    /// The prompt files there.
    Prompts,
    /// The run lock's file.
    Lock,
    /// The run lock's file, after which another run takes the lock.
    LockForAnotherRun,
}

/// The first builder session of `task` declares a conflict with `check`
/// and stops. The first replan shown it adds `T005` (for R3, after T001,
/// as the fake goal's T003 is), which amends the check, and routes `task`
/// as `routing` says.
#[derive(Clone, Debug)]
pub struct ScriptedConflict {
    pub task: String,
    pub check: String,
    pub routing: Routing,
}

/// A builder that declares a conflict with `check` on an attempt that
/// passes, and how it answers when told the conflict does not stand.
#[derive(Clone, Debug)]
pub struct ScriptedPassingConflict {
    pub task: String,
    pub check: String,
    /// Makes its task's check fail, so the conflict stands; else leaves
    /// everything as it is.
    pub fails_when_told: bool,
}

/// A check of a done task that the script's conflicts never name: the
/// `amends` a replan routed `AmendUndeclaredFirst` writes first.
pub const UNDECLARED: &str = "T002.exists";

/// What the scripted replan does with the blocked task.
#[derive(Clone, Copy, Debug)]
pub enum Routing {
    /// Drops it (ADR 0009).
    Drop,
    /// Sets it back to `todo`, depending on `T005` too (ADR 0018).
    Reopen,
    /// Sets it back to `todo` and leaves its `depends` alone.
    ReopenUnlinked,
    /// As `Reopen`, but writes `T005` as `done`, which a planner may not.
    ReopenAmenderMarkedDone,
    /// Sets it back to `todo` and writes no `T005`.
    ReopenWithoutAmend,
    /// As `ReopenWithoutAmend`, then drops it when told it would be
    /// blocked again.
    ReopenWithoutAmendThenDrop,
    /// Sets it to `done`, which a planner may not.
    MarkDone,
    /// As `Reopen`, but a replan whose briefing has no section "Why the
    /// last replan was rejected" has `T005` amend a check no conflict
    /// names, and is rejected.
    AmendUndeclaredFirst,
    /// As `AmendUndeclaredFirst`, but the replan fixes `T005`'s `amends`
    /// and reopens the task when told, before it ends, that its cards
    /// would be thrown away (ADR 0033).
    AmendUndeclaredFixedWhenTold,
    /// Sets it back to `todo` and has `T005` amend `UNDECLARED`; told its
    /// cards would be thrown away, it drops that `amends` and keeps the
    /// reopen, which Tenaz then also points out (ADR 0018 and 0033).
    ReopenAndAmendUndeclared,
    /// As `ReopenAndAmendUndeclared`, but it leaves its cards as they are
    /// when told, and they are thrown away.
    ReopenAndAmendUndeclaredIgnored,
}

/// The first builder session of `task`, or every one, writes its job
/// file with `text` and stops, as a builder declaring a heavy job does.
#[derive(Clone, Debug)]
pub struct ScriptedJob {
    pub task: String,
    pub text: String,
    pub every_session: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::SessionModel;
    use crate::session::StopReason;

    #[tokio::test]
    async fn a_session_without_a_role_answers_and_settles() {
        let harness = ScriptedHarness::default();
        let dir = tempfile::tempdir().unwrap();
        let mut session = harness
            .open(SessionSpec {
                label: "preflight".into(),
                role: None,
                cwd: dir.path().to_path_buf(),
                persist_dir: None,
                raw_log: None,
                thinking_log: None,
                stderr_log: None,
                model: SessionModel {
                    name: "p/m".into(),
                    id: "m".into(),
                    context_window: 65536,
                    supports_images: false,
                    thinking: None,
                },
            })
            .await
            .unwrap();
        session.prompt("what is 17 * 23?").await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = session.next_event().await {
            let done = matches!(event, SessionEvent::Settled { .. });
            events.push(event);
            if done {
                break;
            }
        }
        assert!(
            matches!(&events[0], SessionEvent::MessageEnd { text, stop_reason: StopReason::Stop, .. } if text == "323")
        );
        assert_eq!(session.close(Duration::ZERO).await.code, Some(0));
    }

    /// A session of `harness` in `dir`, prompted as T001's first builder.
    async fn builder(harness: ScriptedHarness, dir: &std::path::Path) -> Box<dyn Session> {
        let mut session = harness
            .open(SessionSpec {
                label: "001-builder-T001".into(),
                role: None,
                cwd: dir.to_path_buf(),
                persist_dir: None,
                raw_log: None,
                thinking_log: None,
                stderr_log: None,
                model: SessionModel {
                    name: "p/m".into(),
                    id: "m".into(),
                    context_window: 65536,
                    supports_images: false,
                    thinking: None,
                },
            })
            .await
            .unwrap();
        session
            .prompt("Role: BUILDER\nTask: T001\nAttempt: 1\n")
            .await
            .unwrap();
        session
    }

    /// Reads `session`'s events up to the first that `is`.
    async fn read_until(session: &mut Box<dyn Session>, is: impl Fn(&SessionEvent) -> bool) {
        while let Some(event) = session.next_event().await {
            if is(&event) {
                return;
            }
        }
    }

    /// A builder looping on one call ends when the runner closes the
    /// session, even without an abort.
    #[tokio::test(start_paused = true)]
    async fn closing_a_session_ends_a_turn_that_loops() {
        let dir = tempfile::tempdir().unwrap();
        let harness = ScriptedHarness {
            looping_task: Some("T001".into()),
            ..Default::default()
        };
        let mut session = builder(harness, dir.path()).await;
        read_until(&mut session, |e| matches!(e, SessionEvent::TurnEnd)).await;
        let closed = tokio::time::timeout(Duration::from_secs(60), session.close(Duration::ZERO));
        assert!(closed.await.is_ok(), "the looping turn did not end");
    }

    /// A session closed at the end of a reply does not run the reply's
    /// write, as an agent that was stopped would not.
    #[tokio::test(start_paused = true)]
    async fn a_write_after_the_session_is_closed_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let harness = ScriptedHarness {
            big_write_task: Some("T001".into()),
            ..Default::default()
        };
        let mut session = builder(harness, dir.path()).await;
        read_until(&mut session, |e| {
            matches!(e, SessionEvent::MessageEnd { .. })
        })
        .await;
        session.close(Duration::ZERO).await;
        assert!(!dir.path().join("src/T001.txt").exists());
    }
}
