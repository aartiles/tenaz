//! Codex's ACP adapter, `codex-acp`, as a shell script that plays back
//! its side of a session that reaches the subscription's usage limit
//! (ADR 0054). No real Codex runs. The transcript follows the adapter's
//! documentation at 2.13.0 (`docs/account-quota.md`): it answers the
//! prompt with its `QuotaExceededError`, code -32003, naming the reset in
//! `data.resetsAt`. It was not recorded from the real adapter; see Known
//! gaps in `docs/COMPATIBILITY.md`.

#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use tenaz_acp::McpEndpoint;
use tenaz_acp::agent::{AgentProfile, harness};
use tenaz_acp::codex::CodexAgent;
use tenaz_adapters::testing::within;
use tenaz_core::ports::{Harness, SessionModel, SessionSpec};
use tenaz_core::session::{SessionEvent, UsageLimit};
use time::macros::datetime;

/// The adapter's side of the session, one line per answer: the method it
/// answers, a tab, and its JSON-RPC lines (a notification may come first),
/// with `ID` for the request's id.
const TRANSCRIPT: &str = include_str!("transcripts/codex-acp-usage-limit.tsv");

/// A shell script that answers each request with the transcript's lines
/// for its method, and adds to `$SEEN` what each process was started with
/// and its `session/new` request. It takes the first `"id"` in a line for
/// the request's: the client writes it before `params`.
fn adapter_script(transcript: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
{{ printf 'CODEX_CONFIG=%s\n' "$CODEX_CONFIG"; printf 'INITIAL_AGENT_MODE=%s\n' "$INITIAL_AGENT_MODE"; }} >> "$SEEN"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[^,}}]*' | head -1 | cut -d: -f2)
  method=$(printf '%s' "$line" | grep -o '"method":"[^"]*"' | head -1 | cut -d'"' -f4)
  [ "$method" = session/new ] && printf '%s\n' "$line" >> "$SEEN"
  grep "^$method	" '{}' | cut -f2- | sed "s/\"id\":ID/\"id\":$id/"
done
"#,
        transcript.display()
    )
}

/// A reviewer's session in `cwd` on Codex's model `id`, at `thinking`.
fn spec(cwd: &std::path::Path, id: &str, thinking: Option<&str>) -> SessionSpec {
    SessionSpec {
        label: "003-reviewer-T001".into(),
        role: None,
        cwd: cwd.to_path_buf(),
        persist_dir: None,
        raw_log: None,
        thinking_log: None,
        stderr_log: None,
        model: SessionModel {
            name: format!("codex/{id}"),
            id: id.into(),
            context_window: 400_000,
            supports_images: false,
            thinking: thinking.map(str::to_owned),
        },
    }
}

/// The events of one prompt in a session `codex` opens for `spec`.
async fn prompted(codex: &dyn Harness, spec: SessionSpec) -> Vec<SessionEvent> {
    let mut session = within(Duration::from_secs(10), codex.open(spec))
        .await
        .expect("the handshake ends")
        .expect("the session opens");
    session.prompt("review T001").await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = within(Duration::from_secs(10), session.next_event())
        .await
        .expect("an event within 10 s")
    {
        events.push(event);
    }
    events
}

/// Two roles on different models share one harness: each session's
/// adapter is started with its own model, and ends at the usage limit
/// with the reset the adapter names.
#[tokio::test]
async fn codex_s_usage_limit_ends_the_session_with_its_reset() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = dir.path().join("codex-acp");
    let transcript = dir.path().join("transcript.tsv");
    std::fs::write(&transcript, TRANSCRIPT).unwrap();
    tenaz_adapters::testing::write_executable(&adapter, &adapter_script(&transcript));
    let seen = dir.path().join("seen");
    // Where the script writes what it saw: set through the wrapper (as the
    // sandbox launcher would start it), not in this process.
    let wrapper = vec![
        "/usr/bin/env".to_owned(),
        format!("SEEN={}", seen.display()),
    ];
    let agent: Arc<dyn AgentProfile> = Arc::new(CodexAgent {
        binary: adapter,
        wrapper,
        mcp: vec![McpEndpoint {
            name: "media".into(),
            url: "http://127.0.0.1:4002/mcp".into(),
        }],
    });
    let codex = harness(agent, "2.13.0".into(), Vec::new()).unmetered();
    let expected = SessionEvent::QuotaExhausted {
        limit: UsageLimit {
            resets_at: Some(datetime!(2026-12-10 18:30:00 UTC)),
        },
    };
    for (id, thinking) in [("gpt-5.5", Some("high")), ("o4-mini", None)] {
        let events = prompted(&codex, spec(dir.path(), id, thinking)).await;
        assert_eq!(events.last(), Some(&expected), "{id}: {events:?}");
    }
    let seen = std::fs::read_to_string(&seen).unwrap();
    let seen: Vec<&str> = seen.lines().collect();
    assert_eq!(seen.len(), 6, "{seen:?}");
    assert_eq!(
        [seen[0], seen[1], seen[3], seen[4]],
        [
            r#"CODEX_CONFIG={"model":"gpt-5.5","model_reasoning_effort":"high"}"#,
            "INITIAL_AGENT_MODE=read-only",
            r#"CODEX_CONFIG={"model":"o4-mini"}"#,
            "INITIAL_AGENT_MODE=read-only",
        ]
    );
    // The run's MCP servers go in `session/new`: Tenaz writes no
    // configuration of Codex's.
    let new_session: serde_json::Value = serde_json::from_str(seen[2]).unwrap();
    let server = &new_session["params"]["mcpServers"][0];
    assert_eq!(
        (&server["name"], &server["url"]),
        (
            &serde_json::json!("media"),
            &serde_json::json!("http://127.0.0.1:4002/mcp")
        ),
        "{new_session}"
    );
}
