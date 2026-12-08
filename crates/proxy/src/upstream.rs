//! Sending a request to the engine, or to the session's endpoint (ADR
//! 0049): held while the lease has the LLM away, a completion that Sushi
//! refuses for its output limit sent once more with the limit it has
//! room for (ADR 0046), and one refused for its word for no reasoning
//! sent once more with the other word (ADR 0048).

use std::time::Instant;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures::StreamExt as _;

use crate::route::{Route, Unroutable};
use crate::{
    Api, JsonObject, Proxy, ProxyEvent, REASONING_EFFORT, elapsed_ms, set_effort, set_output_limit,
};

/// A completion request of an API, as the proxy forwards it.
pub(crate) struct Completion {
    pub(crate) api: Api,
    pub(crate) request: serde_json::Value,
}

/// Where the proxy sends a request, and how.
pub(crate) struct Forward {
    /// The proxy's id of the request.
    pub(crate) request: u64,
    pub(crate) method: axum::http::Method,
    /// The path and query the harness sent it to.
    pub(crate) path: String,
    /// Where it goes, decided as it arrived.
    pub(crate) route: Route,
    /// Its URL there, on the route's own server.
    pub(crate) url: String,
    /// Its headers, with the endpoint's key when it goes to one.
    pub(crate) headers: reqwest::header::HeaderMap,
}

/// A request the proxy did not send, because it could not reach the
/// engine or endpoint or must not send it there: its error, as the
/// harness is answered with it.
pub(crate) struct Unsent {
    status: StatusCode,
    message: String,
}

impl Unsent {
    /// An engine or endpoint not reached (502), which the run waits for
    /// and retries.
    fn upstream(message: String) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            message,
        }
    }
}

impl IntoResponse for Unsent {
    fn into_response(self) -> Response {
        let error =
            serde_json::json!({ "error": { "message": self.message, "type": "proxy_error" } });
        (self.status, axum::Json(error)).into_response()
    }
}

/// The engine's answer, before the proxy passes it on.
pub(crate) struct Upstream {
    pub(crate) status: reqwest::StatusCode,
    pub(crate) headers: reqwest::header::HeaderMap,
    pub(crate) body: futures::stream::BoxStream<'static, std::io::Result<bytes::Bytes>>,
}

impl Upstream {
    /// The answer as the engine streams it.
    fn streamed(response: reqwest::Response) -> Self {
        Self {
            status: response.status(),
            headers: response.headers().clone(),
            body: response
                .bytes_stream()
                .map(|chunk| chunk.map_err(unreadable))
                .boxed(),
        }
    }
}

impl Proxy {
    /// The answer to `body`, sent as `forward` says to the engine or the
    /// session's endpoint, and, for a completion of an API, the request as
    /// last sent ([`Proxy::resend_refused`]).
    pub(crate) async fn answer(
        &self,
        forward: &Forward,
        body: bytes::Bytes,
        completion: Option<Completion>,
    ) -> Result<(Upstream, Option<serde_json::Value>), Unsent> {
        let first = self.send(forward, body).await?;
        let Some(completion) = completion else {
            return Ok((Upstream::streamed(first), None));
        };
        if first.status() != StatusCode::BAD_REQUEST {
            return Ok((Upstream::streamed(first), Some(completion.request)));
        }
        let (upstream, sent) = self.resend_refused(forward, first, completion).await?;
        Ok((upstream, Some(sent)))
    }

    /// The refusal of a request the proxy sends nowhere (`why`): one
    /// while the dial names an endpoint the proxy was not given, with a
    /// 500, which the run does not take for an engine it should wait for;
    /// one whose target is not a path on the server, with a 400.
    pub(crate) fn unroutable(&self, request: u64, why: &Unroutable) -> Unsent {
        let Unroutable::Endpoint(name) = why else {
            return Unsent {
                status: StatusCode::BAD_REQUEST,
                message: "the request target is not a path on the server".to_owned(),
            };
        };
        let message = format!("the engine proxy was given no endpoint named {name}");
        self.observe(ProxyEvent::EngineError {
            request,
            message: message.clone(),
        });
        Unsent {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message,
        }
    }

    /// Sends `body` as `forward` says, once the lease has the LLM back. An
    /// engine not reached is reported.
    async fn send(
        &self,
        forward: &Forward,
        body: bytes::Bytes,
    ) -> Result<reqwest::Response, Unsent> {
        if !self.gate.is_open() {
            let waited = Instant::now();
            self.gate.wait_open().await;
            self.observe(ProxyEvent::Held {
                request: forward.request,
                ms: elapsed_ms(waited),
            });
        }
        // A key sent in the clear goes straight to this machine's server.
        let client = if forward.route.sends_key_in_clear() {
            &self.direct
        } else {
            &self.client
        };
        let sent = client
            .request(forward.method.clone(), &forward.url)
            .headers(forward.headers.clone())
            .body(body)
            .send()
            .await;
        sent.map_err(|error| {
            let message = forward.route.unreachable(error);
            self.observe(ProxyEvent::EngineError {
                request: forward.request,
                message: message.clone(),
            });
            Unsent::upstream(message)
        })
    }

    /// The engine's answer to `completion`, after the 400 it gave
    /// `first`, and the request as last sent. Two kinds of refusal are
    /// not passed on, as the harness would end the session on them: the
    /// request is sent once more instead ([`Fix`]).
    async fn resend_refused(
        &self,
        forward: &Forward,
        first: reqwest::Response,
        completion: Completion,
    ) -> Result<(Upstream, serde_json::Value), Unsent> {
        let Completion { api, request } = completion;
        let status = first.status();
        let headers = first.headers().clone();
        let error = first.bytes().await;
        let resend = error
            .as_ref()
            .ok()
            .and_then(|error| Resend::of(&String::from_utf8_lossy(error), &request, api));
        let Some(resend) = resend else {
            let body = futures::stream::once(std::future::ready(error.map_err(unreadable)));
            let refused = Upstream {
                status,
                headers,
                body: body.boxed(),
            };
            return Ok((refused, request));
        };
        resend.fix.announce(self, forward.request);
        let second = self.send(forward, resend.body.into()).await?;
        resend.fix.settle(&forward.route, second.status());
        Ok((Upstream::streamed(second), resend.request))
    }
}

/// What a request sent again changes.
#[derive(Clone, Copy)]
enum Fix {
    /// The output limit, to the one the engine has room for
    /// ([`tenaz_core::session::fitting_output_limit`]): Sushi refuses a
    /// request whose prompt and output limit together do not fit its
    /// memory (ADR 0046).
    OutputLimit(tenaz_core::session::OutputFit),
    /// The word for no reasoning, to the other one
    /// ([`tenaz_core::effort::other_off_word`]), which the proxy then uses
    /// for every request once the engine takes it (ADR 0048).
    OffWord(&'static str),
}

impl Fix {
    /// Reports the fix before the request is sent again.
    fn announce(self, proxy: &Proxy, request: u64) {
        match self {
            Self::OutputLimit(fit) => proxy.observe(ProxyEvent::OutputLimitLowered {
                request,
                asked: fit.asked,
                fits: fit.fits,
            }),
            // The journal has the word in the request's `sent` settings.
            Self::OffWord(_) => {}
        }
    }

    /// Keeps what the answer of the engine or endpoint (`to`) to the
    /// request sent again (`status`) taught.
    fn settle(self, to: &Route, status: StatusCode) {
        match self {
            // The next request may need a lower limit, or the full one.
            Self::OutputLimit(_) => {}
            Self::OffWord(word) => {
                if status.is_success() {
                    // Set once: a later request already goes out with it.
                    let _ = to.off_word().set(word);
                }
            }
        }
    }
}

/// A request sent again with what the engine's refusal calls for.
struct Resend {
    fix: Fix,
    /// The request as sent again, and its body.
    request: serde_json::Value,
    body: Vec<u8>,
}

impl Resend {
    /// The resend of `request` of `api` that the engine's `error` calls for.
    /// `None` when it calls for none, or for a request that is not a JSON
    /// object.
    fn of(error: &str, request: &serde_json::Value, api: Api) -> Option<Self> {
        Self::output_limit(error, request, api).or_else(|| Self::off_word(error, request))
    }

    /// With the output limit the engine names as fitting.
    fn output_limit(error: &str, request: &serde_json::Value, api: Api) -> Option<Self> {
        let fit = tenaz_core::session::fitting_output_limit(error)?;
        Self::new(Fix::OutputLimit(fit), request, |object| {
            set_output_limit(object, api, fit.fits);
        })
    }

    /// With the other word for no reasoning, when the engine refused the
    /// effort and the request is at one of the two words.
    fn off_word(error: &str, request: &serde_json::Value) -> Option<Self> {
        if !tenaz_core::effort::refuses_effort(error) {
            return None;
        }
        let sent = request.get(REASONING_EFFORT)?.as_str()?;
        let word = tenaz_core::effort::other_off_word(sent)?;
        Self::new(Fix::OffWord(word), request, |object| {
            set_effort(object, word);
        })
    }

    /// `request` changed by `edit`, and its body.
    fn new(
        fix: Fix,
        request: &serde_json::Value,
        edit: impl FnOnce(&mut JsonObject),
    ) -> Option<Self> {
        let mut request = request.clone();
        edit(request.as_object_mut()?);
        let body = serde_json::to_vec(&request).ok()?;
        Some(Self { fix, request, body })
    }
}

/// An answer that broke off, without the URL it came from: an
/// endpoint's may carry a key.
fn unreadable(error: reqwest::Error) -> std::io::Error {
    std::io::Error::other(error.without_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of Sushi's refusal that names the limit that fits.
    const FITS_13186: &str = "max_tokens 13186 fits (asked 16384); maximum context: 99840 tokens";

    fn lowered_to_13186(request: &serde_json::Value, api: Api) -> serde_json::Value {
        Resend::output_limit(FITS_13186, request, api)
            .unwrap()
            .request
    }

    #[test]
    fn every_limit_the_request_names_is_lowered() {
        let both = serde_json::json!({"max_tokens": 16384, "max_completion_tokens": 16384, "stream": true});
        assert_eq!(
            lowered_to_13186(&both, Api::Completions),
            serde_json::json!({"max_tokens": 13186, "max_completion_tokens": 13186, "stream": true})
        );
    }

    #[test]
    fn a_request_without_a_limit_gets_one_under_its_api_s_name() {
        assert_eq!(
            lowered_to_13186(&serde_json::json!({}), Api::Completions),
            serde_json::json!({"max_tokens": 13186})
        );
        assert_eq!(
            lowered_to_13186(&serde_json::json!({}), Api::Responses),
            serde_json::json!({"max_output_tokens": 13186})
        );
    }

    #[test]
    fn a_request_that_is_not_an_object_is_not_sent_again() {
        let refused = serde_json::json!([1]);
        assert!(Resend::output_limit(FITS_13186, &refused, Api::Completions).is_none());
    }

    /// A refusal that names both an effort and a limit that fits is sent
    /// again with that limit only: a request is sent again once.
    #[test]
    fn a_limit_that_fits_comes_before_the_word_for_no_reasoning() {
        let request = serde_json::json!({"reasoning_effort": "off", "max_tokens": 16384});
        let error = format!("invalid reasoning_effort; {FITS_13186}");
        let resend = Resend::of(&error, &request, Api::Completions).unwrap();
        assert!(matches!(resend.fix, Fix::OutputLimit(_)));
        assert_eq!(
            resend.request,
            serde_json::json!({"reasoning_effort": "off", "max_tokens": 13186})
        );
    }

    /// Only the top-level `reasoning_effort` of a chat completion is
    /// renamed: the Responses API's `reasoning.effort` is passed on.
    #[test]
    fn a_responses_effort_is_not_renamed() {
        let request = serde_json::json!({"reasoning": {"effort": "off"}});
        assert!(Resend::off_word("invalid reasoning_effort", &request).is_none());
    }
}
