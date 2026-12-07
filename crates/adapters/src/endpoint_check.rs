//! Asks another endpoint (ADR 0049) for its models: `GET <url>/models`
//! with `Authorization: Bearer <key>`, as an OpenAI-compatible API lists
//! them. An error keeps out the key and the URL.
//!
//! Anthropic's OpenAI-compatible API answers that request 400 without an
//! `anthropic-version` header, though its chat completions need none. The
//! header is sent to every endpoint, expecting an OpenAI-compatible server
//! to ignore a header it does not know (not checked: see
//! `docs/COMPATIBILITY.md`).

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use tenaz_core::ports::{EndpointCheck, EndpointCheckError};
use tenaz_core::session::with_causes;

/// How long an endpoint has to answer.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The API version Anthropic's model list needs a request to name.
const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelItem>,
}

#[derive(Deserialize)]
struct ModelItem {
    id: String,
}

/// How to reach an endpoint: its base URL, its key, and whether the key
/// goes in the clear to this machine (`Route::sends_key_in_clear`): then
/// it is asked directly, never through the environment's HTTP proxy.
#[derive(Clone, Copy)]
pub struct Access<'a> {
    pub url: &'a str,
    pub key: &'a str,
    pub in_clear: bool,
}

impl std::fmt::Debug for Access<'_> {
    /// Never the URL or the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("in_clear", &self.in_clear)
            .finish_non_exhaustive()
    }
}

/// An endpoint's base URL and key, and the client that asks it.
struct Reached {
    url: String,
    key: String,
    client: reqwest::Client,
}

/// The run's other endpoints, by name, each with its URL and key.
pub struct HttpEndpointCheck {
    client: reqwest::Client,
    direct: reqwest::Client,
    endpoints: BTreeMap<String, Reached>,
}

impl std::fmt::Debug for HttpEndpointCheck {
    /// Names the endpoints alone: never a URL or a key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpEndpointCheck")
            .field("endpoints", &self.endpoints.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl HttpEndpointCheck {
    pub fn new() -> Self {
        Self {
            client: crate::http::client(),
            direct: crate::http::direct_client(),
            endpoints: BTreeMap::new(),
        }
    }

    /// With the endpoint `name`, reached as `access` says. The caller
    /// judges the URL first, as `tenaz_proxy::Route::new` does: this sends
    /// the key wherever the URL points.
    #[must_use]
    pub fn with(mut self, name: &str, access: Access<'_>) -> Self {
        let reached = Reached {
            url: access.url.trim_end_matches('/').to_owned(),
            key: access.key.to_owned(),
            client: if access.in_clear {
                self.direct.clone()
            } else {
                self.client.clone()
            },
        };
        self.endpoints.insert(name.to_owned(), reached);
        self
    }
}

impl Default for HttpEndpointCheck {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl EndpointCheck for HttpEndpointCheck {
    async fn models(&self, name: &str) -> Result<Vec<String>, EndpointCheckError> {
        let reached = self
            .endpoints
            .get(name)
            .ok_or_else(|| EndpointCheckError::Unreachable("not one of the run's".into()))?;
        let response = reached
            .client
            .get(format!("{}/models", reached.url))
            .bearer_auth(&reached.key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|e| EndpointCheckError::Unreachable(with_causes(&e.without_url())))?;
        let status = response.status().as_u16();
        match status {
            401 | 403 => return Err(EndpointCheckError::KeyRefused(status)),
            _ if !response.status().is_success() => {
                return Err(EndpointCheckError::Status(status));
            }
            _ => {}
        }
        let list: ModelList = response
            .json()
            .await
            .map_err(|e| EndpointCheckError::NoList(with_causes(&e.without_url())))?;
        Ok(list.data.into_iter().map(|m| m.id).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;

    use super::*;

    const KEY: &str = "sk-test-secret";

    /// Each request's `authorization` and `anthropic-version`, as sent.
    type Seen = Arc<Mutex<Vec<(String, String)>>>;

    /// An endpoint on a free local port that answers `GET /v1/models`
    /// with `status` and `body`, keeping each request's `authorization`
    /// and `anthropic-version` headers.
    async fn endpoint(status: StatusCode, body: &'static str) -> (String, Seen) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let app = axum::Router::new().route(
            "/v1/models",
            axum::routing::get({
                let seen = seen.clone();
                move |headers: HeaderMap| async move {
                    let header = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let asked = (header("authorization"), header("anthropic-version"));
                    seen.lock().unwrap().push(asked);
                    (status, body).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://127.0.0.1:{port}/v1/"), seen)
    }

    fn check(url: &str) -> HttpEndpointCheck {
        HttpEndpointCheck::new().with(
            "cloud",
            Access {
                url,
                key: KEY,
                in_clear: url.starts_with("http://"),
            },
        )
    }

    /// It is asked with its key, and with the API version Anthropic's
    /// model list needs.
    #[tokio::test]
    async fn an_endpoint_lists_its_models_when_asked_with_its_key_and_api_version() {
        let body = r#"{"object":"list","data":[{"id":"frontier"},{"id":"other"}]}"#;
        let (url, seen) = endpoint(StatusCode::OK, body).await;
        let models = check(&url).models("cloud").await;
        assert_eq!(
            *seen.lock().unwrap(),
            [(format!("Bearer {KEY}"), "2023-06-01".to_owned())]
        );
        assert_eq!(models.unwrap(), ["frontier", "other"]);
    }

    /// A refused key is told apart from another error status.
    #[tokio::test]
    async fn a_refused_key_is_told_apart_from_another_status() {
        for (status, body, expected) in [
            (
                StatusCode::UNAUTHORIZED,
                "bad key",
                EndpointCheckError::KeyRefused(401),
            ),
            (
                StatusCode::FORBIDDEN,
                "",
                EndpointCheckError::KeyRefused(403),
            ),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "",
                EndpointCheckError::Status(503),
            ),
        ] {
            let (url, _) = endpoint(status, body).await;
            let answered = check(&url).models("cloud").await;
            assert_eq!(answered, Err(expected), "{status}");
        }
    }

    #[tokio::test]
    async fn an_answer_with_no_list_names_neither_the_key_nor_the_url() {
        let (url, _) = endpoint(StatusCode::OK, "<html>").await;
        let error = check(&url).models("cloud").await.unwrap_err();
        assert!(matches!(error, EndpointCheckError::NoList(_)), "{error:?}");
        let said = error.to_string();
        assert!(!said.contains(KEY) && !said.contains("127.0.0.1"), "{said}");
    }

    /// An endpoint that closes each connection unanswered: the listener
    /// stays bound, so no other process can take its port meanwhile.
    async fn hanging_up() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        format!("http://127.0.0.1:{port}/v1")
    }

    /// The error gives the cause, which reqwest keeps in its sources, and
    /// neither the key nor the URL.
    #[tokio::test]
    async fn an_endpoint_not_reached_says_why_but_not_its_key_or_url() {
        let error = check(&hanging_up().await)
            .models("cloud")
            .await
            .unwrap_err();
        let EndpointCheckError::Unreachable(why) = &error else {
            panic!("{error:?}");
        };
        assert!(why.starts_with("error sending request: "), "{why}");
        assert!(!why.contains(KEY) && !why.contains("127.0.0.1"), "{why}");
    }

    #[test]
    fn its_debug_names_the_endpoints_alone() {
        let shown = format!("{:?}", check("https://api.example.com/v1"));
        assert!(shown.contains("cloud"), "{shown}");
        assert!(
            !shown.contains(KEY) && !shown.contains("example"),
            "{shown}"
        );
    }
}
