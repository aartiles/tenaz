//! A session's requests go to its role's endpoint, with that endpoint's
//! key, and every other request to the run's engine, without it (ADR
//! 0049). Two fake upstreams stand for the engine and a cloud API.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse as _;
use tenaz_core::endpoints::EndpointDial;
use tenaz_core::lease::Gate;
use tenaz_proxy::{Proxy, ProxyEvent, ProxyHandle, Route, Routes};

/// One request an upstream was sent.
#[derive(Clone, Debug)]
struct Hit {
    path: String,
    authorization: Option<String>,
    /// Which of the other headers a harness may send a credential in
    /// it was sent.
    other_credentials: Vec<&'static str>,
    body: serde_json::Value,
}

type Seen = Arc<Mutex<Vec<Hit>>>;

/// The refusal an upstream answers a request with, if any.
type Refuse = fn(&serde_json::Value, usize) -> Option<&'static str>;

const OTHER_CREDENTIALS: [&str; 3] = ["x-api-key", "api-key", "cookie"];

/// An upstream that answers any chat completion under `prefix`, unless
/// `refuse` gives it a refusal for the request and the count of earlier
/// ones (a 400 with that message).
async fn upstream(
    prefix: &str,
    refuse: impl Fn(&serde_json::Value, usize) -> Option<&'static str> + Send + Sync + 'static,
) -> (SocketAddr, Seen) {
    let refuse = Arc::new(refuse);
    let seen: Seen = Arc::default();
    let kept = seen.clone();
    let path = format!("{prefix}/chat/completions");
    let app = axum::Router::new().route(
        &path,
        axum::routing::post(
            move |uri: axum::http::Uri,
                  headers: HeaderMap,
                  axum::Json(body): axum::Json<serde_json::Value>| async move {
                let authorization = headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_owned());
                let other_credentials = OTHER_CREDENTIALS
                    .into_iter()
                    .filter(|name| headers.contains_key(*name))
                    .collect();
                let mut hits = kept.lock().unwrap();
                let refusal = refuse(&body, hits.len());
                hits.push(Hit {
                    path: uri.to_string(),
                    authorization,
                    other_credentials,
                    body,
                });
                if let Some(message) = refusal {
                    let error = serde_json::json!({"error": {"message": message}});
                    return (StatusCode::BAD_REQUEST, axum::Json(error)).into_response();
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
    (addr, seen)
}

fn answers(_: &serde_json::Value, _: usize) -> Option<&'static str> {
    None
}

/// The proxy in front of `engine`, with the endpoint named `cloud` at
/// `cloud_base`; the dial that names a session's endpoint, and what the
/// proxy reported.
async fn start(
    engine: SocketAddr,
    cloud_base: &str,
) -> (ProxyHandle, EndpointDial, Arc<Mutex<Vec<ProxyEvent>>>) {
    start_with(engine, cloud_base, reqwest::Client::builder().no_proxy()).await
}

/// [`start`], the proxy sending with the client `client` builds.
async fn start_with(
    engine: SocketAddr,
    cloud_base: &str,
    client: reqwest::ClientBuilder,
) -> (ProxyHandle, EndpointDial, Arc<Mutex<Vec<ProxyEvent>>>) {
    let events: Arc<Mutex<Vec<ProxyEvent>>> = Arc::default();
    let sink = events.clone();
    let mut proxy = Proxy::new(
        format!("http://{engine}"),
        client.build().unwrap(),
        Gate::new(),
        Arc::new(move |event| sink.lock().unwrap().push(event)),
    );
    let route = Route::new("cloud", cloud_base, "sk-test").unwrap();
    let routes = Routes::new(BTreeMap::from([("cloud".to_owned(), route)]));
    let dial = routes.dial();
    proxy.endpoints = Some(routes);
    let handle = Arc::new(proxy)
        .start("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    (handle, dial, events)
}

/// Sends a chat completion through the proxy as a harness does, with the
/// key it was given and the effort `effort`; the status it gets.
async fn chat(handle: &ProxyHandle, effort: Option<&str>) -> u16 {
    let mut request = serde_json::json!({"messages": [{"role": "user", "content": "go on"}]});
    if let Some(effort) = effort {
        request["reasoning_effort"] = effort.into();
    }
    send(handle, &request).await
}

/// Sends `request` through the proxy as a harness does; the status it gets.
async fn send(handle: &ProxyHandle, request: &serde_json::Value) -> u16 {
    reply(handle, request).await.status().as_u16()
}

/// Sends `request` through the proxy as a harness does; the reply it gets.
async fn reply(handle: &ProxyHandle, request: &serde_json::Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}/chat/completions", handle.base_url()))
        .bearer_auth("none")
        .json(request)
        .send()
        .await
        .unwrap()
}

fn taken(seen: &Seen) -> Vec<Hit> {
    std::mem::take(&mut *seen.lock().unwrap())
}

/// Where each request went, and with what key.
fn places(hits: &[Hit]) -> Vec<(&str, Option<&str>)> {
    hits.iter()
        .map(|h| (h.path.as_str(), h.authorization.as_deref()))
        .collect()
}

fn efforts(hits: &[Hit]) -> Vec<&str> {
    hits.iter()
        .map(|h| h.body["reasoning_effort"].as_str().unwrap())
        .collect()
}

const CLOUD: (&str, Option<&str>) = ("/api/v1/chat/completions", Some("Bearer sk-test"));
const ENGINE: (&str, Option<&str>) = ("/v1/chat/completions", Some("Bearer none"));

/// While the dial names the endpoint, requests go to it under its own
/// path with its key in place of the harness's; before and after, to the
/// engine with the harness's own.
#[tokio::test]
async fn a_session_s_requests_go_to_its_endpoint_with_its_key() {
    let (engine, at_engine) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("/api/v1", answers).await;
    let (handle, dial, _) = start(engine, &format!("http://{cloud}/api/v1")).await;

    assert_eq!(chat(&handle, None).await, 200);
    assert_eq!(places(&taken(&at_engine)), [ENGINE]);

    dial.set(Some("cloud".to_owned()));
    assert_eq!(chat(&handle, None).await, 200);
    assert_eq!(places(&taken(&at_cloud)), [CLOUD]);
    assert!(taken(&at_engine).is_empty());

    dial.set(None);
    assert_eq!(chat(&handle, None).await, 200);
    assert_eq!(places(&taken(&at_engine)), [ENGINE]);
    assert!(taken(&at_cloud).is_empty());
}

/// Each response is reported with the endpoint that gave it, so the run
/// can keep what it learns of the engine to the engine's own. The body
/// is read whole: the proxy reports a response when its body stream
/// ends, which is before it sends the body's last chunk.
#[tokio::test]
async fn a_response_is_reported_with_the_endpoint_that_gave_it() {
    let (engine, _) = upstream("/v1", answers).await;
    let (cloud, _) = upstream("/api/v1", answers).await;
    let (handle, dial, events) = start(engine, &format!("http://{cloud}/api/v1")).await;
    let request = serde_json::json!({"messages": [{"role": "user", "content": "go on"}]});
    for named in [None, Some("cloud")] {
        dial.set(named.map(str::to_owned));
        reqwest::Client::new()
            .post(format!("{}/chat/completions", handle.base_url()))
            .json(&request)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }

    let answered: Vec<Option<String>> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            ProxyEvent::Completed { endpoint, .. } => Some(endpoint.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(answered, [None, Some("cloud".to_owned())]);
}

/// A request that carries the harness's own credentials goes to the
/// endpoint with the endpoint's key alone.
#[tokio::test]
async fn a_request_carries_only_the_endpoint_s_key() {
    let (engine, at_engine) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("/api/v1", answers).await;
    let (handle, dial, _) = start(engine, &format!("http://{cloud}/api/v1")).await;
    dial.set(Some("cloud".to_owned()));

    let mut request = reqwest::Client::new()
        .post(format!("{}/chat/completions", handle.base_url()))
        .bearer_auth("none");
    for name in OTHER_CREDENTIALS {
        request = request.header(name, "local");
    }
    let status = request
        .json(&serde_json::json!({"messages": []}))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 200);
    let hits = taken(&at_cloud);
    assert_eq!(places(&hits), [CLOUD]);
    assert!(hits[0].other_credentials.is_empty(), "{hits:?}");
    assert!(taken(&at_engine).is_empty());
}

/// A key sent over plain `http://` to an endpoint on this machine never
/// goes through the HTTP proxy the run's client is given, which would see
/// it: here a listener that counts the connections it is offered.
#[tokio::test]
async fn a_key_sent_in_the_clear_bypasses_any_http_proxy() {
    let http_proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", http_proxy.local_addr().unwrap());
    let offered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = offered.clone();
    tokio::spawn(async move {
        while let Ok((connection, _)) = http_proxy.accept().await {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(connection);
        }
    });
    let (engine, _) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("/api/v1", answers).await;
    let client = reqwest::Client::builder().proxy(reqwest::Proxy::all(&proxy_url).unwrap());
    let (handle, dial, _) = start_with(engine, &format!("http://{cloud}/api/v1"), client).await;
    dial.set(Some("cloud".to_owned()));

    assert_eq!(chat(&handle, None).await, 200);
    assert_eq!(places(&taken(&at_cloud)), [CLOUD]);
    assert_eq!(offered.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A request whose target is not a path (`OPTIONS *`) is refused: put
/// on an endpoint's base without a path, it would name another host.
#[tokio::test]
async fn a_target_that_is_not_a_path_is_sent_nowhere() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (engine, at_engine) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("", answers).await;
    let (handle, dial, _) = start(engine, &format!("http://{cloud}")).await;
    dial.set(Some("cloud".to_owned()));

    let mut stream = tokio::net::TcpStream::connect(handle.local_addr)
        .await
        .unwrap();
    let request = "OPTIONS * HTTP/1.1\r\nHost: proxy\r\nConnection: close\r\n\r\n";
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert!(taken(&at_cloud).is_empty());
    assert!(taken(&at_engine).is_empty());
}

/// A request the endpoint refuses for its output limit is sent again to
/// the endpoint, with its key, even when the session closed meanwhile:
/// where a request goes is decided once, as it arrives.
#[tokio::test]
async fn a_request_sent_again_goes_to_the_same_endpoint() {
    let closes: Arc<Mutex<Option<EndpointDial>>> = Arc::default();
    let closing = closes.clone();
    let refuses_once = move |_: &serde_json::Value, earlier: usize| {
        if earlier > 0 {
            return None;
        }
        // The session closes while its request is refused.
        if let Some(dial) = &*closing.lock().unwrap() {
            dial.set(None);
        }
        Some("max_tokens 8000 fits (asked 16384); maximum context: 99840 tokens")
    };
    let (engine, at_engine) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("/api/v1", refuses_once).await;
    let (handle, dial, _) = start(engine, &format!("http://{cloud}/api/v1")).await;
    *closes.lock().unwrap() = Some(dial.clone());
    dial.set(Some("cloud".to_owned()));

    let request = serde_json::json!({"messages": [], "max_tokens": 16384});
    assert_eq!(send(&handle, &request).await, 200);
    let hits = taken(&at_cloud);
    assert_eq!(places(&hits), [CLOUD, CLOUD]);
    assert_eq!(hits[1].body["max_tokens"], 8000);
    assert!(taken(&at_engine).is_empty());
    assert_eq!(dial.current(), None);
}

fn refuses_off(body: &serde_json::Value, _: usize) -> Option<&'static str> {
    (body["reasoning_effort"] == "off").then_some("invalid reasoning_effort")
}

/// What the engine and the endpoint were sent for `reasoning_effort`
/// when the harness sent `off` to the engine, twice to the endpoint, then
/// to the engine again, with `engine` and `cloud` answering as given.
async fn off_words_sent(engine: Refuse, cloud: Refuse) -> (Vec<String>, Vec<String>) {
    let (engine, at_engine) = upstream("/v1", engine).await;
    let (cloud, at_cloud) = upstream("/api/v1", cloud).await;
    let (handle, dial, _) = start(engine, &format!("http://{cloud}/api/v1")).await;
    for endpoint in [None, Some("cloud"), Some("cloud"), None] {
        dial.set(endpoint.map(str::to_owned));
        assert_eq!(chat(&handle, Some("off")).await, 200);
    }
    let sent = |seen: &Seen| -> Vec<String> {
        efforts(&taken(seen))
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    (sent(&at_engine), sent(&at_cloud))
}

/// The word for no reasoning an endpoint takes is learned for it alone:
/// the engine is still sent the harness's word.
#[tokio::test]
async fn an_endpoint_s_word_for_no_reasoning_stays_the_endpoint_s() {
    let (engine, cloud) = off_words_sent(answers, refuses_off).await;
    assert_eq!(engine, ["off", "off"]);
    assert_eq!(cloud, ["off", "none", "none"]);
}

/// The word for no reasoning the engine takes is learned for it alone:
/// the endpoint is still sent the harness's word.
#[tokio::test]
async fn the_engine_s_word_for_no_reasoning_stays_the_engine_s() {
    let (engine, cloud) = off_words_sent(refuses_off, answers).await;
    assert_eq!(engine, ["off", "none", "none"]);
    assert_eq!(cloud, ["off", "off"]);
}

/// An endpoint that cannot be reached is an engine not reached, as the
/// run reads one, that names the endpoint, never its URL, which may say
/// more than its name, and says why.
#[tokio::test]
async fn an_endpoint_not_reached_is_named_without_its_url() {
    let (engine, at_engine) = upstream("/v1", answers).await;
    // No server can listen on port 0: connecting to it fails at once.
    let base = "http://127.0.0.1:0/secret-path/v1";
    let (handle, dial, events) = start(engine, base).await;
    dial.set(Some("cloud".to_owned()));

    let request = serde_json::json!({"messages": [{"role": "user", "content": "go on"}]});
    let answer = reply(&handle, &request).await;
    assert_eq!(answer.status().as_u16(), 502);
    // What the harness reads, and may log, names the endpoint alone.
    let body = answer.text().await.unwrap();
    assert!(body.contains("endpoint cloud"), "{body}");
    assert!(
        !body.contains("secret-path") && !body.contains("sk-test") && !body.contains("127.0.0.1"),
        "{body}"
    );
    assert!(taken(&at_engine).is_empty());
    let events = events.lock().unwrap();
    assert!(
        matches!(
            events.as_slice(),
            [ProxyEvent::EngineError { message, .. }]
                if message.starts_with("engine unreachable: endpoint cloud: ")
                    && !message.contains("secret-path")
                    && !message.contains("sk-test")
                    && message.len() > "engine unreachable: endpoint cloud: error sending request".len()
        ),
        "{events:?}"
    );
}

/// A dial that names an endpoint the proxy was not given is refused with
/// a 500, which the run does not wait out as an engine outage; neither
/// upstream is sent the request.
#[tokio::test]
async fn an_endpoint_the_proxy_was_not_given_is_refused() {
    let (engine, at_engine) = upstream("/v1", answers).await;
    let (cloud, at_cloud) = upstream("/api/v1", answers).await;
    let (handle, dial, events) = start(engine, &format!("http://{cloud}/api/v1")).await;
    dial.set(Some("other".to_owned()));

    assert_eq!(chat(&handle, None).await, 500);
    assert!(taken(&at_engine).is_empty());
    assert!(taken(&at_cloud).is_empty());
    let events = events.lock().unwrap();
    assert!(
        matches!(
            events.as_slice(),
            [ProxyEvent::EngineError { message, .. }] if message.contains("other")
        ),
        "{events:?}"
    );
}
