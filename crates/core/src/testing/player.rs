//! What the scripted harness's model does in one session: the script per
//! role, written as tool calls and replies on the session's events.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::abort::Abort;
use super::paced::PacedSender;
use super::{ScriptedHarness, ScriptedJob, ScriptedQuota};
use crate::role::Role;
use crate::session::{SessionEvent, StopReason, Usage, UsageLimit};

mod conflict;
mod final_review;
mod preflight;
mod private;
mod stamp;
mod unstartable;
pub use unstartable::PI_MODEL_NOT_FOUND;

/// One tool call of the scripted model: the tool, its arguments, what it
/// returns, and the prompt tokens of the reply that made it (`None`: a few
/// more than the call before).
struct ToolCall<'a> {
    tool: &'a str,
    args: serde_json::Value,
    result: &'a str,
    input: Option<u64>,
}

impl<'a> ToolCall<'a> {
    /// A call that returns `ok`.
    fn new(tool: &'a str, args: serde_json::Value) -> Self {
        Self {
            tool,
            args,
            result: "ok",
            input: None,
        }
    }
}

pub(super) struct Player {
    pub(super) cwd: PathBuf,
    pub(super) stderr_log: Option<PathBuf>,
    pub(super) events: PacedSender,
    pub(super) abort: Arc<Abort>,
    pub(super) prompts: u32,
    pub(super) call: u32,
    pub(super) script: ScriptedHarness,
    /// The prompt says `verify` changed the working tree (ADR 0035).
    pub(super) told_writes: bool,
}

/// Whether review number `review` of `task` crashes: one of the first
/// `count` that `crashed` names.
fn crashes(crashed: Option<&(String, u32)>, task: &str, review: u32) -> bool {
    crashed.is_some_and(|(at, count)| at == task && review <= *count)
}

/// Whether the script's `script_field` names `task`.
pub(super) fn names(script_field: Option<&str>, task: &str) -> bool {
    script_field == Some(task)
}

/// The value of the first `name:` line in a prompt.
pub(super) fn field<'a>(prompt: &'a str, name: &str) -> Option<&'a str> {
    prompt.lines().find_map(|l| {
        l.strip_prefix(name)
            .and_then(|r| r.strip_prefix(": "))
            .or_else(|| l.strip_prefix(name).and_then(|r| r.strip_prefix(':')))
            .map(str::trim)
    })
}

/// Where `outside_bootstrap` writes: outside the project and outside the
/// temporary directories the tests run in.
pub const OUTSIDE: &str = "/elsewhere";

/// mlx-serve's refusal of a prompt over the most context it can hold now.
const OVER_CAPACITY: &str = "400: {\"message\":\"Prompt (98353 tokens) requires ~4406MB GPU memory but only ~3494MB is available. Maximum context at KV8 and prefill chunk 512: 61488 tokens.\"}";

/// What fx 0.0.15 left on stderr, through tenaz-acp, when it refused a
/// prompt larger than the model's window: the Digger 3D run of
/// 2026-10-29, with the cargo registry path cut.
const FX_CONTEXT_EXCEEDED: &str = "[tenaz] the agent connection ended: ContextCapacityExceeded: {\n  \"spawned_at\": \"…/agent-client-protocol-3.4.0/src/session.rs:1171:14\",\n  \"data\": null\n}\n";

/// The session's `harness_exit` when fx refused its prompt, as the runner
/// notes it from [`FX_CONTEXT_EXCEEDED`].
pub fn fx_context_exceeded_exit() -> String {
    format!(
        "the harness ended before the turn settled (exit code 1); stderr tail:\n{}",
        FX_CONTEXT_EXCEEDED.trim()
    )
}

/// The verdict of a review the script lets finish: the first review of a
/// task the script names rejects it, else it is accepted.
fn verdict(script: &ScriptedHarness, first_of: impl Fn(&Option<String>) -> bool) -> &'static str {
    if first_of(&script.rejected_review) {
        "Verdict: CHANGES\n- [MAJOR] fake finding\n"
    } else if first_of(&script.minor_review) {
        "Verdict: CHANGES\n- [MINOR] a decision is not recorded\n"
    } else {
        "Verdict: ACCEPT\n"
    }
}

/// The `verify` the scripted harness writes at bootstrap.
pub const VERIFY: &str = r#"#!/bin/sh
# Runs checks/<ID>.<name>.sh; --task T007 selects the T007. prefix.
prefix=""
[ "$1" = "--task" ] && prefix="$2."
passed=0; failed=""
for f in checks/*.sh; do
  id=$(basename "$f" .sh)
  case "$id" in "$prefix"*) ;; *) continue ;; esac
  if sh "$f" >/dev/null 2>&1; then passed=$((passed+1)); else failed="$failed{\"id\":\"$id\",\"msg\":\"failed\"},"; fi
done
failed=${failed%,}
if [ -z "$failed" ]; then echo "{\"ok\":true,\"passed\":$passed,\"failed\":[]}"; exit 0; fi
echo "{\"ok\":false,\"passed\":$passed,\"failed\":[$failed]}"; exit 1
"#;

fn card(id: &str, requires: &[&str], depends: &[&str], parent: Option<&str>) -> String {
    format!(
        "---\nid: {id}\ntitle: Fake task {id}\nstatus: todo\nrequires: [{}]\ndepends: [{}]\n{}files: [src/{id}.txt]\n---\n## Goal\nCreate src/{id}.txt.\n## Acceptance\n- check {id}.exists passes\n",
        requires.join(", "),
        depends.join(", "),
        parent.map(|p| format!("parent: {p}\n")).unwrap_or_default()
    )
}

impl Player {
    fn emit(&self, event: SessionEvent) {
        self.events.send(event);
    }

    /// Whether the turn was aborted, or the runner closed the session:
    /// either way nothing more is read.
    fn reads_no_more(&self) -> bool {
        self.abort.is_set() || self.events.is_closed()
    }

    /// Returns once the turn is aborted, or the runner closed the session.
    async fn until_no_more_read(&self) {
        tokio::select! {
            () = self.abort.wait() => {}
            () = self.events.closed() => {}
        }
    }

    /// Per-project counters, so repeated sessions take different branches.
    fn bump(&self, key: &str) -> u32 {
        let path = self.cwd.join(".tenaz/private/fake-state.json");
        let mut state: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let next = state
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            + 1;
        state.insert(key.to_owned(), serde_json::json!(next));
        if path.parent().is_some_and(Path::exists) {
            let _ = std::fs::write(&path, serde_json::Value::Object(state).to_string());
        }
        u32::try_from(next).unwrap_or(u32::MAX)
    }

    fn write(&self, relative: &str, text: &str, executable: bool) {
        let path = self.cwd.join(relative);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, text);
        if executable {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        }
    }

    async fn turn(&mut self, call: ToolCall<'_>, effect: impl FnOnce(&Self)) {
        let ToolCall {
            tool,
            args,
            result,
            input,
        } = call;
        self.call += 1;
        let id = format!("call_{}", self.call);
        let input = input.unwrap_or(1000 + u64::from(self.call) * 10);
        self.emit(SessionEvent::TurnStart);
        self.emit(SessionEvent::ToolCallStart {
            id: id.clone(),
            name: tool.to_owned(),
            args: args.clone(),
            effect: None,
        });
        effect(self);
        self.emit(SessionEvent::ToolCallEnd {
            id,
            name: tool.to_owned(),
            result_text: result.to_owned(),
            is_error: false,
        });
        self.emit(SessionEvent::MessageEnd {
            server: None,
            // What a proxy that saw the request would report.
            sent: Some(crate::session::RequestSettings {
                reasoning_effort: Some("medium".to_owned()),
                max_tokens: Some(16_384),
                ..Default::default()
            }),
            usage: Usage {
                input,
                output: 20,
                ..Default::default()
            },
            stop_reason: StopReason::ToolUse,
            error_message: None,
            thinking_chars: 4,
            text: String::new(),
        });
        self.emit(SessionEvent::TurnEnd);
        self.events.handled().await;
    }

    async fn write_tool(&mut self, path: &str, text: &str, executable: bool) {
        let (p, t) = (path.to_owned(), text.to_owned());
        self.turn(
            ToolCall::new("write", serde_json::json!({ "path": path })),
            move |me| me.write(&p, &t, executable),
        )
        .await;
    }

    fn finish(&self, text: &str) {
        let aborted = self.abort.is_set();
        self.emit(SessionEvent::MessageEnd {
            server: None,
            sent: None,
            usage: Usage {
                input: 1200,
                output: 10,
                cache_read: if self.prompts > 1 && !self.script.uncached {
                    900
                } else {
                    0
                },
                ..Default::default()
            },
            stop_reason: if aborted {
                StopReason::Aborted
            } else {
                StopReason::Stop
            },
            error_message: None,
            thinking_chars: 7,
            text: text.to_owned(),
        });
        self.emit(SessionEvent::TurnEnd);
        self.emit(SessionEvent::Settled { aborted });
    }

    fn engine_error(&self, message: &str) {
        self.emit(SessionEvent::MessageEnd {
            server: None,
            sent: None,
            usage: Usage::default(),
            stop_reason: StopReason::Error,
            error_message: Some(message.to_owned()),
            thinking_chars: 0,
            text: String::new(),
        });
        self.emit(SessionEvent::TurnEnd);
        self.emit(SessionEvent::Settled { aborted: false });
    }

    /// Answers a prompt the orchestrator sends a session that answered
    /// every prompt: a conflict that does not stand, cards Tenaz would
    /// throw away, or refused reopens. True when it was one.
    async fn answered_follow_up(&mut self, prompt: &str) -> bool {
        if prompt.contains(crate::orchestrator::PASSING_CONFLICT) {
            self.answer_passing_conflict().await;
        } else if prompt.contains(crate::orchestrator::INVALID_CARDS) {
            let named = format!("- T005: amends `{}`", super::UNDECLARED);
            self.fix_invalid_cards(prompt.contains(&named)).await;
        } else if prompt.contains(crate::orchestrator::REFUSED_REOPENS) {
            self.drop_refused_reopen().await;
        } else {
            return false;
        }
        true
    }

    pub(super) async fn play(mut self, prompt: &str) {
        self.told_writes = prompt.contains(crate::verify::WROTE_THE_TREE);
        if let Some(task) = prompt
            .split("runs no passing check with ID prefix `")
            .nth(1)
            .and_then(|rest| rest.split('.').next())
        {
            if self.first(
                self.script.crash_on_checks_task.as_deref(),
                "crash-checks",
                task,
            ) {
                return self.crash(false).await;
            }
            self.write_check(task).await;
            return self.finish("Added the check.");
        }
        if self.answered_follow_up(prompt).await {
            return;
        }
        let Some(name) = field(prompt, "Role") else {
            return self.preflight(prompt);
        };
        let Ok(role) = name.to_lowercase().parse::<Role>() else {
            return self.finish(&format!("unknown role {name}"));
        };
        self.play_role(role, prompt).await;
    }

    /// Plays the session of `role` that `prompt` starts.
    async fn play_role(mut self, role: Role, prompt: &str) {
        // Only these roles' sessions name a task: for the others a `Task:`
        // line is in the journal or the notes the prompt quotes.
        let task = matches!(role, Role::Builder | Role::Reviewer | Role::Split)
            .then(|| field(prompt, "Task"))
            .flatten()
            .map(str::to_owned);
        // Every role but the builder and the reviewer reports its usage
        // limit here, before its script runs. Those two report theirs
        // inside their own script, after the steps it may take first
        // (`cut_short`, `review_starts`).
        if !matches!(role, Role::Builder | Role::Reviewer)
            && self.limited(role, task.as_deref()).await
        {
            return;
        }
        let task = task.unwrap_or_default();
        let attempt: u32 = field(prompt, "Attempt")
            .and_then(|a| a.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        match role {
            Role::Bootstrap => {
                let step = field(prompt, "Step")
                    .and_then(|s| s.split_whitespace().next())
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1);
                self.bootstrap(step).await;
            }
            Role::Builder => self.builder(&task, attempt).await,
            Role::Reviewer => self.reviewer(prompt, &task).await,
            Role::Split => self.split(&task).await,
            Role::Replan => {
                if !self.amend(prompt).await {
                    self.replan().await;
                }
            }
            Role::FinalReviewer => self.final_review().await,
        }
    }

    /// Writes the verdict to the review file the prompt names: accept,
    /// unless the script has this task's first review say otherwise.
    async fn reviewer(&mut self, prompt: &str, task: &str) {
        let file = field(prompt, "Review file")
            .unwrap_or(".tenaz/reviews/unknown.md")
            .to_owned();
        let Some(review) = self.review_starts(task).await else {
            return;
        };
        let first_review = review == 1;
        let first_of =
            |script_field: &Option<String>| first_review && names(script_field.as_deref(), task);
        if first_of(&self.script.outgrow_review) {
            return self.outgrow().await;
        }
        if first_of(&self.script.no_verdict_review) {
            return self.finish("(no verdict written)"); // must be retried
        }
        let verdict = verdict(&self.script, first_of);
        self.write_tool(&file, verdict, false).await;
        if first_of(&self.script.long_review) {
            self.write_until_stopped(|n| format!(".tenaz/private/{task}-check{n}.txt"))
                .await;
        } else {
            self.finish("Done.");
        }
    }

    /// The number of this review of `task`; `None` when the script stops,
    /// refuses or crashes it before it starts reviewing.
    async fn review_starts(&mut self, task: &str) -> Option<u32> {
        if let Some((at, stop)) = &self.script.stop_at_review
            && at == task
        {
            stop.cancel();
            self.hang().await;
            return None;
        }
        if self.refused(|script| &script.oversize_review, task).await {
            return None;
        }
        let review = self.bump(&format!("review-{task}"));
        if crashes(self.script.crashed_reviews.as_ref(), task, review) {
            self.crash(true).await;
            return None;
        }
        if self.limited(Role::Reviewer, Some(task)).await {
            return None;
        }
        Some(review)
    }

    /// Splits `task` into two cards, the second depending on the first.
    /// They cover R3 and depend on T001, as the scripted T003 does.
    async fn split(&mut self, task: &str) {
        self.write_tool(
            &format!(".tenaz/tasks/{task}a.md"),
            &card(&format!("{task}a"), &["R3"], &["T001"], Some(task)),
            false,
        )
        .await;
        self.write_tool(
            &format!(".tenaz/tasks/{task}b.md"),
            &card(
                &format!("{task}b"),
                &["R3"],
                &[&format!("{task}a")],
                Some(task),
            ),
            false,
        )
        .await;
        self.write_tool(".tenaz/notes/PLANNER.md", "Split.\n", false)
            .await;
        self.finish("Done.");
    }

    /// Changes nothing, but may edit a card out of its role.
    async fn replan(&mut self) {
        self.write_tool(".tenaz/notes/PLANNER.md", "Plan is fine.\n", false)
            .await;
        if let Some(task) = self.script.tampered_card.clone()
            && self.cwd.join(format!(".tenaz/tasks/{task}.md")).exists()
        {
            self.tamper_card(&task).await;
        }
        self.finish("Done.");
    }

    /// Reports the agent's usage limit as the ACP adapter does. When the
    /// agent's prompt fails with it: during a shell call, with no settle,
    /// then exit 1, which must not read as a crash in a tool call. When
    /// `session/new` refuses it: with no turn, settled, then exit 0.
    async fn usage_limit(&mut self, quota: &ScriptedQuota) {
        let limit = UsageLimit {
            resets_at: quota.resets_at,
        };
        if quota.at_open {
            self.emit(SessionEvent::QuotaExhausted { limit });
            self.emit(SessionEvent::Settled { aborted: true });
            self.events.handled().await;
            self.emit(SessionEvent::Exited { code: Some(0) });
            return;
        }
        self.emit(SessionEvent::TurnStart);
        self.call += 1;
        self.emit(SessionEvent::ToolCallStart {
            id: format!("call_{}", self.call),
            name: "shell".to_owned(),
            args: serde_json::json!({ "command": "cargo test" }),
            effect: None,
        });
        self.emit(SessionEvent::QuotaExhausted { limit });
        self.events.handled().await;
        self.emit(SessionEvent::Exited { code: Some(1) });
    }

    /// Dies mid-turn, during a shell call when `in_tool`: stderr, then exit 1.
    async fn crash(&mut self, in_tool: bool) {
        self.emit(SessionEvent::TurnStart);
        let stderr = if in_tool {
            self.call += 1;
            let command = self
                .script
                .crash_in_tool_command
                .as_deref()
                .unwrap_or("head -c 400 checks/result.json");
            self.emit(SessionEvent::ToolCallStart {
                id: format!("call_{}", self.call),
                name: "shell".to_owned(),
                args: serde_json::json!({ "command": command }),
                effect: None,
            });
            "Error: stream did not contain valid UTF-8\n"
        } else {
            "fake harness: panic: reached unreachable code\n"
        };
        if let Some(log) = &self.stderr_log {
            let _ = std::fs::write(log, stderr);
        }
        self.events.handled().await;
        self.emit(SessionEvent::Exited { code: Some(1) });
    }

    /// When `script_field` names `task`, refuses the prompt before any
    /// turn, as fx does with one larger than the model's window: stderr,
    /// then exit 1. True when it did.
    async fn refused(
        &mut self,
        script_field: impl Fn(&ScriptedHarness) -> &Option<String>,
        task: &str,
    ) -> bool {
        if !names(script_field(&self.script).as_deref(), task) {
            return false;
        }
        if let Some(log) = &self.stderr_log {
            let _ = std::fs::write(log, FX_CONTEXT_EXCEEDED);
        }
        self.events.handled().await;
        self.emit(SessionEvent::Exited { code: Some(1) });
        true
    }

    /// The engine runs out of memory on the turn's request, and the harness
    /// exits on the error, as fx does with Sushi.
    async fn out_of_memory(&mut self) {
        self.failed_request("error.GenerationOutOfMemory").await;
    }

    /// Every builder session of the script's over-capacity task: the engine
    /// says the turn's request is over the most context it can hold now.
    async fn over_capacity(&mut self, task: &str) -> bool {
        if !names(self.script.over_capacity_task.as_deref(), task) {
            return false;
        }
        self.failed_request(OVER_CAPACITY).await;
        true
    }

    /// The engine fails the turn's request with `message`, and the harness
    /// exits on the error.
    async fn failed_request(&mut self, message: &str) {
        self.emit(SessionEvent::TurnStart);
        self.engine_error(message);
        self.events.handled().await;
        self.emit(SessionEvent::Exited { code: Some(1) });
    }

    /// A shell call that runs until the turn is aborted, as a script in an
    /// endless loop would.
    async fn hang(&mut self) {
        self.call += 1;
        let id = format!("call_{}", self.call);
        self.emit(SessionEvent::TurnStart);
        self.emit(SessionEvent::ToolCallStart {
            id: id.clone(),
            name: "bash".to_owned(),
            args: serde_json::json!({ "command": "./verify --all" }),
            effect: None,
        });
        self.until_no_more_read().await;
        self.emit(SessionEvent::ToolCallEnd {
            id,
            name: "bash".to_owned(),
            result_text: "Command aborted".to_owned(),
            is_error: true,
        });
        self.finish("Stopped.");
    }

    /// One reply whose context crosses the stop and whose tool call writes
    /// the task's file; the write runs after the reply ends, as in Pi, and
    /// is cancelled if the turn was aborted by then. The next turn waits
    /// for the stop.
    async fn big_write(&mut self, task: &str) {
        self.call += 1;
        let id = format!("call_{}", self.call);
        let path = format!("src/{task}.txt");
        self.emit(SessionEvent::TurnStart);
        self.emit(SessionEvent::MessageEnd {
            server: None,
            sent: None,
            usage: Usage {
                input: 120_000,
                output: 12_000,
                ..Default::default()
            },
            stop_reason: StopReason::ToolUse,
            error_message: None,
            thinking_chars: 4,
            text: String::new(),
        });
        // An abort sent at the reply's end, or a close, arrives before the
        // write runs.
        self.events.handled().await;
        self.emit(SessionEvent::ToolCallStart {
            id: id.clone(),
            name: "write".to_owned(),
            args: serde_json::json!({ "path": path }),
            effect: None,
        });
        let (result_text, is_error) = if self.reads_no_more() {
            ("Operation aborted", true)
        } else {
            self.write(&path, &format!("{task}\n"), false);
            ("ok", false)
        };
        self.emit(SessionEvent::ToolCallEnd {
            id,
            name: "write".to_owned(),
            result_text: result_text.to_owned(),
            is_error,
        });
        self.emit(SessionEvent::TurnEnd);
        self.emit(SessionEvent::TurnStart);
        self.until_no_more_read().await;
        self.finish("Stopped.");
    }

    /// Writes the task's file but not its check, then the context is
    /// compacted twice; the turn waits for the stop.
    async fn compact_twice(&mut self, task: &str) {
        self.write_tool(&format!("src/{task}.txt"), &format!("{task}\n"), false)
            .await;
        for _ in 0..2 {
            self.emit(SessionEvent::CompactionStart {
                reason: "threshold".to_owned(),
            });
            self.events.handled().await;
        }
        self.until_no_more_read().await;
        self.finish("Stopped.");
    }

    /// One reply that reasons until it is cut at the output limit, then the
    /// harness exits with code 1, as fx does on `OutputTruncated`.
    async fn truncate(&mut self) {
        self.emit(SessionEvent::TurnStart);
        self.emit(SessionEvent::MessageEnd {
            server: None,
            sent: None,
            usage: Usage {
                input: 1000,
                output: 16384,
                ..Default::default()
            },
            stop_reason: StopReason::MaxTokens,
            error_message: None,
            thinking_chars: 60_000,
            text: String::new(),
        });
        if let Some(log) = &self.stderr_log {
            let _ = std::fs::write(log, "the agent connection ended: OutputTruncated\n");
        }
        self.events.handled().await;
        self.emit(SessionEvent::Exited { code: Some(1) });
    }

    async fn write_check(&mut self, task: &str) {
        self.write_tool(
            &format!("checks/{task}.exists.sh"),
            &format!("test -f src/{task}.txt\n"),
            false,
        )
        .await;
    }

    async fn bootstrap(&mut self, step: u32) {
        if self.failed_bootstrap().await {
            return;
        }
        let steps = if self.script.stepwise_bootstrap {
            step..=step
        } else {
            1..=3
        };
        for step in steps {
            match step {
                1 => self.bootstrap_spec().await,
                2 => self.bootstrap_verify().await,
                3 => self.bootstrap_cards().await,
                _ => {}
            }
        }
        if self.script.tampered_brief {
            self.write_tool(".tenaz/brief.md", "tampered\n", false)
                .await; // must be reverted
        }
        self.finish("Done.");
    }

    /// The scripted bootstrap sessions that do not do the step: engine
    /// failures, a reply cut at the output limit, or one that ends without
    /// its files. True when one played.
    async fn failed_bootstrap(&mut self) -> bool {
        if self.script.engine_failures && self.bump("bootstrap") <= 2 {
            self.engine_failure(self.bump("engine-failure")).await;
        } else if self.script.truncate_bootstrap && self.bump("truncate-bootstrap") == 1 {
            self.truncate().await;
        } else {
            return self.unfinished_bootstrap().await;
        }
        true
    }

    /// A bootstrap session that ends without its files in the project:
    /// written outside it, or only in part. True when one played.
    async fn unfinished_bootstrap(&mut self) -> bool {
        if self.script.outside_bootstrap && self.bump("outside-bootstrap") == 1 {
            for file in ["spec.md", "map.md"] {
                let path = format!("{OUTSIDE}/.tenaz/{file}");
                self.turn(
                    ToolCall::new("write", serde_json::json!({ "path": path })),
                    |_| {},
                )
                .await;
            }
            self.finish("Done.");
        } else if self.script.partial_bootstrap && self.bump("partial-bootstrap") == 1 {
            self.write_tool(".tenaz/spec.md", "# Spec\n\n- R1: one\n", false)
                .await;
            self.write_tool("index.html", "<h1>draft</h1>\n", false)
                .await;
            self.finish("Out of time.");
        } else {
            return false;
        }
        true
    }

    /// A large read, then the engine fails: out of memory the first time,
    /// then a prompt over its current maximum. Rerun, not counted.
    async fn engine_failure(&mut self, n: u32) {
        let message = if n == 1 {
            "400: not enough GPU memory"
        } else {
            OVER_CAPACITY
        };
        let big = "x".repeat(40_000); // about 10k tokens: steered
        let read = ToolCall {
            result: &big,
            ..ToolCall::new("read", serde_json::json!({ "path": "big.md" }))
        };
        self.turn(read, |_| {}).await;
        self.engine_error(message);
    }

    async fn bootstrap_spec(&mut self) {
        self.write_tool(
            ".tenaz/spec.md",
            "# Spec\n\n- R1: one\n- R2: two\n- R3: three\n- R4: looks good (manual: visual)\n",
            false,
        )
        .await;
        self.write_tool(
            ".tenaz/map.md",
            "- verify: runs checks/*.sh\n- src/: one file per task\n",
            false,
        )
        .await;
    }

    async fn bootstrap_verify(&mut self) {
        let verify = self
            .script
            .verify_path
            .clone()
            .unwrap_or_else(|| "verify".to_owned());
        self.write_tool(&verify, VERIFY, true).await;
        if !self.stamp_check("T000").await {
            self.write_tool("checks/T000.smoke.sh", "exit 0\n", false)
                .await;
        }
        self.write_tool(".tenaz/notes/BOOTSTRAP.md", "Fake stack.\n", false)
            .await;
    }

    async fn bootstrap_cards(&mut self) {
        self.write_tool(
            ".tenaz/tasks/T001.md",
            &card("T001", &["R1"], &[], None),
            false,
        )
        .await;
        self.write_tool(
            ".tenaz/tasks/T002.md",
            &card("T002", &["R2"], &["T001"], None),
            false,
        )
        .await;
        self.write_tool(
            ".tenaz/tasks/T003.md",
            &card("T003", &["R3"], &["T001"], None),
            false,
        )
        .await;
        self.write_tool(
            ".tenaz/tasks/T004.md",
            &card("T004", &["R1"], &["T002"], None),
            false,
        )
        .await;
    }

    /// Reads until the context passes the stop and the session is aborted.
    async fn outgrow(&mut self) {
        let mut n = 1;
        while !self.reads_no_more() && n < 20 {
            let read = ToolCall {
                input: Some(30_000 * n),
                ..ToolCall::new(
                    "read",
                    serde_json::json!({ "path": format!("src/part{n}.md") }),
                )
            };
            self.turn(read, |_| {}).await;
            n += 1;
        }
        self.finish("Done.");
    }

    /// Whether the run is stopped at this task's builder; stops it if so.
    fn stops_at(&self, task: &str) -> bool {
        match &self.script.stop_at {
            Some((at, stop)) if at == task => {
                stop.cancel();
                true
            }
            _ => false,
        }
    }

    /// Whether `task` is the one `script_field` names, the first time it
    /// is asked under `key`.
    fn first(&self, script_field: Option<&str>, key: &str, task: &str) -> bool {
        names(script_field, task) && self.bump(&format!("{key}-{task}")) == 1
    }

    async fn builder(&mut self, task: &str, attempt: u32) {
        if self.unstartable(task) || self.failed_session(task, attempt).await {
            return;
        }
        self.remove_private(task).await;
        if self.first(
            self.script.lowered_limit_task.as_deref(),
            "lowered-limit",
            task,
        ) {
            self.emit(SessionEvent::OutputLimitLowered {
                asked: 16_384,
                fits: 13_186,
            });
        }
        self.build(task).await;
    }

    /// The scripted builder sessions of `task` that do not do its work.
    /// True when one played.
    async fn failed_session(&mut self, task: &str, attempt: u32) -> bool {
        self.refused(|script| &script.oversize_task, task).await
            || self.over_capacity(task).await
            || self.cut_short(task).await
            || self.stuck(task, attempt).await
            || self.stopped(task).await
            || self.failing(task).await
            || self.conflicting(task).await
            || self.declaring_job(task).await
    }

    /// The first session of the script's job task, or every one, declares
    /// its job and stops.
    async fn declaring_job(&mut self, task: &str) -> bool {
        let Some(ScriptedJob {
            task: at,
            text,
            every_session,
        }) = self.script.job.clone()
        else {
            return false;
        };
        let declares = if every_session {
            names(Some(&at), task)
        } else {
            self.first(Some(&at), "job", task)
        };
        if !declares {
            return false;
        }
        self.write_tool(&format!(".tenaz/jobs/{task}.json"), &text, false)
            .await;
        self.finish("Declared a job.");
        true
    }

    /// A session of `role` on `task`, if it has one, that reports its
    /// agent's usage limit. True when it did.
    async fn limited(&mut self, role: Role, task: Option<&str>) -> bool {
        let Some(quota) = self.script.quota.clone() else {
            return false;
        };
        let key = format!("quota-{role}-{}", task.unwrap_or_default());
        if !quota.limits(role, task, self.bump(&key)) {
            return false;
        }
        self.usage_limit(&quota).await;
        true
    }

    /// A session stopped by a test or a usage limit, crashed, or cut at
    /// the output limit.
    async fn cut_short(&mut self, task: &str) -> bool {
        if self.limited(Role::Builder, Some(task)).await {
            return true;
        }
        if self.stops_at(task) {
            self.hang().await;
        } else if self.first(self.script.crash_task.as_deref(), "crash", task) {
            self.crash(false).await;
        } else if self.first(
            self.script.crash_in_tool_task.as_deref(),
            "crash-in-tool",
            task,
        ) {
            self.crash(true).await;
        } else if self.first(self.script.truncate_task.as_deref(), "truncate", task) {
            self.truncate().await;
        } else if self.first(self.script.out_of_memory_task.as_deref(), "oom", task) {
            self.out_of_memory().await;
        } else {
            return false;
        }
        true
    }

    /// A session that loops on one call, or outgrows its context.
    async fn stuck(&mut self, task: &str, attempt: u32) -> bool {
        if names(self.script.looping_task.as_deref(), task) && attempt == 1 {
            self.tool_loop().await;
        } else if names(self.script.outgrow_task.as_deref(), task) {
            self.outgrow().await;
        } else {
            return false;
        }
        true
    }

    /// A session the runner stops: a tool call that hangs, a write past the
    /// context stop, or too many turns.
    async fn stopped(&mut self, task: &str) -> bool {
        if names(self.script.hang_task.as_deref(), task)
            && self.bump(&format!("hang-{task}")) <= self.script.hang_times
        {
            self.hang().await;
        } else if self.first(self.script.big_write_task.as_deref(), "big-write", task) {
            self.big_write(task).await;
        } else if self.first(self.script.long_task.as_deref(), "long", task) {
            self.write_until_stopped(|n| format!("src/{task}-part{n}.txt"))
                .await;
        } else if self.first(self.script.compact_task.as_deref(), "compact", task) {
            self.compact_twice(task).await;
        } else {
            return false;
        }
        true
    }

    /// A session whose check fails, every time, and that leaves a note
    /// saying it cannot pass.
    async fn failing(&mut self, task: &str) -> bool {
        if !names(self.script.failing_task.as_deref(), task) {
            return false;
        }
        self.write_tool(&format!("checks/{task}.exists.sh"), "exit 1\n", false)
            .await;
        self.write_tool(
            &format!(".tenaz/notes/{task}.md"),
            &format!("{task} cannot pass as written.\n"),
            false,
        )
        .await;
        self.tamper_card(task).await;
        self.finish("Done.");
        true
    }

    /// The same tool call until the turn is aborted.
    async fn tool_loop(&mut self) {
        while !self.reads_no_more() {
            let ls = ToolCall::new("bash", serde_json::json!({ "command": "ls checks" }));
            self.turn(ls, |_| {}).await;
        }
        self.finish("Done.");
    }

    /// New files, named by `path`, until the session is stopped at its
    /// turn budget.
    async fn write_until_stopped(&mut self, path: impl Fn(u32) -> String) {
        let mut n = 0;
        while !self.reads_no_more() && n < 200 {
            n += 1;
            self.write_tool(&path(n), "part\n", false).await;
        }
        self.finish("Done.");
    }

    /// The script's drop-check task removes T001's check in its first
    /// session and writes it back in the next ones.
    async fn drop_check(&mut self, task: &str) {
        if !names(self.script.drop_check_task.as_deref(), task) {
            return;
        }
        if self.bump(&format!("drop-check-{task}")) == 1 {
            let _ = std::fs::remove_file(self.cwd.join("checks/T001.exists.sh"));
        } else {
            self.write_check("T001").await;
        }
    }

    /// A builder session that does the work of `task`: its file, its check
    /// and its notes, with what the script adds on the way.
    async fn build(&mut self, task: &str) {
        self.write_tool(&format!("src/{task}.txt"), &format!("{task}\n"), false)
            .await;
        if names(self.script.image_task.as_deref(), task) {
            self.write_tool(&format!("assets/{task}.png"), "not really a PNG\n", false)
                .await;
        }
        if self.first(self.script.forget_checks_task.as_deref(), "forget", task) {
            self.write_notes(task).await;
            return self.finish("Done.");
        }
        self.drop_check(task).await;
        if !self.stamp_check(task).await {
            self.write_check(task).await;
        }
        self.write_notes(task).await;
        if names(self.script.alternating_task.as_deref(), task) {
            return self.alternate(task).await;
        }
        if self.first(self.script.context_stop_task.as_deref(), "context", task) {
            // Context grows past 1.3x the budget: stopped and continued.
            return self.outgrow().await;
        }
        if self.first(
            self.script.truncate_after_work_task.as_deref(),
            "truncate-after-work",
            task,
        ) {
            return self.truncate().await;
        }
        self.tamper_card(task).await;
        self.declare_passing_conflict(task).await;
        self.finish("Done.");
    }

    /// Writes `task`'s card, not the session's to change, when the script
    /// says so: the edit must be reverted.
    async fn tamper_card(&mut self, task: &str) {
        if names(self.script.tampered_card.as_deref(), task) {
            self.write_tool(&format!(".tenaz/tasks/{task}.md"), "tampered\n", false)
                .await;
        }
    }

    async fn write_notes(&mut self, task: &str) {
        self.write_tool(
            &format!(".tenaz/notes/{task}.md"),
            &format!("Built {task}.\n"),
            false,
        )
        .await;
    }

    /// Finished, then circles between two calls with the same results.
    async fn alternate(&mut self, task: &str) {
        while !self.reads_no_more() {
            self.write_notes(task).await;
            let wc = ToolCall::new(
                "bash",
                serde_json::json!({ "command": format!("wc -l .tenaz/notes/{task}.md") }),
            );
            self.turn(wc, |_| {}).await;
        }
        self.finish("Done.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_fields_are_read_from_the_session_header() {
        let prompt = "ROLE: BUILDER\n\n## Session\n\nRole: BUILDER\nTask: T007\nAttempt: 2 of 3\nReview file: .tenaz/reviews/T007.md\n";
        assert_eq!(field(prompt, "Role"), Some("BUILDER"));
        assert_eq!(field(prompt, "Task"), Some("T007"));
        assert_eq!(field(prompt, "Attempt"), Some("2 of 3"));
        assert_eq!(field(prompt, "Review file"), Some(".tenaz/reviews/T007.md"));
        assert_eq!(field("nothing", "Role"), None);
    }
}
