//! A request the engine refuses for its word for no reasoning is sent once
//! more with the other word, which the proxy then uses for the rest of the
//! run (ADR 0048). Pi at `off` sends what its thinking map gives, and
//! Splash 1.7.6 refuses `off` with a 400 `invalid reasoning_effort`
//! (Raycaster run of 2026-12-06).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::response::IntoResponse;
use tenaz_core::lease::Gate;
use tenaz_proxy::{Proxy, ProxyEvent, ProxyHandle};
use tokio::sync::mpsc;

/// The efforts Splash 1.7.6 takes (`REASONING_EFFORTS` in its
/// `chat_format.py`).
const SPLASH_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// Splash 1.7.6's refusal of an effort it does not take.
const SPLASH_REFUSAL: &str = "invalid reasoning_effort";

/// What the fake engine was sent.
type Sent = Arc<Mutex<Vec<serde_json::Value>>>;

/// An engine that refuses with `refusal` a `reasoning_effort` not in
/// `accepted`, and answers any other request, streamed when asked.
async fn engine(accepted: &'static [&'static str], refusal: &'static str) -> (SocketAddr, Sent) {
    let sent: Sent = Arc::default();
    let seen = sent.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(
            move |axum::Json(body): axum::Json<serde_json::Value>| async move {
                let effort = body["reasoning_effort"].as_str().map(str::to_owned);
                let stream = body["stream"] == true;
                seen.lock().unwrap().push(body);
                if effort.is_some_and(|e| !accepted.contains(&e.as_str())) {
                    let error = serde_json::json!({"error": {"message": refusal}});
                    return (axum::http::StatusCode::BAD_REQUEST, axum::Json(error))
                        .into_response();
                }
                if stream {
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    return ([("content-type", "text/event-stream")], sse).into_response();
                }
                axum::Json(serde_json::json!({
                    "choices": [{"message": {"content": "hello"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 1}
                }))
                .into_response()
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, sent)
}

async fn start(upstream: SocketAddr) -> (ProxyHandle, mpsc::UnboundedReceiver<ProxyEvent>) {
    let (events, received) = mpsc::unbounded_channel();
    let proxy = Arc::new(Proxy::new(
        format!("http://{upstream}"),
        reqwest::Client::new(),
        Gate::new(),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    ));
    let handle = proxy.start("127.0.0.1:0".parse().unwrap()).await.unwrap();
    (handle, received)
}

fn chat(effort: &str) -> serde_json::Value {
    serde_json::json!({
        "messages": [{"role": "user", "content": "go on"}],
        "reasoning_effort": effort
    })
}

/// Sends `request` through the proxy: the status and body the harness gets.
async fn send(handle: &ProxyHandle, request: serde_json::Value) -> (u16, String) {
    let response = reqwest::Client::new()
        .post(format!("{}/chat/completions", handle.base_url()))
        .json(&request)
        .send()
        .await
        .unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

/// The proxy's events up to the request's `Completed`, which comes last.
/// A proxy that never reports it fails the test instead of hanging it.
async fn until_completed(events: &mut mpsc::UnboundedReceiver<ProxyEvent>) -> Vec<ProxyEvent> {
    let mut seen = Vec::new();
    let collect = async {
        while let Some(event) = events.recv().await {
            let last = matches!(event, ProxyEvent::Completed { .. });
            seen.push(event);
            if last {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), collect)
        .await
        .expect("the request's Completed event");
    seen
}

/// The effort a request the engine answered was journaled with. Its
/// `Completed` event is the only one: no `OutputLimitLowered`.
fn journaled_effort(events: &[ProxyEvent]) -> Option<String> {
    match events {
        [
            ProxyEvent::Completed {
                status: 200,
                sent: Some(sent),
                ..
            },
        ] => sent.reasoning_effort.clone(),
        other => panic!("one Completed event: {other:?}"),
    }
}

/// The `reasoning_effort` of each request the engine got.
fn efforts(sent: &Sent) -> Vec<String> {
    sent.lock()
        .unwrap()
        .iter()
        .map(|request| request["reasoning_effort"].as_str().unwrap().to_owned())
        .collect()
}

/// The harness never sees the refusal, the request sent again differs
/// only in its effort, and the journal has the word the engine got.
#[tokio::test]
async fn an_off_the_engine_refuses_is_sent_again_as_none() {
    let (upstream, sent) = engine(&SPLASH_EFFORTS, SPLASH_REFUSAL).await;
    let (handle, mut events) = start(upstream).await;
    let (status, body) = send(&handle, chat("off")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        journaled_effort(&until_completed(&mut events).await).as_deref(),
        Some("none")
    );
    let (first, second) = {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2, "{sent:?}");
        (sent[0].clone(), sent[1].clone())
    };
    let mut renamed = first;
    renamed["reasoning_effort"] = "none".into();
    assert_eq!(second, renamed);
    handle.stop().await;
}

/// Pi streams: the harness gets the stream of the request sent again.
#[tokio::test]
async fn a_streamed_request_is_sent_again_and_streamed() {
    let (upstream, sent) = engine(&SPLASH_EFFORTS, SPLASH_REFUSAL).await;
    let (handle, _events) = start(upstream).await;
    let mut request = chat("off");
    request["stream"] = true.into();
    let (status, body) = send(&handle, request).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("data: [DONE]"), "{body}");
    assert_eq!(efforts(&sent), ["off", "none"]);
    handle.stop().await;
}

/// The same the other way: an engine that offers `off` but not `none`.
#[tokio::test]
async fn a_none_the_engine_refuses_is_sent_as_off() {
    let (upstream, sent) = engine(&["off", "low", "medium", "high"], SPLASH_REFUSAL).await;
    let (handle, _events) = start(upstream).await;
    let (status, body) = send(&handle, chat("none")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(efforts(&sent), ["none", "off"]);
    handle.stop().await;
}

/// Once the engine took `none`, a later `off` goes out as `none` at once,
/// and journaled so; a thinking level is left alone.
#[tokio::test]
async fn the_learned_word_replaces_only_the_other_word() {
    let (upstream, sent) = engine(&SPLASH_EFFORTS, SPLASH_REFUSAL).await;
    let (handle, mut events) = start(upstream).await;
    for effort in ["off", "high", "off", "none"] {
        let (status, body) = send(&handle, chat(effort)).await;
        assert_eq!(status, 200, "{effort}: {body}");
        until_completed(&mut events).await;
    }
    assert_eq!(efforts(&sent), ["off", "none", "high", "none", "none"]);
    let (status, _) = send(&handle, chat("off")).await;
    assert_eq!(status, 200);
    assert_eq!(
        journaled_effort(&until_completed(&mut events).await).as_deref(),
        Some("none")
    );
    handle.stop().await;
}

/// An engine that refuses both words: the second refusal is passed on as
/// the engine gave it, and nothing is learned, so the next request goes
/// out as sent.
#[tokio::test]
async fn an_engine_that_takes_neither_word_gets_the_refusal_back() {
    let (upstream, sent) = engine(&["low"], SPLASH_REFUSAL).await;
    let (handle, mut events) = start(upstream).await;
    let (status, body) = send(&handle, chat("off")).await;
    assert_eq!(status, 400);
    assert!(body.contains(SPLASH_REFUSAL), "{body}");
    let events = until_completed(&mut events).await;
    assert!(
        matches!(
            events.as_slice(),
            [
                ProxyEvent::EngineError { message, .. },
                ProxyEvent::Completed { status: 400, .. },
            ] if message.contains(SPLASH_REFUSAL)
        ),
        "{events:?}"
    );
    let (status, _) = send(&handle, chat("off")).await;
    assert_eq!(status, 400);
    assert_eq!(efforts(&sent), ["off", "none", "off", "none"]);
    handle.stop().await;
}

/// Refusals sent no further: each is passed on as it came, twice, so
/// nothing was learned either.
#[tokio::test]
async fn other_refusals_are_passed_on_as_they_came() {
    let cases: [(&str, &str, &'static [&'static str], &str); 2] = [
        (
            "a refusal that names no effort",
            "off",
            &["low"],
            "messages must not be empty",
        ),
        (
            "a refused thinking level",
            "high",
            &["none"],
            SPLASH_REFUSAL,
        ),
    ];
    for (case, effort, accepted, refusal) in cases {
        let (upstream, sent) = engine(accepted, refusal).await;
        let (handle, _events) = start(upstream).await;
        for _ in 0..2 {
            let (status, body) = send(&handle, chat(effort)).await;
            assert_eq!(status, 400, "{case}: {body}");
            assert!(body.contains(refusal), "{case}: {body}");
        }
        assert_eq!(efforts(&sent), [effort, effort], "{case}");
        handle.stop().await;
    }
}
