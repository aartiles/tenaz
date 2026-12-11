//! The ACP harness against an in-process fake agent that answers with an
//! error, as a subscription agent does at its usage limit (ADR 0054): the
//! check given to the harness tells a usage limit from the agent's other
//! errors, and the session reports it, whether the error ends a prompt or
//! refuses `session/new`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse, PromptRequest,
    SessionId,
};
use agent_client_protocol::{Agent, DynConnectTo};
use tenaz_acp::AcpHarness;
use tenaz_core::ports::{
    Harness, HarnessError, HarnessInfo, Session, SessionExit, SessionModel, SessionSpec,
};
use tenaz_core::session::{SessionEvent, UsageLimit};
use time::macros::datetime;

/// The JSON-RPC code the fake agent gives its usage limit.
const USAGE_LIMIT: i32 = -32_001;

/// When the fake agent's window resets.
const RESETS_AT: time::OffsetDateTime = datetime!(2026-12-10 13:00:00 UTC);

/// Where the fake agent fails, and with what code.
#[derive(Clone, Copy)]
enum Fails {
    NewSession(i32),
    Prompt(i32),
}

fn error(code: i32) -> agent_client_protocol::Error {
    agent_client_protocol::Error::new(code, "the agent failed")
        .data(serde_json::json!({ "resets_at": "2026-12-10T13:00:00Z" }))
}

fn fake_agent(fails: Fails) -> DynConnectTo<agent_client_protocol::Client> {
    let agent = Agent
        .builder()
        .name("fake-agent")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _cx| {
                responder.respond(InitializeResponse::new(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: NewSessionRequest, responder, _cx| match fails {
                Fails::NewSession(code) => responder.respond_with_error(error(code)),
                Fails::Prompt(_) => {
                    responder.respond(NewSessionResponse::new(SessionId::new("s1")))
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: PromptRequest, responder, _cx| match fails {
                Fails::Prompt(code) | Fails::NewSession(code) => {
                    responder.respond_with_error(error(code))
                }
            },
            agent_client_protocol::on_receive_request!(),
        );
    DynConnectTo::new(agent)
}

/// A profile's check: the fake agent's code is its usage limit, with the
/// reset in the error's data.
fn usage_limit(error: &agent_client_protocol::Error) -> Option<UsageLimit> {
    (i32::from(error.code) == USAGE_LIMIT).then(|| UsageLimit {
        resets_at: error
            .data
            .as_ref()
            .and_then(|data| data["resets_at"].as_str())
            .and_then(tenaz_core::rfc3339::parse),
    })
}

fn harness(fails: Fails) -> AcpHarness {
    let info = HarnessInfo {
        name: "fake".into(),
        version: "1".into(),
    };
    AcpHarness::new(info, Arc::new(move |_| fake_agent(fails)))
        .with_usage_limit(Arc::new(usage_limit))
}

fn spec(dir: &Path) -> SessionSpec {
    SessionSpec {
        label: "001-reviewer-T001".into(),
        role: None,
        cwd: dir.to_path_buf(),
        persist_dir: None,
        raw_log: None,
        thinking_log: None,
        stderr_log: None,
        model: SessionModel {
            name: "m".into(),
            id: "m".into(),
            context_window: 65536,
            supports_images: false,
            thinking: None,
        },
    }
}

/// The events of `session` until `last` or the end of its stream.
async fn events_until(
    session: &mut Box<dyn Session>,
    last: impl Fn(&SessionEvent) -> bool,
) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    // A plain timeout, not `within`: the fake agent runs in this process,
    // with no child process whose answer a stall of this one could leave
    // unread past the deadline.
    while let Some(event) = tokio::time::timeout(Duration::from_secs(10), session.next_event())
        .await
        .expect("event within 10 s")
    {
        let done = last(&event);
        events.push(event);
        if done {
            break;
        }
    }
    events
}

fn quota_exhausted() -> SessionEvent {
    SessionEvent::QuotaExhausted {
        limit: UsageLimit {
            resets_at: Some(RESETS_AT),
        },
    }
}

/// Every event of a session whose prompt the agent fails with `code`,
/// and how the session exits.
async fn events_after_failed_prompt(code: i32) -> (Vec<SessionEvent>, SessionExit) {
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness(Fails::Prompt(code))
        .open(spec(dir.path()))
        .await
        .unwrap();
    session.prompt("review").await.unwrap();
    let events = events_until(&mut session, |_| false).await;
    let exit = session.close(Duration::from_secs(5)).await;
    (events, exit)
}

#[tokio::test]
async fn a_usage_limit_that_ends_a_prompt_is_reported_before_the_end() {
    let (events, exit) = events_after_failed_prompt(USAGE_LIMIT).await;
    assert_eq!(events.last(), Some(&quota_exhausted()), "{events:?}");
    // As the scripted harness ends it (`testing::player`).
    assert_eq!(exit.code, Some(1));
}

#[tokio::test]
async fn another_error_that_ends_a_prompt_is_no_usage_limit() {
    let (events, exit) = events_after_failed_prompt(-32_603).await;
    assert_eq!(events, [SessionEvent::TurnStart], "{events:?}");
    assert_eq!(exit.code, Some(1));
}

/// The run's session loop prompts and aborts the session it opened: a
/// session refused for the usage limit takes both, reports the limit, and
/// ends cleanly when it is closed.
#[tokio::test]
async fn a_usage_limit_that_refuses_the_session_opens_one_that_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = harness(Fails::NewSession(USAGE_LIMIT))
        .open(spec(dir.path()))
        .await
        .unwrap();
    session.prompt("review").await.unwrap();
    session.abort().await.unwrap();
    let events = events_until(&mut session, |e| matches!(e, SessionEvent::Settled { .. })).await;
    assert_eq!(
        events,
        [quota_exhausted(), SessionEvent::Settled { aborted: true }]
    );
    let exit = session.close(Duration::from_secs(5)).await;
    assert_eq!(exit.code, Some(0));
}

#[tokio::test]
async fn another_error_that_refuses_the_session_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let opened = harness(Fails::NewSession(-32_603))
        .open(spec(dir.path()))
        .await;
    assert!(
        matches!(&opened, Err(HarnessError::Spawn(m)) if m.contains("the agent failed")),
        "{:?}",
        opened.err()
    );
}
