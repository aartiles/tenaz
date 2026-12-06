//! Sending a request to the engine: held while the lease has the LLM
//! away, a completion that Sushi refuses for its output limit sent once
//! more with the limit it has room for (ADR 0046), and one refused for
//! its word for no reasoning sent once more with the other word (ADR
//! 0048).

use std::time::Instant;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures::StreamExt as _;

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
    pub(crate) url: String,
    pub(crate) headers: reqwest::header::HeaderMap,
}

/// An engine the proxy could not reach: its error, as the harness is
/// answered with it.
pub(crate) struct Unreachable(String);

impl IntoResponse for Unreachable {
    fn into_response(self) -> Response {
        let error = serde_json::json!({ "error": { "message": self.0, "type": "proxy_error" } });
        (StatusCode::BAD_GATEWAY, axum::Json(error)).into_response()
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
                .map(|chunk| chunk.map_err(std::io::Error::other))
                .boxed(),
        }
    }
}

impl Proxy {
    /// The engine's answer to `body`, sent as `forward` says, and, for a
    /// completion of an API, the request as last sent ([`Proxy::resend_refused`]).
    pub(crate) async fn answer(
        &self,
        forward: &Forward,
        body: bytes::Bytes,
        completion: Option<Completion>,
    ) -> Result<(Upstream, Option<serde_json::Value>), Unreachable> {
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

    /// Sends `body` as `forward` says, once the lease has the LLM back. An
    /// engine not reached is reported.
    async fn send(
        &self,
        forward: &Forward,
        body: bytes::Bytes,
    ) -> Result<reqwest::Response, Unreachable> {
        if !self.gate.is_open() {
            let waited = Instant::now();
            self.gate.wait_open().await;
            self.observe(ProxyEvent::Held {
                request: forward.request,
                ms: elapsed_ms(waited),
            });
        }
        let sent = self
            .client
            .request(forward.method.clone(), &forward.url)
            .headers(forward.headers.clone())
            .body(body)
            .send()
            .await;
        sent.map_err(|error| {
            let message = tenaz_core::session::engine_unreachable_text(&error);
            self.observe(ProxyEvent::EngineError {
                request: forward.request,
                message: message.clone(),
            });
            Unreachable(message)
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
    ) -> Result<(Upstream, serde_json::Value), Unreachable> {
        let Completion { api, request } = completion;
        let status = first.status();
        let headers = first.headers().clone();
        let error = first.bytes().await;
        let resend = error
            .as_ref()
            .ok()
            .and_then(|error| Resend::of(&String::from_utf8_lossy(error), &request, api));
        let Some(resend) = resend else {
            let body =
                futures::stream::once(std::future::ready(error.map_err(std::io::Error::other)));
            let refused = Upstream {
                status,
                headers,
                body: body.boxed(),
            };
            return Ok((refused, request));
        };
        resend.fix.announce(self, forward.request);
        let second = self.send(forward, resend.body.into()).await?;
        resend.fix.settle(self, second.status());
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

    /// Keeps what the engine's answer to the request sent again
    /// (`status`) taught.
    fn settle(self, proxy: &Proxy, status: StatusCode) {
        match self {
            // The next request may need a lower limit, or the full one.
            Self::OutputLimit(_) => {}
            Self::OffWord(word) => {
                if status.is_success() {
                    // Set once: a later request already goes out with it.
                    let _ = proxy.off_word.set(word);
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
