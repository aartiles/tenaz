//! One session, start to journal record: bookkeeping, the harness run,
//! the reverts of out-of-role changes, and the record.

use crate::effort::SessionEffort;
use crate::ledger::{HarnessKind, Inflight, JournalRecord, ServedBy, SessionRecord};
use crate::memory::MemoryWindow;
use crate::metrics::{RequestRecord, engine_summary};
use crate::orchestrator::phases::PlannerSession;
use crate::orchestrator::{RunError, Runner, take_run_lock};
use crate::ownership;
use crate::ports::{SessionModel, Vcs};
use crate::project::prompt_name;
use crate::role::Role;
use crate::session::SessionMetrics;
use crate::task::TaskId;
use crate::watchdog::WatchConfig;

use super::{HarnessRun, SessionCtx, SessionResult};

/// A session as it started.
struct Started<'a> {
    label: String,
    role: Role,
    ctx: &'a SessionCtx,
    prompt: &'a str,
    model: SessionModel,
    /// The endpoint the session is served by, when not the run's engine.
    endpoint: Option<String>,
    /// The harness the session runs in, when not the run's (ADR 0054).
    harness: Option<HarnessKind>,
    /// Whether the run counts its tokens (ADR 0054).
    metered: bool,
    watch: WatchConfig,
}

/// What a finished session left besides its metrics.
struct Left {
    requests: Vec<RequestRecord>,
    memory: Option<MemoryWindow>,
    reverted: Vec<String>,
}

impl Runner {
    /// One session, start to journal record.
    pub(super) async fn session_once(
        &mut self,
        role: Role,
        prompt: &str,
        ctx: &SessionCtx,
    ) -> Result<SessionResult, RunError> {
        let started = self.start_session(role, prompt, ctx).await?;
        let (metrics, requests) = self
            .run_harness(HarnessRun {
                label: &started.label,
                role: Some(started.role),
                prompts: &[started.prompt.to_owned()],
                cwd: self.project.root().to_path_buf(),
                model: started.model.clone(),
                endpoint: started.endpoint.clone(),
                watch: Some(started.watch),
                persist: true,
                builder_task: started
                    .ctx
                    .task
                    .as_ref()
                    .filter(|_| started.role == Role::Builder),
                planner: started
                    .ctx
                    .planner_before
                    .as_ref()
                    .map(|before| PlannerSession {
                        role: started.role,
                        before,
                    }),
            })
            .await?;
        let left = self.after_harness(&started, requests).await?;
        let record = session_record(&started, &metrics, left);
        self.end_session(&record, &metrics)?;
        Ok(SessionResult { record, metrics })
    }

    /// Commits what is left before the session, marks it in flight, keeps
    /// its prompt, and sets its watch, effort and memory sampling.
    async fn start_session<'a>(
        &mut self,
        role: Role,
        prompt: &'a str,
        ctx: &'a SessionCtx,
    ) -> Result<Started<'a>, RunError> {
        if !self.deps.vcs.changed_paths()?.is_empty() {
            self.deps
                .vcs
                .commit_all(&format!("tenaz: bookkeeping before {role}"))?;
        }
        let label = self.ledger.next_label(role, ctx.task.as_ref());
        self.ledger.inflight = Some(Inflight {
            label: label.clone(),
            role,
            task: ctx.task.clone(),
            started_at: self.now(),
        });
        self.save()?;
        self.project.write_private(&prompt_name(&label), prompt)?;
        self.log(&format!("Session {label} started"));
        let model = self.ledger.config.model_for(role);
        let endpoint = self.endpoint_of(role);
        let harness = self.ledger.config.own_harness(role);
        let metered = self.ledger.config.metered(role);
        let watch = WatchConfig {
            turns: ctx.turns.unwrap_or(self.params.turn_budget),
            context_tokens: self.ledger.role_budget_tokens(role, ctx.context_tokens),
            idle: role.edits_code(),
            wrap_up: role.wrap_up(),
        };
        // An unmetered agent's requests are not the proxy's to set: the
        // dial is cleared, not left at the last session's (ADR 0054).
        if !metered {
            self.clear_effort();
        } else if self.set_effort(&model, self.ledger.lowers_effort_for(role)) {
            self.log(&format!("  {}", lowered_effort_note(&label)));
        }
        if let Some(sampler) = &self.sampler {
            sampler.begin(&label).await;
        }
        Ok(Started {
            label,
            role,
            ctx,
            prompt,
            model,
            endpoint,
            harness,
            metered,
            watch,
        })
    }

    /// Clears the engine proxy's effort, for a session whose requests are
    /// not the proxy's to set.
    fn clear_effort(&self) {
        if let Some(dial) = &self.deps.effort {
            dial.set(None);
        }
    }

    /// Sets the engine proxy's effort for a session of `model`, one step
    /// lower when `step_down` asks for it; true when it is lowered (`off`,
    /// `minimal` and `low` have no lower step).
    pub(crate) fn set_effort(&self, model: &SessionModel, step_down: bool) -> bool {
        let Some(dial) = &self.deps.effort else {
            return false;
        };
        let effort = SessionEffort::for_session(model.thinking.as_deref(), step_down);
        let lowered = effort.as_ref().is_some_and(|e| e.lowered);
        dial.set(effort);
        lowered
    }

    /// What the session left once its harness ended: the memory window,
    /// the reverts of out-of-role changes, and its requests.
    async fn after_harness(
        &mut self,
        started: &Started<'_>,
        requests: Vec<RequestRecord>,
    ) -> Result<Left, RunError> {
        let memory = match &self.sampler {
            Some(sampler) => sampler.end().await,
            None => None,
        };
        self.keep_run_lock(&started.label)?;
        self.note_private_removed(started)?;
        let reverted = self.enforce_ownership(started.role, started.ctx.task.as_ref())?;
        self.note_builder_reverts(started, &reverted);
        self.check_skills()?;
        if !reverted.is_empty() {
            self.log(&format!(
                "  {}: reverted out-of-role changes: {}",
                started.label,
                reverted.join(", ")
            ));
        }
        Ok(Left {
            requests,
            memory,
            reverted,
        })
    }

    /// Notes a session that removed the private folder, or its prompts:
    /// the prompt written there when it started is gone. The folder is out
    /// of the project (ADR 0040), so only a command that names it reaches
    /// it. The prompt is written again (which makes the folder again), then
    /// the journal and the log say so. Each harness writes its own files
    /// there before its next session; the session's logs and the harness's
    /// state may be lost.
    fn note_private_removed(&mut self, started: &Started<'_>) -> Result<(), RunError> {
        let prompt = prompt_name(&started.label);
        if self.project.private_path(&prompt).exists() {
            return Ok(());
        }
        self.project.write_private(&prompt, started.prompt)?;
        self.journal(JournalRecord::PrivateRemoved {
            label: started.label.clone(),
        });
        self.log(&format!(
            "  {}: the prompt Tenaz wrote in {} is gone: the session removed the folder, or that much of it. Tenaz wrote the prompt again; the session's logs and what the harness kept there may be lost",
            started.label,
            self.project.private_dir().display()
        ));
        Ok(())
    }

    /// Takes the run lock again when a session removed its file, so that
    /// another `tenaz run` cannot start; one that took it meanwhile stops
    /// this run, which leaves the ledger to it.
    fn keep_run_lock(&mut self, label: &str) -> Result<(), RunError> {
        let held = self
            .lock
            .as_ref()
            .is_none_or(|lock| lock.is_at(&self.project.run_lock_path()));
        if held {
            return Ok(());
        }
        match take_run_lock(&self.project) {
            Ok(lock) => self.lock = Some(lock),
            Err(error @ RunError::Precondition(_)) => {
                let lost = format!(
                    "this run stopped: the run lock's file was removed during {label}, and another run took the lock ({error})"
                );
                self.log(&format!("  {lost}"));
                return Err(RunError::LockLost(lost));
            }
            Err(other) => return Err(other),
        }
        self.log(&format!(
            "  {label}: the run lock's file in {} was removed; Tenaz took the lock again",
            self.project.private_dir().display()
        ));
        Ok(())
    }

    /// Journals the session, clears it from flight, and logs how it ended.
    fn end_session(
        &mut self,
        record: &SessionRecord,
        metrics: &SessionMetrics,
    ) -> Result<(), RunError> {
        self.journal(JournalRecord::Session(record.clone()));
        self.ledger.inflight = None;
        self.ledger
            .note_output_limit(record.role, metrics.output_truncated());
        self.save()?;
        self.log(&format!(
            "Session {} {} after {} turns, peak context {}",
            record.label,
            outcome(
                record.ok,
                metrics,
                self.ledger.config.served_by(record.role)
            ),
            metrics.turns,
            metrics.context_peak
        ));
        Ok(())
    }

    /// Keeps what a builder session of the current task had reverted, so
    /// the task's later builder sessions are told.
    fn note_builder_reverts(&mut self, started: &Started<'_>, reverted: &[String]) {
        if started.role != Role::Builder {
            return;
        }
        if let Some(current) = self
            .ledger
            .current
            .as_mut()
            .filter(|c| started.ctx.task.as_ref() == Some(&c.task))
        {
            current.note_reverted(reverted);
        }
    }

    /// Reverts the changes a session left where its role may not write.
    fn enforce_ownership(
        &self,
        role: Role,
        task: Option<&TaskId>,
    ) -> Result<Vec<String>, RunError> {
        let vcs = self.deps.vcs.as_ref();
        let changed = vcs.changed_paths()?;
        let reverted = ownership::partition(
            role,
            changed.iter().map(String::as_str),
            task,
            &RepoView(vcs),
        );
        for path in &reverted {
            vcs.revert_path(path)?;
        }
        Ok(reverted)
    }
}

/// The journal record of a session that `started` and ended with
/// `metrics`, leaving `left`.
fn session_record(started: &Started<'_>, metrics: &SessionMetrics, left: Left) -> SessionRecord {
    SessionRecord {
        label: started.label.clone(),
        role: started.role,
        model: Some(started.model.name.clone()),
        endpoint: started.endpoint.clone(),
        harness: started.harness,
        metered: started.metered,
        task: started.ctx.task.clone(),
        attempt: started.ctx.attempt,
        ok: metrics.ok(),
        abort_reason: metrics.abort_reason.clone(),
        exit_code: metrics.exit_code,
        last_stop_reason: metrics.last_stop_reason.clone(),
        turns: metrics.turns,
        tool_calls: metrics.tool_calls,
        writes: metrics.writes,
        outside_writes: metrics.outside_writes.clone(),
        usage: metrics.usage,
        reasoning_chars: metrics.reasoning_chars,
        context_peak: metrics.context_peak,
        context_budget: started.watch.context_tokens,
        compactions: metrics.compactions,
        provider_errors: metrics.provider_errors,
        capacity_limits: metrics.capacity_limits.clone(),
        image_refusal: metrics.image_refusal.clone(),
        request_refusal: metrics.request_refusal.clone(),
        big_outputs: metrics.big_outputs,
        watchdog: metrics.events.clone(),
        reverted: left.reverted,
        prompt_chars: started.prompt.len(),
        duration_ms: metrics.duration_ms,
        engine: engine_summary(&left.requests),
        memory: left.memory,
        harness_exit: metrics.harness_exit.clone(),
    }
}

/// How a session that was `ok` (or not) ended, for its log line. Out of
/// memory is that of what `served_by` names: the engine or an endpoint
/// (ADR 0049). A subscription agent's vendor serves no model Tenaz
/// knows the memory of, so its session says why it stopped instead.
fn outcome(ok: bool, metrics: &SessionMetrics, served_by: ServedBy<'_>) -> String {
    if ok {
        return "settled".to_owned();
    }
    let out_of_memory = metrics.engine_out_of_memory && metrics.abort_reason.is_none();
    let why = match served_by {
        ServedBy::Engine if out_of_memory => "engine out of memory".to_owned(),
        ServedBy::Endpoint(name) if out_of_memory => format!("endpoint {name} out of memory"),
        _ => metrics
            .stop_cause()
            .or_else(|| metrics.exit_code.map(|c| c.to_string()))
            .unwrap_or_default(),
    };
    format!("failed ({why})")
}

/// The repository facts the ownership rules need, read from git.
struct RepoView<'a>(&'a dyn Vcs);

impl ownership::RepoFacts for RepoView<'_> {
    fn in_head(&self, path: &str) -> bool {
        self.0.in_head(path)
    }
    fn head_content(&self, path: &str) -> Option<String> {
        self.0.head_content(path)
    }
}

/// The log line of a session that runs at a lower reasoning effort because
/// an earlier session of its role was cut at the output limit.
pub(crate) fn lowered_effort_note(label: &str) -> String {
    format!(
        "{label}: a reply of this role stopped at the output limit; this session reasons at a lower effort"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_session_settled() {
        assert_eq!(
            outcome(true, &SessionMetrics::default(), ServedBy::Engine),
            "settled"
        );
    }

    #[test]
    fn a_failed_session_says_why_it_stopped() {
        let metrics = SessionMetrics {
            abort_reason: Some("loop".to_owned()),
            exit_code: Some(1),
            ..Default::default()
        };
        assert_eq!(outcome(false, &metrics, ServedBy::Engine), "failed (loop)");
    }

    #[test]
    fn a_failed_session_with_no_reason_gives_its_exit_code() {
        let metrics = SessionMetrics {
            exit_code: Some(1),
            ..Default::default()
        };
        assert_eq!(outcome(false, &metrics, ServedBy::Engine), "failed (1)");
    }

    #[test]
    fn a_failed_session_that_says_nothing_gives_no_reason() {
        assert_eq!(
            outcome(false, &SessionMetrics::default(), ServedBy::Engine),
            "failed ()"
        );
    }

    #[test]
    fn a_failed_session_with_no_abort_reason_gives_its_last_stop() {
        let metrics = SessionMetrics {
            last_stop_reason: Some(crate::session::StopReason::Error),
            exit_code: Some(1),
            ..Default::default()
        };
        assert_eq!(outcome(false, &metrics, ServedBy::Engine), "failed (error)");
    }

    /// In the Lotion Pump run such sessions read "failed (toolUse)": fx
    /// exited after the engine failed, mid tool-use turn.
    #[test]
    fn a_session_whose_engine_ran_out_of_memory_says_so() {
        let metrics = SessionMetrics {
            last_stop_reason: Some(crate::session::StopReason::ToolUse),
            engine_out_of_memory: true,
            exit_code: Some(1),
            ..Default::default()
        };
        assert_eq!(
            outcome(false, &metrics, ServedBy::Engine),
            "failed (engine out of memory)"
        );
        assert_eq!(
            outcome(false, &metrics, ServedBy::Endpoint("cloud")),
            "failed (endpoint cloud out of memory)"
        );
        let aborted = SessionMetrics {
            abort_reason: Some("loop".to_owned()),
            ..metrics
        };
        assert_eq!(outcome(false, &aborted, ServedBy::Engine), "failed (loop)");
    }

    /// A subscription agent's vendor is no engine whose memory Tenaz knows:
    /// its failed session says how it stopped, whatever its error said.
    #[test]
    fn an_agent_s_failed_session_gives_its_stop_even_when_out_of_memory() {
        let metrics = SessionMetrics {
            last_stop_reason: Some(crate::session::StopReason::ToolUse),
            engine_out_of_memory: true,
            exit_code: Some(1),
            ..Default::default()
        };
        assert_eq!(
            outcome(false, &metrics, ServedBy::Agent(HarnessKind::Codex)),
            "failed (toolUse)"
        );
    }

    #[test]
    fn the_record_takes_its_context_from_the_start_and_what_was_left() {
        let ctx = SessionCtx {
            task: TaskId::parse("T004").ok(),
            attempt: Some(2),
            ..Default::default()
        };
        let started = Started {
            label: "007-builder-T004".to_owned(),
            role: Role::Builder,
            ctx: &ctx,
            prompt: "build it",
            model: SessionModel {
                name: "p/m".to_owned(),
                id: "m".to_owned(),
                context_window: 65536,
                supports_images: false,
                thinking: None,
            },
            endpoint: Some("cloud".to_owned()),
            harness: Some(HarnessKind::Codex),
            metered: false,
            watch: WatchConfig {
                turns: 40,
                context_tokens: 32_000,
                idle: true,
                wrap_up: Role::Builder.wrap_up(),
            },
        };
        let left = Left {
            requests: Vec::new(),
            memory: None,
            reverted: vec!["README.md".to_owned()],
        };
        let settled = SessionMetrics {
            settled: true,
            exit_code: Some(0),
            ..Default::default()
        };
        let record = session_record(&started, &settled, left);
        assert_eq!(
            (record.context_budget, record.prompt_chars, record.attempt),
            (32_000, 8, Some(2))
        );
        assert_eq!(record.model.as_deref(), Some("p/m"));
        assert_eq!(record.endpoint.as_deref(), Some("cloud"));
        assert_eq!(record.harness, Some(HarnessKind::Codex));
        assert!(!record.metered);
        assert_eq!(record.task, ctx.task);
        assert_eq!(record.reverted, ["README.md"]);
        assert!(record.ok);
    }
}
