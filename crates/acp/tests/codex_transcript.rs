//! Codex's ACP adapter, `codex-acp`, as a shell script that plays back
//! its side of a session that reaches the subscription's usage limit
//! (ADR 0054). No real Codex runs. Two transcripts follow the adapter's
//! documentation at 2.13.0 (`docs/account-quota.md`): it answers the
//! prompt, or `session/new`, with its `QuotaExceededError`, code -32003,
//! naming the reset in `data.resetsAt`. The `-exceeded` ones carry the
//! error the real adapter sent in the run of 2026-12-12: an Internal
//! error, -32603, whose `data` has Codex's message, with a local time,
//! and `codexErrorInfo: "usageLimitExceeded"`; put where the run saw it,
//! ending the prompt, and, untried, refusing `session/new`. The rest of
//! each session is not recorded; see Known gaps in
//! `docs/COMPATIBILITY.md`.

#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use tenaz_acp::McpEndpoint;
use tenaz_acp::agent::{AgentProfile, harness};
use tenaz_acp::codex::CodexAgent;
use tenaz_adapters::testing::within;
use tenaz_core::ports::{Harness, HarnessError, SessionModel, SessionSpec};
use tenaz_core::session::{SessionEvent, Usage, UsageLimit};
use time::macros::datetime;

/// The adapter's side of a session, one line per answer: the method it
/// answers, a tab, and its JSON-RPC lines (a notification may come first),
/// with `ID` for the request's id. Here the limit ends the prompt.
const AT_PROMPT: &str = include_str!("transcripts/codex-acp-usage-limit.tsv");

/// The same, with the limit refusing `session/new`.
const AT_OPEN: &str = include_str!("transcripts/codex-acp-usage-limit-at-open.tsv");

/// The limit as the real adapter sent it, ending the prompt.
const EXCEEDED_AT_PROMPT: &str = include_str!("transcripts/codex-acp-usage-limit-exceeded.tsv");

/// The same, refusing `session/new`.
const EXCEEDED_AT_OPEN: &str =
    include_str!("transcripts/codex-acp-usage-limit-exceeded-at-open.tsv");

/// A prompt the adapter answers with the tokens it spent, as codex-acp
/// 2.13.0 does at the end of every prompt (`usage`, the same counts in
/// `_meta.quota`; read in its source, ADR 0057). The counts are made up.
const PROMPT_USAGE: &str = include_str!("transcripts/codex-acp-prompt-usage.tsv");

/// When the transcripts say the subscription's window resets.
const RESETS_AT: time::OffsetDateTime = datetime!(2026-12-10 18:30:00 UTC);

/// When the real adapter's words, "try again at 11:44 PM", put the reset,
/// read at [`at_the_limit`].
const IN_WORDS: time::OffsetDateTime = datetime!(2026-12-12 22:44:00 UTC);

/// When the run of 2026-12-12 hit the limit, in Central European time.
fn at_the_limit() -> (jiff::Timestamp, jiff::tz::TimeZone) {
    (
        "2026-12-12T20:42:57Z".parse().unwrap(),
        jiff::tz::TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap(),
    )
}

/// A shell script that answers each request with the transcript's lines
/// for its method, and adds to `$SEEN` a named record of what each
/// process was started with and of its `session/new` request. It takes
/// the first `"id"` in a line for the request's: the client writes it
/// before `params`.
fn adapter_script(transcript: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
{{ printf 'CODEX_CONFIG=%s\n' "$CODEX_CONFIG"; printf 'INITIAL_AGENT_MODE=%s\n' "$INITIAL_AGENT_MODE"; }} >> "$SEEN"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[^,}}]*' | head -1 | cut -d: -f2)
  method=$(printf '%s' "$line" | grep -o '"method":"[^"]*"' | head -1 | cut -d'"' -f4)
  [ "$method" = session/new ] && printf 'SESSION_NEW=%s\n' "$line" >> "$SEEN"
  grep "^$method{tab}" '{transcript}' | cut -f2- | sed "s/\"id\":ID/\"id\":$id/"
done
"#,
        tab = '\t',
        transcript = transcript.display()
    )
}

/// Codex's adapter in `dir`, played back from `transcript`, with the
/// run's MCP server `media`; and the file where it notes what it saw.
fn codex_in(dir: &std::path::Path, transcript: &str) -> (impl Harness, std::path::PathBuf) {
    let adapter = dir.join("codex-acp");
    let played = dir.join("transcript.tsv");
    std::fs::write(&played, transcript).unwrap();
    tenaz_adapters::testing::write_executable(&adapter, &adapter_script(&played));
    let seen = dir.join("seen");
    // Where the script writes what it saw: set through the wrapper (as the
    // sandbox launcher would start it), not in this process.
    let wrapper = vec![
        "/usr/bin/env".to_owned(),
        format!("SEEN={}", seen.display()),
    ];
    let agent: Arc<dyn AgentProfile> = Arc::new(CodexAgent {
        binary: adapter,
        wrapper,
        local_time: at_the_limit,
    });
    // As the run's wiring offers Codex the run's MCP servers.
    let media = McpEndpoint {
        name: "media".into(),
        url: "http://127.0.0.1:4002/mcp".into(),
    };
    let codex = harness(agent, "2.13.0".into(), Vec::new()).with_mcp_servers(vec![media]);
    (codex, seen)
}

/// The values of the records named `name` in `seen`, in order.
fn records(seen: &std::path::Path, name: &str) -> Vec<String> {
    let prefix = format!("{name}=");
    std::fs::read_to_string(seen)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
        .collect()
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

/// When to stop reading a prompt's events.
#[derive(Clone, Copy)]
enum Until {
    /// The session ends: the adapter closes it.
    End,
    /// The prompt settles: the adapter stays open after it, so the
    /// events would not end.
    Settled,
}

/// The events of one prompt in a session `codex` opens for `spec`, read
/// `until` it ends or settles.
async fn prompted(codex: &dyn Harness, spec: SessionSpec, until: Until) -> Vec<SessionEvent> {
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
        let settled = matches!(event, SessionEvent::Settled { .. });
        events.push(event);
        if settled && matches!(until, Until::Settled) {
            session.close(Duration::from_secs(5)).await;
            break;
        }
    }
    events
}

/// Where the usage limit comes in a transcript.
#[derive(Clone, Copy, Debug)]
enum At {
    /// It ends the prompt.
    Prompt,
    /// It refuses `session/new`.
    Open,
}

/// The usage limit a session played from `transcript` reports, where
/// the limit comes `at`: as its last event, or as the open's error.
async fn limit_in(transcript: &str, at: At) -> UsageLimit {
    let dir = tempfile::tempdir().unwrap();
    let (codex, _seen) = codex_in(dir.path(), transcript);
    match at {
        At::Prompt => {
            let events = prompted(
                &codex,
                spec(dir.path(), "gpt-5.5", Some("high")),
                Until::End,
            )
            .await;
            let Some(SessionEvent::QuotaExhausted { limit }) = events.last() else {
                panic!("not ended at the usage limit: {events:?}");
            };
            *limit
        }
        At::Open => {
            let opened = within(
                Duration::from_secs(10),
                codex.open(spec(dir.path(), "gpt-5.5", None)),
            )
            .await
            .expect("the handshake ends");
            let Err(HarnessError::UsageLimit(limit)) = opened else {
                panic!("not refused for the usage limit");
            };
            limit
        }
    }
}

/// A session ends at the usage limit, or fails to open with it, with
/// the reset the adapter names: in `resetsAt` as its documentation
/// says, or in Codex's words as the real adapter sent it.
#[tokio::test]
async fn codex_s_usage_limit_stops_the_session_with_its_reset() {
    let cases = [
        (AT_PROMPT, At::Prompt, RESETS_AT),
        (EXCEEDED_AT_PROMPT, At::Prompt, IN_WORDS),
        (AT_OPEN, At::Open, RESETS_AT),
        (EXCEEDED_AT_OPEN, At::Open, IN_WORDS),
    ];
    for (transcript, at, resets_at) in cases {
        let limit = limit_in(transcript, at).await;
        assert_eq!(limit.resets_at, Some(resets_at), "{at:?}: {transcript}");
    }
}

/// Two roles on different models share one harness: each session's
/// adapter is started in `workspace-write` with its own model and
/// thinking, and the run's MCP servers go in `session/new`, so Tenaz
/// writes no configuration of Codex's.
#[tokio::test]
async fn each_session_s_adapter_starts_with_its_own_model() {
    let dir = tempfile::tempdir().unwrap();
    let (codex, seen) = codex_in(dir.path(), AT_PROMPT);
    for (id, thinking) in [("gpt-5.5", Some("high")), ("o4-mini", None)] {
        prompted(&codex, spec(dir.path(), id, thinking), Until::End).await;
    }
    assert_eq!(
        records(&seen, "CODEX_CONFIG"),
        [
            r#"{"model":"gpt-5.5","model_reasoning_effort":"high"}"#,
            r#"{"model":"o4-mini"}"#,
        ]
    );
    assert_eq!(
        records(&seen, "INITIAL_AGENT_MODE"),
        ["workspace-write", "workspace-write"]
    );
    let new_sessions = records(&seen, "SESSION_NEW");
    assert_eq!(new_sessions.len(), 2, "{new_sessions:?}");
    for new_session in new_sessions {
        let new_session: serde_json::Value = serde_json::from_str(&new_session).unwrap();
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
}

/// The tokens the adapter's answer names are what the prompt spent, and
/// its context stays apart, as `context_peak`'s (ADR 0057). The context
/// is the one sent before the answer. That an update sent after the
/// answer stays after it is argued in `session.rs`: this playback cannot
/// make one race the answer.
#[tokio::test]
async fn the_tokens_codex_answers_with_are_what_the_prompt_spent() {
    let dir = tempfile::tempdir().unwrap();
    let (codex, _seen) = codex_in(dir.path(), PROMPT_USAGE);
    let events = prompted(&codex, spec(dir.path(), "gpt-5.5", None), Until::Settled).await;
    let spent = Usage {
        input: 9200,
        output: 3400,
        cache_read: 31500,
        cache_write: 0,
        reasoning: 2100,
    };
    let figures: Vec<_> = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                SessionEvent::AgentSpent { .. }
                    | SessionEvent::ContextUsed { .. }
                    | SessionEvent::Settled { .. }
            )
        })
        .collect();
    assert_eq!(
        figures,
        [
            &SessionEvent::AgentSpent { usage: spent },
            &SessionEvent::ContextUsed { tokens: 31200 },
            &SessionEvent::Settled { aborted: false },
        ]
    );
}
