//! One ACP session: the connection runs in its own task; commands go in,
//! session events come out.

use std::collections::HashMap;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ClientCapabilities, FileSystemCapabilities, Implementation,
    InitializeRequest, InitializeResponse, McpServer, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification,
};
use agent_client_protocol::util::MatchDispatch;
use agent_client_protocol::{Agent, Client, ConnectionTo, DynConnectTo, Responder, SessionMessage};
use async_trait::async_trait;
use tenaz_core::ports::{HarnessError, PermissionDecision, Session, SessionExit, SessionSpec};
use tenaz_core::session::{SessionEvent, StopReason, Usage};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::translate::{Translator, choose_option, thought_text};

/// What the engine proxy saw: one request's usage and why the engine
/// stopped, or an engine error.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineObservation {
    Completed {
        usage: Usage,
        stop_reason: StopReason,
        /// The engine's own figures for the request, when it reported them.
        server: Option<tenaz_core::session::ServerTimings>,
        /// What the request asked for, as the proxy forwarded it.
        sent: Option<Box<tenaz_core::session::RequestSettings>>,
    },
    Error {
        message: String,
    },
    /// The proxy refused the agent's request to summarize its conversation.
    CompactionRefused,
    /// The proxy sent a request again with the output limit the engine
    /// had room for: the request goes on, so its turn does not end.
    OutputLimitLowered {
        asked: u64,
        fits: u64,
    },
}

/// The runner's stop reason for an OpenAI-style `finish_reason`. Without
/// one, the agent is assumed to carry on (a tool call), as fx does.
pub fn stop_reason_for_finish(finish_reason: Option<&str>) -> StopReason {
    match finish_reason {
        None | Some("tool_calls" | "function_call") => StopReason::ToolUse,
        Some("stop") => StopReason::Stop,
        Some("length") => StopReason::MaxTokens,
        Some(other) => StopReason::Other(other.to_owned()),
    }
}

/// What a session reads of the engine and the agent: the proxy's
/// observations, when it has a feed; the translator, which reads the
/// agent's own figures; and what tells the agent's usage limit from its
/// other errors (ADR 0054).
pub(crate) struct Figures {
    pub feed: Option<broadcast::Receiver<EngineObservation>>,
    pub translator: Translator,
    pub usage_limit: Option<crate::UsageLimitCheck>,
}

/// Fan-out of proxy observations to the open sessions.
pub type ObservationFeed = broadcast::Sender<EngineObservation>;

enum Command {
    Prompt(String),
    Steer(String),
    Abort,
    Permission { id: String, allow: bool },
    Close(oneshot::Sender<()>),
}

pub(crate) struct AcpSession {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::UnboundedReceiver<SessionEvent>,
    raw_log: Option<std::path::PathBuf>,
    stderr_log: Option<std::path::PathBuf>,
    task: Option<tokio::task::JoinHandle<Result<(), agent_client_protocol::Error>>>,
}

impl AcpSession {
    pub(crate) async fn open(
        transport: DynConnectTo<Client>,
        spec: SessionSpec,
        mcp_servers: Vec<McpServer>,
        meta: Option<serde_json::Map<String, serde_json::Value>>,
        figures: Figures,
    ) -> Result<Self, HarnessError> {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let cwd = spec.cwd.clone();
        let thinking = ThinkingLog::open(spec.thinking_log.as_deref());
        let usage_limit = figures.usage_limit;
        // Kept past the connection, so a usage limit in the error that
        // ends it comes before the end of the events.
        let quota_events = event_tx.clone();
        let task = tokio::spawn(async move {
            let mut ready = Some(ready_tx);
            let mut command_rx = Some(command_rx);
            let ended = Client
                .builder()
                .name("tenaz")
                .connect_with(transport, async |cx| {
                    let steering = match cx.send_request(initialize_request()).block_task().await {
                        Ok(response) => advertises_steering(&response),
                        Err(error) => {
                            if let Some(ready) = ready.take() {
                                let _ = ready.send(Err(format!("initialize: {error}")));
                            }
                            return Err(error);
                        }
                    };
                    let mut request = NewSessionRequest::new(cwd.clone()).mcp_servers(mcp_servers);
                    if let Some(meta) = meta {
                        request = request.meta(meta);
                    }
                    let mut session = match cx.build_session_from(request).block_task().start_session().await {
                        Ok(session) => session,
                        Err(error) => return Err(refused(&mut ready, usage_limit.as_ref(), error)),
                    };
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Ok(()));
                    }
                    let mut state = Running { translator: figures.translator, pending: HashMap::new(), request_seen: false, prompting: false, steering, events: event_tx, thinking };
                    let Some(mut commands) = command_rx.take() else {
                        return Ok(());
                    };
                    let mut observations = figures.feed;
                    loop {
                        // Biased, in causal order: a prompt is sent before the
                        // engine requests it causes, and the proxy observes a
                        // request before the agent can finish the prompt, so
                        // a queued observation must not land after `Settled`.
                        tokio::select! {
                            biased;
                            command = commands.recv() => match command {
                                None | Some(Command::Close(_)) => {
                                    if let Some(Command::Close(done)) = command {
                                        let _ = done.send(());
                                    }
                                    return Ok(());
                                }
                                Some(Command::Prompt(text)) => {
                                    state.request_seen = false;
                                    state.emit(SessionEvent::TurnStart);
                                    match session.send_prompt(text) {
                                        Ok(()) => state.prompting = true,
                                        Err(error) => {
                                            state.emit(SessionEvent::PromptRejected { reason: error.to_string() });
                                            state.emit(SessionEvent::Settled { aborted: true });
                                        }
                                    }
                                }
                                Some(Command::Steer(text)) => state.steer(&cx, session.session_id().clone(), text),
                                Some(Command::Abort) => {
                                    let _ = cx.send_notification(CancelNotification::new(session.session_id().clone()));
                                }
                                Some(Command::Permission { id, allow }) => state.answer(&id, allow),
                            },
                            observation = recv_observation(&mut observations) => state.observe(observation),
                            message = session.read_update() => match message {
                                Err(error) => return Err(error),
                                Ok(SessionMessage::StopReason(stop)) => {
                                    state.prompting = false;
                                    state.thinking.end_request(&format!("prompt ended: {stop:?}"));
                                    let events = state.translator.prompt_end(stop, state.request_seen);
                                    state.emit_all(events);
                                }
                                Ok(SessionMessage::SessionMessage(dispatch)) => {
                                    let state_ref = &mut state;
                                    MatchDispatch::new(dispatch)
                                        .if_notification(async |notification: SessionNotification| {
                                            if let Some(text) = thought_text(&notification.update) {
                                                state_ref.thinking.push(text);
                                            }
                                            let events = state_ref.translator.update(&notification.update);
                                            state_ref.emit_all(events);
                                            Ok(())
                                        })
                                        .await
                                        .if_request(async |request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse>| {
                                            let id = request.tool_call.tool_call_id.to_string();
                                            state_ref.pending.insert(id, (responder, request.options.clone()));
                                            let events = state_ref.translator.permission_events(&request);
                                            state_ref.emit_all(events);
                                            Ok(())
                                        })
                                        .await
                                        .otherwise_ignore()?;
                                }
                                _ => {}
                            },
                        }
                    }
                })
                .await;
            let opening = Opening {
                ready: ready.take(),
                commands: command_rx.take(),
            };
            report_usage_limit(ended, usage_limit.as_ref(), &quota_events, opening).await
        });
        match ready_rx.await {
            Ok(Ok(())) => Ok(Self {
                commands,
                events,
                raw_log: spec.raw_log,
                stderr_log: spec.stderr_log,
                task: Some(task),
            }),
            Ok(Err(message)) => Err(HarnessError::Spawn(message)),
            Err(_) => Err(HarnessError::Spawn(never_started(task).await)),
        }
    }
}

/// Why the connection `task` ended before its session started, once it
/// has.
async fn never_started(
    task: tokio::task::JoinHandle<Result<(), agent_client_protocol::Error>>,
) -> String {
    match task.await {
        Ok(Err(error)) => error.to_string(),
        Ok(Ok(())) => "the agent connection ended before the session started".to_owned(),
        Err(join) => join.to_string(),
    }
}

/// The `initialize` request: no file system or terminal of the client's.
fn initialize_request() -> InitializeRequest {
    let capabilities = ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(false)
            .write_text_file(false))
        .terminal(false);
    InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(capabilities)
        .client_info(Implementation::new("tenaz", env!("CARGO_PKG_VERSION")))
}

/// `error`, which refused `session/new`, after the opening is told,
/// unless `check` finds a usage limit in it: that is reported once the
/// connection has ended ([`report_usage_limit`]).
fn refused(
    ready: &mut Option<oneshot::Sender<Result<(), String>>>,
    check: Option<&crate::UsageLimitCheck>,
    error: agent_client_protocol::Error,
) -> agent_client_protocol::Error {
    if limit_in(check, &error).is_none()
        && let Some(ready) = ready.take()
    {
        let _ = ready.send(Err(format!("session/new: {error}")));
    }
    error
}

/// What is left of a session's opening once its connection has ended:
/// both are still there when it never started.
struct Opening {
    ready: Option<oneshot::Sender<Result<(), String>>>,
    commands: Option<mpsc::UnboundedReceiver<Command>>,
}

/// After the connection ended with `ended`: when `check` finds a usage
/// limit in its error, reports it on `events`, so it comes before their
/// end. A session refused before it started then opens only to report it,
/// and ends cleanly when it is closed (ADR 0054).
async fn report_usage_limit(
    ended: Result<(), agent_client_protocol::Error>,
    check: Option<&crate::UsageLimitCheck>,
    events: &mpsc::UnboundedSender<SessionEvent>,
    opening: Opening,
) -> Result<(), agent_client_protocol::Error> {
    let Some(limit) = ended
        .as_ref()
        .err()
        .and_then(|error| limit_in(check, error))
    else {
        return ended;
    };
    let _ = events.send(SessionEvent::QuotaExhausted { limit });
    let (Some(ready), Some(commands)) = (opening.ready, opening.commands) else {
        return ended;
    };
    let _ = events.send(SessionEvent::Settled { aborted: true });
    let _ = ready.send(Ok(()));
    closed(commands).await;
    Ok(())
}

/// The usage limit `check` finds in `error`, as the agent sent it.
fn limit_in(
    check: Option<&crate::UsageLimitCheck>,
    error: &agent_client_protocol::Error,
) -> Option<tenaz_core::session::UsageLimit> {
    check.and_then(|check| check(&agent_error(error)))
}

/// `error` as the agent sent it: the ACP library wraps the `data` of an
/// error that passes through one of its tasks as
/// `{"spawned_at": ..., "data": <the agent's>}`, once per task. This
/// leans on the library's internals: `tests/usage_limit.rs` runs it
/// through the real library, so a version that changes the wrapping
/// fails there.
fn agent_error(error: &agent_client_protocol::Error) -> agent_client_protocol::Error {
    let mut data = error.data.clone();
    while let Some(inner) = data.as_ref().and_then(spawned_data) {
        data = Some(inner.clone()).filter(|inner| !inner.is_null());
    }
    let mut own = error.clone();
    own.data = data;
    own
}

/// The `data` inside one layer of the library's `{"spawned_at", "data"}`
/// wrapping; `None` when `value` is not that wrapping.
fn spawned_data(value: &serde_json::Value) -> Option<&serde_json::Value> {
    let wrapper = value.as_object()?;
    if wrapper.len() != 2 || !wrapper.contains_key("spawned_at") {
        return None;
    }
    wrapper.get("data")
}

/// Waits until the session is closed, or dropped, answering nothing:
/// for a session that only reports why it could not start.
async fn closed(mut commands: mpsc::UnboundedReceiver<Command>) {
    while let Some(command) = commands.recv().await {
        if let Command::Close(done) = command {
            let _ = done.send(());
            return;
        }
    }
}

/// Whether the agent advertised fx's steering extension
/// (`agentCapabilities._meta.fx.steering`, `true` in fx 0.0.14).
fn advertises_steering(response: &InitializeResponse) -> bool {
    response
        .agent_capabilities
        .meta
        .as_ref()
        .and_then(|meta| meta.get("fx"))
        .and_then(|fx| fx.get("steering"))
        .is_some_and(|steering| steering.as_bool().unwrap_or(!steering.is_null()))
}

/// The `_meta` that marks a `session/prompt` as a steer for fx.
fn steer_meta() -> serde_json::Map<String, serde_json::Value> {
    let mut meta = serde_json::Map::new();
    meta.insert("fx".to_owned(), serde_json::json!({ "steer": true }));
    meta
}

/// fx's steer: a text `session/prompt` with `_meta.fx.steer: true`, applied
/// at the next safe model boundary; its response completes with the active
/// turn. It goes around `ActiveSession::send_prompt` so that response is
/// only logged and never becomes a second `Settled` for the turn.
fn send_steer(
    cx: &ConnectionTo<Agent>,
    session_id: SessionId,
    text: String,
) -> Result<(), agent_client_protocol::Error> {
    let request = PromptRequest::new(session_id, vec![text.into()]).meta(steer_meta());
    cx.send_request(request)
        .on_receiving_result(async |result| {
            match result {
                Ok(response) => {
                    tracing::debug!(stop_reason = ?response.stop_reason, "steer prompt completed");
                }
                Err(error) => tracing::warn!(%error, "steer prompt failed"),
            }
            Ok(())
        })
}

/// Per-connection state inside the task.
struct Running {
    translator: Translator,
    pending: HashMap<
        String,
        (
            Responder<RequestPermissionResponse>,
            Vec<agent_client_protocol::schema::v1::PermissionOption>,
        ),
    >,
    request_seen: bool,
    /// A prompt has been sent and its response has not arrived.
    prompting: bool,
    /// The agent accepts fx steer prompts.
    steering: bool,
    events: mpsc::UnboundedSender<SessionEvent>,
    thinking: ThinkingLog,
}

/// The model's reasoning text, appended to the session's thinking log as it
/// arrives, with a line after each model request that had any. Buffered;
/// what is left is written when the session task ends, even when it is cut.
struct ThinkingLog {
    file: Option<std::io::BufWriter<std::fs::File>>,
    in_request: bool,
}

impl ThinkingLog {
    fn open(path: Option<&std::path::Path>) -> Self {
        let file = path.and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|error| tracing::warn!(%error, path = %path.display(), "cannot open the thinking log"))
                .ok()
        });
        Self {
            file: file.map(std::io::BufWriter::new),
            in_request: false,
        }
    }

    fn push(&mut self, text: &str) {
        if let Some(file) = &mut self.file {
            let _ = std::io::Write::write_all(file, text.as_bytes());
            self.in_request = true;
        }
    }

    /// Closes the current request's reasoning, if it had any.
    fn end_request(&mut self, note: &str) {
        if !std::mem::take(&mut self.in_request) {
            return;
        }
        if let Some(file) = &mut self.file {
            let _ = std::io::Write::write_all(
                file,
                format!("\n\n--- end of request ({note}) ---\n\n").as_bytes(),
            );
            let _ = std::io::Write::flush(file);
        }
    }
}

impl Running {
    /// Sends `text` as fx's steer for `session`, when the agent advertises
    /// it and a prompt is in flight; otherwise drops it.
    fn steer(&self, cx: &ConnectionTo<Agent>, session: SessionId, text: String) {
        if !self.steering {
            tracing::debug!("steer dropped: the agent does not advertise fx steering");
        } else if !self.prompting {
            tracing::debug!("steer dropped: no prompt in flight");
        } else if let Err(error) = send_steer(cx, session, text) {
            tracing::warn!(%error, "steer prompt could not be sent");
        }
    }

    fn emit(&self, event: SessionEvent) {
        let _ = self.events.send(event);
    }

    fn emit_all(&self, events: Vec<SessionEvent>) {
        for event in events {
            self.emit(event);
        }
    }

    /// What the proxy saw of a model request: an ended one gives its turn's
    /// events, then a new turn; a refused compaction or a lowered output
    /// limit only its event, while the request goes on.
    fn observe(&mut self, observation: EngineObservation) {
        self.request_seen = true;
        let events = match observation {
            EngineObservation::Completed {
                usage,
                stop_reason,
                server,
                sent,
            } => {
                self.thinking
                    .end_request(&format!("{stop_reason:?}, {} output tokens", usage.output));
                self.translator
                    .request_end(usage, stop_reason, None, server, sent.map(|s| *s))
            }
            EngineObservation::OutputLimitLowered { asked, fits } => {
                self.emit(SessionEvent::OutputLimitLowered { asked, fits });
                return;
            }
            EngineObservation::CompactionRefused => {
                self.thinking.end_request("compaction refused");
                self.emit(SessionEvent::CompactionRefused);
                return;
            }
            EngineObservation::Error { message } => {
                self.thinking.end_request("error");
                self.translator.request_end(
                    Usage::default(),
                    StopReason::Error,
                    Some(message),
                    None,
                    None,
                )
            }
        };
        self.emit_all(events);
        self.emit(SessionEvent::TurnStart);
    }

    fn answer(&mut self, id: &str, allow: bool) {
        let Some((responder, options)) = self.pending.remove(id) else {
            return;
        };
        let outcome = match choose_option(&options, allow) {
            Some(option) => {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option))
            }
            None => RequestPermissionOutcome::Cancelled,
        };
        let _ = responder.respond(RequestPermissionResponse::new(outcome));
    }
}

async fn recv_observation(
    feed: &mut Option<broadcast::Receiver<EngineObservation>>,
) -> EngineObservation {
    match feed {
        Some(receiver) => loop {
            match receiver.recv().await {
                Ok(observation) => return observation,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
            }
        },
        None => std::future::pending().await,
    }
}

#[async_trait]
impl Session for AcpSession {
    async fn prompt(&mut self, text: &str) -> Result<(), HarnessError> {
        self.commands
            .send(Command::Prompt(text.to_owned()))
            .map_err(|_| HarnessError::Closed)
    }

    async fn next_event(&mut self) -> Option<SessionEvent> {
        let event = self.events.recv().await?;
        if let Some(log) = &self.raw_log
            && let Ok(line) = serde_json::to_string(&event)
        {
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .and_then(|mut f| {
                    std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes())
                });
        }
        Some(event)
    }

    /// ACP itself has no steering message. With fx's extension (advertised
    /// at initialize) the steer is a `session/prompt` carrying
    /// `_meta.fx.steer: true`, sent only while a prompt is in flight;
    /// otherwise it is a no-op and the abort path handles the rest.
    async fn steer(&mut self, text: &str) -> Result<(), HarnessError> {
        self.commands
            .send(Command::Steer(text.to_owned()))
            .map_err(|_| HarnessError::Closed)
    }

    async fn abort(&mut self) -> Result<(), HarnessError> {
        self.commands
            .send(Command::Abort)
            .map_err(|_| HarnessError::Closed)
    }

    async fn answer_permission(
        &mut self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<(), HarnessError> {
        self.commands
            .send(Command::Permission {
                id: request_id.to_owned(),
                allow: decision == PermissionDecision::Allow,
            })
            .map_err(|_| HarnessError::Closed)
    }

    async fn close(&mut self, grace: Duration) -> SessionExit {
        let (done, finished) = oneshot::channel();
        let _ = self.commands.send(Command::Close(done));
        let _ = tokio::time::timeout(grace.max(Duration::from_millis(50)), finished).await;
        let Some(task) = self.task.take() else {
            return SessionExit { code: None };
        };
        match tokio::time::timeout(grace.max(Duration::from_millis(50)), task).await {
            Ok(Ok(Ok(()))) => SessionExit { code: Some(0) },
            Ok(Ok(Err(error))) => {
                // The connection ended with an error: usually the agent process
                // exited, and the error carries its status and stderr tail.
                if let Some(log) = &self.stderr_log {
                    crate::append_line(
                        log,
                        &format!("[tenaz] the agent connection ended: {error}"),
                    );
                }
                SessionExit { code: Some(1) }
            }
            Ok(Err(_)) => SessionExit { code: Some(1) },
            Err(_) => SessionExit { code: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::ProtocolVersion;
    use agent_client_protocol::schema::v1::AgentCapabilities;

    fn initialize_with(meta: Option<serde_json::Value>) -> InitializeResponse {
        let mut capabilities = AgentCapabilities::new();
        if let Some(meta) = meta {
            capabilities = capabilities.meta(meta.as_object().cloned());
        }
        InitializeResponse::new(ProtocolVersion::V1).agent_capabilities(capabilities)
    }

    #[test]
    fn steering_is_read_from_the_fx_capability_meta() {
        assert!(!advertises_steering(&initialize_with(None)));
        assert!(!advertises_steering(&initialize_with(Some(
            serde_json::json!({"fx": {"steering": false}})
        ))));
        assert!(!advertises_steering(&initialize_with(Some(
            serde_json::json!({"fx": {"other": true}})
        ))));
        assert!(advertises_steering(&initialize_with(Some(
            serde_json::json!({"fx": {"steering": true}})
        ))));
        assert_eq!(
            serde_json::Value::Object(steer_meta()),
            serde_json::json!({"fx": {"steer": true}})
        );
    }

    #[test]
    fn an_agent_s_error_is_read_without_the_library_s_wrapping() {
        let own = serde_json::json!({ "resets_at": "2026-12-10T13:00:00Z" });
        let wrap =
            |data| serde_json::json!({ "spawned_at": "src/session.rs:1018:28", "data": data });
        let error = |data| agent_client_protocol::Error::new(-32_001, "limit").data(data);
        let read = |data| agent_error(&error(data)).data;
        assert_eq!(read(wrap(wrap(own.clone()))), Some(own.clone()));
        assert_eq!(read(own.clone()), Some(own));
        assert_eq!(read(wrap(serde_json::Value::Null)), None);
        let other = serde_json::json!({ "spawned_at": "here", "data": 1, "more": 2 });
        assert_eq!(read(other.clone()), Some(other));
        assert_eq!(
            agent_error(&error(serde_json::Value::Null)).message,
            "limit"
        );
    }

    #[test]
    fn finish_reasons_map_to_the_runner_stop_reasons() {
        assert_eq!(stop_reason_for_finish(Some("stop")), StopReason::Stop);
        assert_eq!(
            stop_reason_for_finish(Some("tool_calls")),
            StopReason::ToolUse
        );
        assert_eq!(stop_reason_for_finish(None), StopReason::ToolUse);
        assert_eq!(
            stop_reason_for_finish(Some("length")),
            StopReason::MaxTokens
        );
        assert_eq!(
            stop_reason_for_finish(Some("content_filter")),
            StopReason::Other("content_filter".into())
        );
    }
}
