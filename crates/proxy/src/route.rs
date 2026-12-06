//! Where a request goes: the run's engine, or the endpoint the session's
//! role is served by (ADR 0049). Each is a [`Route`], which keeps what
//! the proxy learns about it. The orchestrator names the session's
//! endpoint on an [`EndpointDial`]; a request that arrives while it names
//! none goes to the engine, as the harness sent it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use reqwest::Url;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use tenaz_core::endpoints::{EndpointDial, may_carry_a_key};
use thiserror::Error;

/// Headers a harness may carry a credential of its own in. None of them
/// is sent to an endpoint other than the engine: only that endpoint's key.
const OTHER_CREDENTIALS: [&str; 3] = ["x-api-key", "api-key", "cookie"];

/// The run's engine or another endpoint, as the proxy reaches it.
#[derive(Clone)]
pub struct Route {
    /// Its base URL, without a trailing `/`: the engine's origin
    /// (`http://127.0.0.1:12345`), or an endpoint's API base
    /// (`https://api.example.com/v1`).
    base: String,
    kind: Kind,
    /// Its word for no reasoning, once it refused the other one and took
    /// this one (ADR 0048). Shared by the clones of this route.
    off_word: Arc<OnceLock<&'static str>>,
}

#[derive(Clone)]
enum Kind {
    /// Sent each request at the path and with the credentials the
    /// harness sent.
    Engine,
    /// Sent each request under its own base, with its key.
    Endpoint {
        name: String,
        /// `Bearer <key>`, marked sensitive so that no debug output
        /// shows it.
        authorization: HeaderValue,
        /// Reached over plain `http://`, which is only allowed on this
        /// machine.
        in_clear: bool,
    },
}

/// No URL and no key: a URL may carry a key of its own.
impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

/// An endpoint the proxy will not send its key to. The key itself is
/// never named.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BadEndpoint {
    #[error("the key of endpoint {0} has characters an HTTP header cannot carry")]
    Key(String),
    #[error(
        "endpoint {0} has a URL the HTTP client cannot read: give it an http:// or https:// URL"
    )]
    Url(String),
    #[error(
        "endpoint {0} is a plain http:// URL on another machine, where its key would cross \
         the network unencrypted: give it an https:// URL"
    )]
    Cleartext(String),
    #[error(
        "the URL of endpoint {0} has user info, a query or a fragment, where a key may be \
         written: give the key in its variable instead"
    )]
    UrlCarries(String),
}

impl Route {
    /// The endpoint `name` at `base_url`, sent `key` as a bearer token.
    /// The URL is judged as the client will read it, not as written: a
    /// key goes over `https://`, or over plain `http://` to this machine
    /// alone.
    pub fn new(name: &str, base_url: &str, key: &str) -> Result<Self, BadEndpoint> {
        let Judged { url, in_clear } = judged(name, base_url)?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| BadEndpoint::Key(name.to_owned()))?;
        authorization.set_sensitive(true);
        Ok(Self {
            kind: Kind::Endpoint {
                name: name.to_owned(),
                authorization,
                in_clear,
            },
            ..Self::engine(url.as_str())
        })
    }

    /// The run's engine at `origin`.
    pub(crate) fn engine(origin: &str) -> Self {
        Self {
            base: origin.trim_end_matches('/').to_owned(),
            kind: Kind::Engine,
            off_word: Arc::default(),
        }
    }

    /// The endpoint's name; `None` for the engine.
    pub(crate) fn endpoint(&self) -> Option<&str> {
        match &self.kind {
            Kind::Engine => None,
            Kind::Endpoint { name, .. } => Some(name),
        }
    }

    /// The URL of a request the harness sent to the proxy at `path`: on
    /// the engine, the same path; on an endpoint, the `/v1` the harness
    /// was given taken off (a path without it is kept whole) and the
    /// endpoint's base put on. `None` for a
    /// target that is not a path (`*`, which would turn
    /// `http://localhost` into the host `localhost*`), and for one that
    /// would leave the base: name another server, or climb out of the
    /// base's path with `..` (the key would go along).
    pub(crate) fn url(&self, path: &str) -> Option<String> {
        if !path.starts_with('/') {
            return None;
        }
        let rest = match self.kind {
            Kind::Engine => path,
            Kind::Endpoint { .. } => path
                .strip_prefix("/v1")
                .filter(|rest| rest.is_empty() || rest.starts_with(['/', '?']))
                .unwrap_or(path),
        };
        let url = format!("{}{rest}", self.base);
        let within = match (Url::parse(&self.base), Url::parse(&url)) {
            (Ok(base), Ok(joined)) => stays_within(&base, &joined),
            _ => false,
        };
        within.then_some(url)
    }

    /// Puts an endpoint's key in place of whatever the harness sent, and
    /// takes out the harness's other credentials. The engine gets the
    /// harness's own.
    pub(crate) fn authorize(&self, headers: &mut HeaderMap) {
        let Kind::Endpoint { authorization, .. } = &self.kind else {
            return;
        };
        for name in OTHER_CREDENTIALS {
            headers.remove(name);
        }
        headers.insert(AUTHORIZATION, authorization.clone());
    }

    /// The text of `error`, which reaching this route gave, as the run
    /// reads an engine not reached. An endpoint is named, not shown, and
    /// the causes of the error follow (a TLS, DNS or refused connection):
    /// none of them carries the URL.
    pub(crate) fn unreachable(&self, error: reqwest::Error) -> String {
        let Kind::Endpoint { name, .. } = &self.kind else {
            return tenaz_core::session::engine_unreachable_text(error);
        };
        let error = error.without_url();
        let mut text = format!("endpoint {name}: {error}");
        for cause in std::iter::successors(std::error::Error::source(&error), |e| e.source()) {
            let _ = write!(text, ": {cause}");
        }
        tenaz_core::session::engine_unreachable_text(text)
    }

    /// An endpoint's key goes over plain `http://`, which [`Route::new`]
    /// allows only to this machine.
    pub(crate) fn sends_key_in_clear(&self) -> bool {
        matches!(self.kind, Kind::Endpoint { in_clear: true, .. })
    }

    /// Its word for no reasoning, once learned (ADR 0048).
    pub(crate) fn off_word(&self) -> &OnceLock<&'static str> {
        &self.off_word
    }
}

/// Whether the proxy will send the key of endpoint `name` to `base_url`,
/// as [`Route::new`] judges it: `tenaz init` refuses what a run would.
pub fn check_endpoint_url(name: &str, base_url: &str) -> Result<(), BadEndpoint> {
    judged(name, base_url).map(|_| ())
}

/// An endpoint's URL the proxy will send its key to.
struct Judged {
    /// As the client will read it.
    url: Url,
    /// Whether the key crosses plain `http://` (to this machine alone).
    in_clear: bool,
}

fn judged(name: &str, base_url: &str) -> Result<Judged, BadEndpoint> {
    let refused = |why: fn(String) -> BadEndpoint| Err(why(name.to_owned()));
    if may_carry_a_key(base_url) {
        return refused(BadEndpoint::UrlCarries);
    }
    let Ok(url) = Url::parse(base_url) else {
        return refused(BadEndpoint::Url);
    };
    if carries_a_key(&url) {
        return refused(BadEndpoint::UrlCarries);
    }
    let in_clear = match url.scheme() {
        "https" => false,
        "http" if url.host_str().is_some_and(is_this_machine) => true,
        "http" => return refused(BadEndpoint::Cleartext),
        _ => return refused(BadEndpoint::Url),
    };
    Ok(Judged { url, in_clear })
}

/// A parsed URL with user info, a query or a fragment, where a key may
/// be written.
fn carries_a_key(url: &Url) -> bool {
    let user_info = !url.username().is_empty() || url.password().is_some();
    user_info || url.query().is_some() || url.fragment().is_some()
}

/// `localhost` or a loopback address, as a parsed URL gives its host
/// (lower case, an IPv6 address in brackets). A name under `.localhost`
/// is not: it may be looked up in DNS.
fn is_this_machine(host: &str) -> bool {
    let address = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || address
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The run's other endpoints by name, and the dial that names the
/// session's.
#[derive(Clone, Debug)]
pub struct Routes {
    dial: EndpointDial,
    by_name: BTreeMap<String, Route>,
}

/// Why the proxy sends a request nowhere.
#[derive(Debug)]
pub(crate) enum Unroutable {
    /// The dial names an endpoint the proxy was not given: the request
    /// is refused, never sent to the engine in its place.
    Endpoint(String),
    /// Its target, put on the route's base, names another server.
    Target,
}

impl Routes {
    /// The routes `by_name`, with a dial of their own that names none.
    pub fn new(by_name: BTreeMap<String, Route>) -> Self {
        Self {
            dial: EndpointDial::new(),
            by_name,
        }
    }

    /// The dial these routes are picked by: the orchestrator names each
    /// session's endpoint on it.
    pub fn dial(&self) -> EndpointDial {
        self.dial.clone()
    }

    /// Where the current session's requests go: its endpoint, or the
    /// `engine` while the dial names none.
    pub(crate) fn target(&self, engine: &Route) -> Result<Route, Unroutable> {
        let Some(name) = self.dial.current() else {
            return Ok(engine.clone());
        };
        self.by_name
            .get(&name)
            .cloned()
            .ok_or(Unroutable::Endpoint(name))
    }
}

/// Whether `joined` is on `base`'s server and under its path.
fn stays_within(base: &Url, joined: &Url) -> bool {
    let prefix = base.path().trim_end_matches('/');
    let path = joined.path();
    let under = path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'));
    joined.origin() == base.origin() && under
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(base: &str) -> Route {
        Route::new("cloud", base, "sk-test").unwrap()
    }

    /// The `/v1` the harness was given is replaced by the endpoint's own
    /// path; a query stays, and a path without `/v1` is kept whole.
    #[test]
    fn a_path_goes_under_the_endpoint_s_base() {
        let cloud = route("https://api.example.com/api/v1/");
        let cases = [
            (
                "/v1/chat/completions",
                "https://api.example.com/api/v1/chat/completions",
            ),
            (
                "/v1/models?limit=5",
                "https://api.example.com/api/v1/models?limit=5",
            ),
            ("/v1", "https://api.example.com/api/v1"),
            ("/v10/models", "https://api.example.com/api/v1/v10/models"),
            ("/health", "https://api.example.com/api/v1/health"),
        ];
        for (path, url) in cases {
            assert_eq!(cloud.url(path).as_deref(), Some(url), "{path}");
        }
    }

    /// A request target that is not a path (`OPTIONS *`) would, put on a
    /// base without a path, name another host; one with `..` would leave
    /// the base's path. Neither is sent anywhere.
    #[test]
    fn a_target_that_is_not_a_path_names_no_url() {
        let engine = Route::engine("http://127.0.0.1:12345");
        for base in [
            "http://localhost",
            "https://api.example.com",
            "https://api.example.com/api/v1",
        ] {
            assert_eq!(route(base).url("*"), None, "{base}");
        }
        assert_eq!(engine.url("*"), None);
        let cloud = route("https://api.example.com/api/v1");
        for path in [
            "/v1/../../admin",
            "/v1/%2e%2e/%2E%2E/admin",
            "/v1/.%2e/.%2e/admin",
            "/v1\\..\\..\\admin",
            "/../admin",
        ] {
            assert_eq!(cloud.url(path), None, "{path}");
        }
        assert!(route("http://localhost").url("/v1/models").is_some());
        for path in ["/v1/a/../models", "/v1?x", "//evil.example/x"] {
            assert!(cloud.url(path).is_some(), "{path}");
        }
    }

    /// The key replaces the harness's own, the harness's other
    /// credentials are taken out, and debug output hides the key.
    #[test]
    fn the_key_replaces_the_harness_s_credentials_and_is_hidden() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer none"));
        for name in OTHER_CREDENTIALS {
            headers.insert(name, HeaderValue::from_static("local"));
        }
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        route("https://api.example.com/v1").authorize(&mut headers);
        assert_eq!(headers[AUTHORIZATION], "Bearer sk-test");
        assert_eq!(headers.get_all(AUTHORIZATION).iter().count(), 1);
        assert_eq!(headers.len(), 2, "{headers:?}");
        assert!(!format!("{headers:?}").contains("sk-test"), "{headers:?}");
    }

    /// No key is sent in the clear: a plain `http://` endpoint on another
    /// machine is refused, one on this machine is not. A URL that may
    /// carry a key, or hide its host behind user info, is refused too.
    #[test]
    fn a_key_is_not_sent_in_the_clear_to_another_machine() {
        let refused = Route::new("cloud", "http://api.example.com/v1", "sk-test");
        assert_eq!(
            refused.err(),
            Some(BadEndpoint::Cleartext("cloud".to_owned()))
        );
        for url in [
            "http://127.0.0.1:8080/v1",
            "HTTP://LOCALHOST:8080/v1",
            "http://[::1]:8080/v1",
        ] {
            let lan = Route::new("lan", url, "sk-test").unwrap();
            assert!(lan.sends_key_in_clear(), "{url}");
        }
        assert!(!route("https://api.example.com/v1").sends_key_in_clear());
        // As the client reads them, all of these are plain http:// to
        // another machine, whatever they look like.
        for url in [
            "HTTP://api.example.com/v1",
            " http://evil.example.com/v1",
            "http:evil.example.com/v1",
            "http:/evil.example.com/v1",
            "http:\\\\evil.example.com/v1",
            "ht\ttp://evil.example.com/v1",
            "HTTP:evil.example.com",
            "http://sushi.localhost:1/v1",
            "http://localhost.example.com/v1",
            "http://192.168.1.20:8080/v1",
        ] {
            let refused = Route::new("cloud", url, "sk-test").err();
            assert_eq!(
                refused,
                Some(BadEndpoint::Cleartext("cloud".to_owned())),
                "{url:?}"
            );
        }
        for url in [
            "http://localhost:x@api.example.com/v1",
            "https://api.example.com/v1?key=secret",
        ] {
            let refused = Route::new("cloud", url, "sk-test").err();
            assert_eq!(
                refused,
                Some(BadEndpoint::UrlCarries("cloud".to_owned())),
                "{url}"
            );
        }
    }

    /// A route's debug output names neither its URL nor its key.
    #[test]
    fn a_route_s_debug_output_shows_no_url_or_key() {
        let shown = format!("{:?}", route("https://api.example.com/secret-path/v1"));
        assert!(
            !shown.contains("secret-path") && !shown.contains("sk-test"),
            "{shown}"
        );
    }

    /// The engine is sent each request at its own path, with the
    /// harness's credentials.
    #[test]
    fn the_engine_gets_the_request_as_the_harness_sent_it() {
        let engine = Route::engine("http://127.0.0.1:12345/");
        assert_eq!(
            engine.url("/v1/chat/completions?x=1").as_deref(),
            Some("http://127.0.0.1:12345/v1/chat/completions?x=1")
        );
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer none"));
        headers.insert("x-api-key", HeaderValue::from_static("local"));
        let sent = headers.clone();
        engine.authorize(&mut headers);
        assert_eq!(headers, sent);
    }

    /// The dial picks the route as a request arrives: none is the engine,
    /// a name the proxy was not given is refused, not sent to the engine.
    #[test]
    fn the_dial_picks_the_route() {
        let routes = Routes::new(BTreeMap::from([(
            "cloud".to_owned(),
            route("https://api.example.com/v1"),
        )]));
        let dial = routes.dial();
        let engine = Route::engine("http://127.0.0.1:12345");
        let target = |routes: &Routes| {
            routes
                .target(&engine)
                .map(|route| route.endpoint().map(str::to_owned))
        };
        assert!(matches!(target(&routes), Ok(None)));
        dial.set(Some("cloud".to_owned()));
        assert!(matches!(target(&routes), Ok(Some(name)) if name == "cloud"));
        dial.set(Some("other".to_owned()));
        assert!(matches!(target(&routes), Err(Unroutable::Endpoint(name)) if name == "other"));
    }
}
