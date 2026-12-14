//! The ACP harness against an in-process fake agent built with the same
//! crate: initialize, session/new with MCP servers and meta, a prompt with
//! a tool call, a permission request the runner answers, text and usage,
//! a cancelled prompt, and fx-style steering (a second `session/prompt`
//! carrying `_meta.fx.steer` while the first one runs).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, ContentBlock, ContentChunk, InitializeRequest,
    InitializeResponse, NewSessionRequest, NewSessionResponse, PermissionOption,
    PermissionOptionId, PermissionOptionKind, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, SessionId, SessionNotification,
    SessionUpdate, StopReason, TextContent, ToolCall, ToolCallId, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, UsageUpdate,
};
use agent_client_protocol::{Agent, DynConnectTo};
use tenaz_acp::agent::{AgentProfile, configured};
use tenaz_acp::fx::{FxAgent, FxLaunch, FxSettings};
use tenaz_acp::opencode::{OpenCodeAgent, OpenCodeConfig, OpenCodeLaunch};
use tenaz_acp::qwen::{QwenAgent, QwenLaunch, QwenSettings};
use tenaz_acp::{AcpHarness, EngineObservation, McpEndpoint};
use tenaz_adapters::testing::within;
use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::{
    Harness, HarnessError, HarnessInfo, PermissionDecision, SessionModel, SessionSpec,
};
use tenaz_core::session::{SessionEvent, StopReason as CoreStop, Usage};

/// The context the fake agent reports in its `usage_update`.
const CONTEXT_USED: u64 = 8060;

/// A steer prompt as the fake agent received it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SteerSeen {
    text: String,
    meta: serde_json::Value,
    /// The first prompt had not been answered yet.
    while_running: bool,
}

#[derive(Default)]
struct Seen {
    mcp_servers: usize,
    meta: Option<serde_json::Value>,
    cancelled: bool,
    /// A prompt is being worked on (its response not sent yet).
    running: bool,
    steer: Option<SteerSeen>,
}

fn is_steer(request: &PromptRequest) -> bool {
    request
        .meta
        .as_ref()
        .and_then(|m| m.get("fx"))
        .and_then(|fx| fx.get("steer"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// The fake agent; with `steering` it advertises fx's extension in
/// `agentCapabilities._meta` and answers a steer prompt when the turn it
/// steered completes, as fx 0.0.14 does.
fn fake_agent(
    seen: Arc<Mutex<Seen>>,
    steering: bool,
) -> DynConnectTo<agent_client_protocol::Client> {
    let on_new = seen.clone();
    let on_cancel = seen.clone();
    let on_prompt = seen;
    let agent = Agent
        .builder()
        .name("fake-agent")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _cx| {
                let mut capabilities = AgentCapabilities::new();
                if steering {
                    capabilities = capabilities.meta(serde_json::json!({"fx": {"steering": true}}).as_object().cloned());
                }
                responder.respond(InitializeResponse::new(request.protocol_version).agent_capabilities(capabilities))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, _cx| {
                let mut seen = on_new.lock().unwrap();
                seen.mcp_servers = request.mcp_servers.len();
                seen.meta = request.meta.as_ref().map(|m| serde_json::to_value(m).unwrap());
                drop(seen);
                responder.respond(NewSessionResponse::new(SessionId::new("s1")))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |_cancel: CancelNotification, _cx| {
                on_cancel.lock().unwrap().cancelled = true;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, cx| {
                let text = match request.prompt.first() {
                    Some(ContentBlock::Text(t)) => t.text.clone(),
                    _ => String::new(),
                };
                let seen = on_prompt.clone();
                if is_steer(&request) {
                    let while_running = {
                        let mut s = seen.lock().unwrap();
                        s.steer = Some(SteerSeen { text, meta: serde_json::to_value(request.meta.as_ref().unwrap()).unwrap(), while_running: s.running });
                        s.running
                    };
                    // fx completes the steer's request together with the active turn.
                    cx.spawn(async move {
                        while while_running && seen.lock().unwrap().running {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    })?;
                    return Ok(());
                }
                seen.lock().unwrap().running = true;
                let session_id = request.session_id.clone();
                cx.spawn({
                    let cx = cx.clone();
                    async move {
                        let sid = session_id;
                        let notify = |cx: &agent_client_protocol::ConnectionTo<agent_client_protocol::Client>, update: SessionUpdate| cx.send_notification(SessionNotification::new(sid.clone(), update));
                        let finish = |responder: agent_client_protocol::Responder<PromptResponse>, stop: StopReason| {
                            let result = responder.respond(PromptResponse::new(stop));
                            seen.lock().unwrap().running = false;
                            result
                        };
                        if text == "loop" {
                            let mut n = 0;
                            while !seen.lock().unwrap().cancelled && seen.lock().unwrap().steer.is_none() && n < 200 {
                                n += 1;
                                notify(&cx, SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new(format!("l{n}")), "ls").name("shell").raw_input(serde_json::json!({"cmd": "ls"}))))?;
                                notify(&cx, SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(ToolCallId::new(format!("l{n}")), ToolCallUpdateFields::new().status(ToolCallStatus::Completed).content(vec![ContentBlock::Text(TextContent::new("same")).into()]))))?;
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                            let stop = if seen.lock().unwrap().cancelled { StopReason::Cancelled } else { StopReason::EndTurn };
                            return finish(responder, stop);
                        }
                        notify(&cx, SessionUpdate::AgentThoughtChunk(ContentChunk::new(ContentBlock::Text(TextContent::new("thinking")))))?;
                        notify(&cx, SessionUpdate::ToolCall(ToolCall::new(ToolCallId::new("c1"), "Render").name("mcp_lease_render").raw_input(serde_json::json!({"prompt": "a cat"}))))?;
                        let permission = RequestPermissionRequest::new(
                            sid.clone(),
                            ToolCallUpdate::new(ToolCallId::new("c1"), ToolCallUpdateFields::new().name("mcp_lease_render").raw_input(serde_json::json!({"prompt": "a cat"}))),
                            vec![PermissionOption::new(PermissionOptionId::new("allow_once"), "Allow", PermissionOptionKind::AllowOnce), PermissionOption::new(PermissionOptionId::new("reject"), "Reject", PermissionOptionKind::RejectOnce)],
                        );
                        let answer = cx.send_request(permission).block_task().await?;
                        let allowed = matches!(answer.outcome, RequestPermissionOutcome::Selected(ref s) if s.option_id.to_string() == "allow_once");
                        notify(&cx, SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(ToolCallId::new("c1"), ToolCallUpdateFields::new().status(if allowed { ToolCallStatus::Completed } else { ToolCallStatus::Failed }).content(vec![ContentBlock::Text(TextContent::new("/out/cat.png")).into()]))))?;
                        notify(&cx, SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new("done")))))?;
                        notify(&cx, SessionUpdate::UsageUpdate(UsageUpdate::new(CONTEXT_USED, 131072)))?;
                        finish(responder, StopReason::EndTurn)
                    }
                })?;
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        );
    DynConnectTo::new(agent)
}

fn harness(seen: Arc<Mutex<Seen>>) -> AcpHarness {
    harness_with(seen, false)
}

fn harness_with(seen: Arc<Mutex<Seen>>, steering: bool) -> AcpHarness {
    let info = HarnessInfo {
        name: "fake".into(),
        version: "1".into(),
    };
    AcpHarness::new(info, Arc::new(move |_| fake_agent(seen.clone(), steering)))
}

fn spec(dir: &Path) -> SessionSpec {
    SessionSpec {
        label: "001-builder-T001".into(),
        role: None,
        cwd: dir.to_path_buf(),
        persist_dir: None,
        raw_log: Some(dir.join("raw.jsonl")),
        thinking_log: Some(dir.join("thinking.md")),
        stderr_log: None,
        model: SessionModel {
            name: "p/m".into(),
            id: "m".into(),
            context_window: 65536,
            supports_images: false,
            thinking: None,
        },
    }
}

use std::path::Path;

async fn drain(
    session: &mut Box<dyn tenaz_core::ports::Session>,
    answer: PermissionDecision,
) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    loop {
        let Some(event) = within(Duration::from_secs(10), session.next_event())
            .await
            .expect("event within 10 s")
        else {
            break;
        };
        if let SessionEvent::PermissionRequest { id, .. } = &event {
            session.answer_permission(id, answer).await.unwrap();
        }
        let settled = matches!(event, SessionEvent::Settled { .. });
        events.push(event);
        if settled {
            break;
        }
    }
    events
}

#[tokio::test]
async fn a_prompt_with_a_tool_call_and_permission_round_trips() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let harness = harness(seen.clone())
        .with_mcp_servers(vec![McpEndpoint {
            name: "lease".into(),
            url: "http://127.0.0.1:1/mcp".into(),
        }])
        .with_session_meta(
            serde_json::json!({"fx": {"profileMcpServers": true}})
                .as_object()
                .unwrap()
                .clone(),
        );
    let mut session = harness.open(spec(dir.path())).await.unwrap();
    assert_eq!(seen.lock().unwrap().mcp_servers, 1);
    assert_eq!(
        seen.lock().unwrap().meta.as_ref().unwrap()["fx"]["profileMcpServers"],
        true
    );
    session.prompt("render a cat").await.unwrap();
    let events = drain(&mut session, PermissionDecision::Allow).await;
    let kinds: Vec<String> = events
        .iter()
        .map(|e| {
            serde_json::to_value(e).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "turn_start",
            "first_token",
            "tool_call_start",
            "permission_request",
            "tool_call_end",
            "message_end",
            "turn_end",
            "settled"
        ]
    );
    assert!(
        matches!(&events[2], SessionEvent::ToolCallStart { name, args, .. } if name == "mcp_lease_render" && args["prompt"] == "a cat")
    );
    assert!(
        matches!(&events[4], SessionEvent::ToolCallEnd { result_text, is_error: false, .. } if result_text == "/out/cat.png")
    );
    assert!(
        matches!(&events[5], SessionEvent::MessageEnd { usage, stop_reason: CoreStop::Stop, thinking_chars: 8, text, .. } if text == "done" && usage.input == CONTEXT_USED)
    );
    assert_eq!(events[7], SessionEvent::Settled { aborted: false });
    let exit = session.close(Duration::from_secs(5)).await;
    assert_eq!(exit.code, Some(0));
    assert!(
        std::fs::read_to_string(dir.path().join("raw.jsonl"))
            .unwrap()
            .lines()
            .count()
            >= 8
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("thinking.md")).unwrap(),
        "thinking\n\n--- end of request (prompt ended: EndTurn) ---\n\n"
    );
}

#[tokio::test]
async fn a_denied_permission_fails_the_tool_call() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness(seen).open(spec(dir.path())).await.unwrap();
    session.prompt("render a cat").await.unwrap();
    let events = drain(&mut session, PermissionDecision::Deny).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::ToolCallEnd { is_error: true, .. }))
    );
    session.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn abort_cancels_the_running_prompt() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness(seen).open(spec(dir.path())).await.unwrap();
    session.prompt("loop").await.unwrap();
    let mut calls = 0;
    let mut settled = None;
    while let Some(event) = within(Duration::from_secs(10), session.next_event())
        .await
        .unwrap()
    {
        match event {
            SessionEvent::ToolCallStart { .. } => {
                calls += 1;
                if calls == 3 {
                    session.abort().await.unwrap();
                }
            }
            SessionEvent::Settled { aborted } => {
                settled = Some(aborted);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(settled, Some(true));
    assert!(calls < 200);
    session.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn proxy_observations_become_per_request_turns() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let (feed, _keep) = tokio::sync::broadcast::channel(16);
    let harness = harness(seen).with_observations(feed.clone());
    let mut session = harness.open(spec(dir.path())).await.unwrap();
    session.prompt("render a cat").await.unwrap();
    // The proxy reports two engine requests while the agent works on the prompt.
    feed.send(EngineObservation::Completed {
        usage: Usage {
            input: 100,
            output: 10,
            cache_read: 90,
            ..Default::default()
        },
        stop_reason: CoreStop::ToolUse,
        server: Some(tenaz_core::session::ServerTimings {
            prompt_ms: Some(120.5),
            decode_ms: Some(866.1),
            cached_tokens: Some(90),
            drafted: Some(60),
            accepted: Some(45),
        }),
        sent: Some(Box::new(tenaz_core::session::RequestSettings {
            temperature: Some(0.8),
            reasoning_effort: Some("medium".into()),
            max_tokens: Some(16384),
            ..Default::default()
        })),
    })
    .unwrap();
    // A reasoning-only response that ended with `stop` and no tool call (seen
    // with fx 0.0.14 and Qwen3.8 on Sushi): the engine's finish reason is kept.
    feed.send(EngineObservation::Completed {
        usage: Usage {
            input: 1818,
            output: 4848,
            cache_read: 14634,
            reasoning: 4848,
            ..Default::default()
        },
        stop_reason: CoreStop::Stop,
        server: None,
        sent: None,
    })
    .unwrap();
    feed.send(EngineObservation::Error {
        message: "400: Maximum context at KV8 and prefill chunk 512: 61488 tokens.".into(),
    })
    .unwrap();
    let events = drain(&mut session, PermissionDecision::Allow).await;
    let ends: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::MessageEnd { .. }))
        .collect();
    assert_eq!(ends.len(), 3, "{events:?}");
    assert!(
        matches!(ends[0], SessionEvent::MessageEnd { usage, stop_reason: CoreStop::ToolUse, server: Some(s), sent: Some(sent), .. } if usage.cache_read == 90 && s.drafted == Some(60) && s.accepted == Some(45) && sent.temperature == Some(0.8) && sent.reasoning_effort.as_deref() == Some("medium"))
    );
    assert!(
        matches!(ends[1], SessionEvent::MessageEnd { usage, stop_reason: CoreStop::Stop, .. } if usage.reasoning == 4848 && usage.output == 4848)
    );
    assert!(
        matches!(ends[2], SessionEvent::MessageEnd { stop_reason: CoreStop::Error, error_message: Some(m), .. } if m.contains("61488"))
    );
    assert_eq!(
        events.last(),
        Some(&SessionEvent::Settled { aborted: false })
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, SessionEvent::TurnEnd))
            .count(),
        3
    );
    session.close(Duration::from_secs(5)).await;
}

/// A subscription agent talks to its vendor's backend, past the proxy
/// (ADR 0054): what the proxy sees is not its, and its own figure is its
/// context, with a zero `usage`.
#[tokio::test]
async fn a_subscription_agent_reports_its_context_and_spends_nothing() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let (feed, _keep) = tokio::sync::broadcast::channel(16);
    let harness = harness(seen)
        .with_observations(feed.clone())
        .metered_as(HarnessKind::Codex);
    let mut session = harness.open(spec(dir.path())).await.unwrap();
    assert_eq!(feed.receiver_count(), 1, "only the test's own receiver");
    session.prompt("render a cat").await.unwrap();
    // Another session's request: the subscription agent's session has no
    // feed to take it.
    feed.send(EngineObservation::Completed {
        usage: Usage {
            input: 100,
            ..Default::default()
        },
        stop_reason: CoreStop::Stop,
        server: None,
        sent: None,
    })
    .unwrap();
    let events = drain(&mut session, PermissionDecision::Allow).await;
    let ends: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::MessageEnd { .. }))
        .collect();
    assert_eq!(ends.len(), 1, "{events:?}");
    assert!(
        matches!(ends[0], SessionEvent::MessageEnd { usage, .. } if *usage == Usage::default())
    );
    // Its context, and nothing said spent: the fake agent answers without
    // usage.
    let figures: Vec<_> = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                SessionEvent::ContextUsed { .. } | SessionEvent::AgentSpent { .. }
            )
        })
        .collect();
    assert_eq!(
        figures,
        [&SessionEvent::ContextUsed {
            tokens: CONTEXT_USED
        }]
    );
    session.close(Duration::from_secs(5)).await;
}

/// The proxy's refusal of the agent's compaction request reaches the
/// watchdog as its own event, not as a reply.
#[tokio::test]
async fn a_refused_compaction_becomes_a_session_event() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let (feed, _keep) = tokio::sync::broadcast::channel(16);
    let harness = harness(seen).with_observations(feed.clone());
    let mut session = harness.open(spec(dir.path())).await.unwrap();
    session.prompt("render a cat").await.unwrap();
    feed.send(EngineObservation::CompactionRefused).unwrap();
    let events = drain(&mut session, PermissionDecision::Allow).await;
    assert!(
        events.contains(&SessionEvent::CompactionRefused),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::MessageEnd { .. })),
        "the refusal is not a reply: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, SessionEvent::TurnEnd)),
        "the refusal is not a turn: {events:?}"
    );
    session.close(Duration::from_secs(5)).await;
}

/// Runs the `loop` prompt, steers at the third tool call and, with `abort`,
/// aborts at the sixth; returns the tool-call count and every `Settled`.
async fn loop_with_steer(
    session: &mut Box<dyn tenaz_core::ports::Session>,
    abort: bool,
) -> (usize, Vec<bool>) {
    session.prompt("loop").await.unwrap();
    let mut calls = 0;
    let mut settled = Vec::new();
    loop {
        let Some(Some(event)) = within(Duration::from_secs(10), session.next_event()).await else {
            break;
        };
        match event {
            SessionEvent::ToolCallStart { .. } => {
                calls += 1;
                if calls == 3 {
                    session.steer("focus on the tests").await.unwrap();
                }
                if abort && calls == 6 {
                    session.abort().await.unwrap();
                }
            }
            SessionEvent::Settled { aborted } => {
                settled.push(aborted);
                // A second `Settled` would be a bug: give it a moment to show.
                while let Ok(Some(event)) =
                    tokio::time::timeout(Duration::from_millis(200), session.next_event()).await
                {
                    if let SessionEvent::Settled { aborted } = event {
                        settled.push(aborted);
                    }
                }
                break;
            }
            _ => {}
        }
    }
    (calls, settled)
}

#[tokio::test]
async fn a_steer_is_a_prompt_with_the_fx_meta_while_the_turn_runs() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness_with(seen.clone(), true)
        .open(spec(dir.path()))
        .await
        .unwrap();
    let (calls, settled) = loop_with_steer(&mut session, false).await;
    let steer = seen
        .lock()
        .unwrap()
        .steer
        .clone()
        .expect("the agent got the steer");
    assert_eq!(steer.text, "focus on the tests");
    assert_eq!(steer.meta, serde_json::json!({"fx": {"steer": true}}));
    assert!(
        steer.while_running,
        "the steer arrived while the first prompt ran"
    );
    assert!(
        (3..200).contains(&calls),
        "the agent stopped looping on the steer: {calls}"
    );
    assert_eq!(
        settled,
        vec![false],
        "exactly one Settled, from the first prompt"
    );
    assert!(!seen.lock().unwrap().cancelled);
    assert_eq!(session.close(Duration::from_secs(5)).await.code, Some(0));
}

#[tokio::test]
async fn a_steer_is_dropped_when_the_agent_does_not_advertise_it() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness(seen.clone()).open(spec(dir.path())).await.unwrap();
    let (calls, settled) = loop_with_steer(&mut session, true).await;
    assert!(
        seen.lock().unwrap().steer.is_none(),
        "no steer prompt was sent"
    );
    assert!(seen.lock().unwrap().cancelled);
    assert!((6..200).contains(&calls));
    assert_eq!(settled, vec![true]);
    session.close(Duration::from_secs(5)).await;
}

/// fx's settings for the run's model, before a session's replaces it.
fn fx_settings() -> FxSettings {
    FxSettings {
        provider: "p".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "run".into(),
        context_window: 131_072,
        max_output_tokens: 16384,
        supports_vision: false,
        permission_mode: "ask".into(),
        effort: None,
        skill_catalog: false,
    }
}

fn opencode_config() -> OpenCodeConfig {
    OpenCodeConfig {
        provider: "p".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "run".into(),
        context_window: 131_072,
        max_output_tokens: 16384,
        supports_images: false,
        mcp: Vec::new(),
        skills: None,
    }
}

/// fx with its profile in `home`.
fn fx_agent(home: &Path) -> Arc<dyn AgentProfile> {
    Arc::new(FxAgent {
        launch: FxLaunch::new("fx", home),
        settings: fx_settings(),
        mcp: Vec::new(),
        skills: Vec::new(),
    })
}

/// The run's model, whose configuration is written when the harness is
/// built; each session's launch then finds its own.
fn run_model() -> SessionModel {
    SessionModel {
        name: "p/run".into(),
        id: "run".into(),
        context_window: 131_072,
        supports_images: false,
        thinking: None,
    }
}

/// The sessions [`configs_at_launch`] opens: a model id, its window and
/// whether it reads images.
const LAUNCHED_MODELS: [(&str, u64, bool); 2] = [("critic", 32768, false), ("m", 65536, true)];

/// The configuration at `file` (under the agent's `HOME`) as the agent
/// found it at each launch, for one session on each of [`LAUNCHED_MODELS`]
/// with `configured` wrapping the fake agent.
async fn configs_at_launch(
    file: &str,
    configured: impl FnOnce(AcpHarness, &Path) -> Box<dyn Harness>,
) -> Vec<serde_json::Value> {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let launched: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (path, log) = (home.join(file), launched.clone());
    let info = HarnessInfo {
        name: "agent".into(),
        version: "1".into(),
    };
    let acp = AcpHarness::new(
        info,
        Arc::new(move |_| {
            let text = std::fs::read_to_string(&path).unwrap();
            log.lock()
                .unwrap()
                .push(serde_json::from_str(&text).unwrap());
            fake_agent(seen.clone(), false)
        }),
    );
    let harness = configured(acp, &home);
    for (id, context_window, supports_images) in LAUNCHED_MODELS {
        let spec = SessionSpec {
            model: SessionModel {
                name: format!("p/{id}"),
                id: id.into(),
                context_window,
                supports_images,
                thinking: None,
            },
            ..spec(dir.path())
        };
        let mut session = harness.open(spec).await.unwrap();
        session.close(Duration::ZERO).await;
    }
    let launched = launched.lock().unwrap().clone();
    assert_eq!(launched.len(), LAUNCHED_MODELS.len());
    launched
}

/// fx reads its settings when it starts: each session's are written for
/// that session's model before the agent is launched.
#[tokio::test]
async fn fx_starts_each_session_with_its_model_in_the_settings() {
    let launched = configs_at_launch(".fx/settings.json", |acp, home| {
        let fx = configured(fx_agent(home), acp, &run_model());
        Box::new(fx.unwrap())
    })
    .await;
    for (settings, (id, context_window, supports_images)) in launched.iter().zip(LAUNCHED_MODELS) {
        assert_eq!(settings["models"]["p"], id);
        let provider = &settings["providers"]["p"];
        assert_eq!(provider["base_url"], "http://127.0.0.1:1/v1");
        assert_eq!(
            provider["model_metadata"],
            serde_json::json!({ id: {
                "context_window": context_window,
                "max_output_tokens": 16384,
                "supports_tool_use": true,
                "supports_vision": supports_images,
            }})
        );
    }
}

/// `OpenCode` reads `OPENCODE_CONFIG` when it starts: each session's is
/// written for that session's model.
#[tokio::test]
async fn opencode_starts_each_session_with_its_model_in_the_configuration() {
    let launched = configs_at_launch("opencode.json", |acp, home| {
        let agent: Arc<dyn AgentProfile> = Arc::new(OpenCodeAgent {
            launch: OpenCodeLaunch::new("opencode", home),
            config: opencode_config(),
            skills: Vec::new(),
        });
        let opencode = configured(agent, acp, &run_model());
        Box::new(opencode.unwrap())
    })
    .await;
    for (config, (id, context_window, supports_images)) in launched.iter().zip(LAUNCHED_MODELS) {
        let model = &config["provider"]["p"]["models"][id];
        assert_eq!(config["model"], format!("p/{id}"));
        assert_eq!(model["limit"]["context"], context_window);
        let reads_images = model["modalities"]["input"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("image"));
        assert_eq!(reads_images, supports_images, "{id}");
    }
}

/// Qwen Code reads `~/.qwen/settings.json` when it starts: each session's
/// holds that session's window.
#[tokio::test]
async fn qwen_starts_each_session_with_its_window_in_the_settings() {
    let launched = configs_at_launch(".qwen/settings.json", |acp, home| {
        let settings = QwenSettings {
            context_window: 131_072,
            mcp: Vec::new(),
            discover_skills: false,
        };
        let agent: Arc<dyn AgentProfile> = Arc::new(QwenAgent {
            launch: QwenLaunch::new("qwen", home, "http://127.0.0.1:1/v1"),
            settings,
            skills: Vec::new(),
        });
        let qwen = configured(agent, acp, &run_model());
        Box::new(qwen.unwrap())
    })
    .await;
    for (settings, (_, context_window, _)) in launched.iter().zip(LAUNCHED_MODELS) {
        assert_eq!(
            settings["model"]["generationConfig"]["contextWindowSize"],
            context_window
        );
    }
}

/// A session whose configuration cannot be written is not started on an
/// old one, and the error names the harness.
#[tokio::test]
async fn a_session_whose_configuration_cannot_be_written_is_not_started() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let info = HarnessInfo {
        name: "fx".into(),
        version: "1".into(),
    };
    let seen = Arc::new(Mutex::new(Seen::default()));
    let acp = AcpHarness::new(info, Arc::new(move |_| fake_agent(seen.clone(), false)));
    let fx = configured(fx_agent(&home), acp, &run_model()).unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    std::fs::write(&home, "a file, not a folder").unwrap();
    let error = fx.open(spec(dir.path())).await.err().unwrap();
    assert!(
        matches!(&error, HarnessError::Spawn(m) if m.starts_with("cannot write the fx profile")),
        "{error}"
    );
}

/// A configuration that cannot be written stops the harness from being
/// built, before any session.
#[tokio::test]
async fn a_harness_whose_configuration_cannot_be_written_is_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::write(&home, "a file, not a folder").unwrap();
    let info = HarnessInfo {
        name: "fx".into(),
        version: "1".into(),
    };
    let seen = Arc::new(Mutex::new(Seen::default()));
    let acp = AcpHarness::new(info, Arc::new(move |_| fake_agent(seen.clone(), false)));
    let built = configured(fx_agent(&home), acp, &run_model());
    assert!(built.is_err());
}

/// A request the proxy sent again with a lower output limit reaches the
/// watchdog as its own event, not as the end of the request.
#[tokio::test]
async fn a_lowered_output_limit_becomes_a_session_event() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let dir = tempfile::tempdir().unwrap();
    let (feed, _keep) = tokio::sync::broadcast::channel(16);
    let harness = harness(seen).with_observations(feed.clone());
    let mut session = harness.open(spec(dir.path())).await.unwrap();
    session.prompt("render a cat").await.unwrap();
    feed.send(EngineObservation::OutputLimitLowered {
        asked: 16_384,
        fits: 13_186,
    })
    .unwrap();
    let events = drain(&mut session, PermissionDecision::Allow).await;
    assert!(
        events.contains(&SessionEvent::OutputLimitLowered {
            asked: 16_384,
            fits: 13_186
        }),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::MessageEnd { .. } | SessionEvent::TurnEnd)),
        "the request goes on: {events:?}"
    );
    let turns = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::TurnStart))
        .count();
    assert_eq!(turns, 1, "only the prompt's turn: {events:?}");
    session.close(Duration::from_secs(5)).await;
}
