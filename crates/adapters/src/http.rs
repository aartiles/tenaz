//! How Tenaz builds its HTTP clients. Building one never fails (see
//! [`build`]). A client for a local engine keeps no idle connection (a
//! local server may restart or swap under us, and a half-open pooled
//! connection must never stall the runner) and gives up connecting soon.

use std::sync::Once;
use std::time::Duration;

/// A client with reqwest's defaults.
pub fn client() -> reqwest::Client {
    build(reqwest::Client::builder)
}

/// A client that reaches a server directly, never through an HTTP proxy
/// from the environment, for a key sent in the clear to this machine. It
/// trusts no certificate, so building it cannot fail and an `https://`
/// server is refused at the handshake. The engine proxy builds the same
/// client (`direct_client` in `tenaz-proxy`); change both together.
pub fn direct_client() -> reqwest::Client {
    without_system_roots(reqwest::Client::builder().no_proxy())
}

/// A client for a local engine endpoint.
pub fn local_client() -> reqwest::Client {
    build(local)
}

fn local() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(5))
}

/// Said once: building a client with the system's certificates failed.
static WARNED: Once = Once::new();

/// The client `builder` makes. On Linux, building one fails when the
/// system has no CA certificates (a container without `ca-certificates`):
/// then it is built trusting none, so `http://` still works and an
/// `https://` server is refused at the handshake. `builder` may set only
/// what cannot fail once the system's certificates are left out.
fn build(builder: impl Fn() -> reqwest::ClientBuilder) -> reqwest::Client {
    builder().build().unwrap_or_else(|error| {
        WARNED.call_once(|| {
            tracing::warn!(
                error = ?error,
                "could not build the HTTP client with the system's certificates; \
                 https servers will be refused"
            );
        });
        without_system_roots(builder())
    })
}

/// The client `builder` makes, trusting no certificate. Building it
/// loads nothing from the system.
fn without_system_roots(builder: reqwest::ClientBuilder) -> reqwest::Client {
    builder
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a client that trusts no certificate loads nothing that can fail")
}

#[cfg(test)]
mod tests {
    use super::build;

    /// A builder that fails still gives a client, with the builder's own
    /// settings, that reaches a local engine over plain http. reqwest
    /// refuses to skip the host name check unless the client trusts only
    /// the certificates it was given: here that stands for a Linux system
    /// without a CA bundle.
    #[tokio::test]
    async fn a_builder_that_fails_still_gives_a_client_with_its_settings() {
        let failing = || {
            reqwest::Client::builder()
                .user_agent("tenaz-test")
                .no_proxy()
                .tls_danger_accept_invalid_hostnames(true)
        };
        assert!(failing().build().is_err());
        let app = axum::Router::new().route(
            "/v1/models",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                headers[axum::http::header::USER_AGENT]
                    .to_str()
                    .unwrap()
                    .to_owned()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/models", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = build(failing).get(url).send().await.unwrap();
        assert_eq!(response.text().await.unwrap(), "tenaz-test");
    }
}
