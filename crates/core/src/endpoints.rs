//! Endpoints other than the run's engine, and the roles they serve: the
//! `--endpoint NAME=URL`, `--endpoint-key NAME=ENV` and
//! `--endpoint-for ROLE=NAME` pairs `init` checks and pins in `run.json`
//! (ADR 0049). A role without an entry is served by the run's engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::role::Role;
use crate::role_models::{Flag, RolePick, pairs, role_names, split_pair};

/// An endpoint other than the run's engine. Its key is never pinned: only
/// the name of the environment variable `tenaz run` reads it from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    /// Its OpenAI-compatible base URL (`https://api.example.com/v1`).
    pub url: String,
    pub key_env: String,
}

/// The run's other endpoints by name, and the roles each serves. Every
/// role names a declared endpoint, from the flags and from `run.json`
/// alike, so a role is never sent to the run's engine by a name that went
/// missing. The other checks of the flags (a key and a role for each
/// endpoint, the URL, the variable's name) are not made again on a
/// `run.json` edited by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Pinned", into = "Pinned")]
pub struct Endpoints {
    declared: BTreeMap<String, Endpoint>,
    by_role: BTreeMap<Role, String>,
}

/// The endpoint the current session's requests go to, by name: set by
/// the orchestrator as it opens the session's harness and cleared before
/// it closes it, read by the engine proxy (ADR 0049). `None` is the run's
/// engine, so a request from a harness being stopped never reaches
/// another endpoint. One session runs at a time: the dial names that
/// one's endpoint, or none.
#[derive(Clone, Debug, Default)]
pub struct EndpointDial(Arc<Mutex<Option<String>>>);

impl EndpointDial {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, endpoint: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = endpoint;
    }

    /// Names `endpoint` until the guard is dropped, whatever ends the
    /// session: its close, an error, a cancelled future or a panic.
    pub fn name(&self, endpoint: Option<String>) -> Named {
        self.set(endpoint);
        Named(self.clone())
    }

    /// The current session's endpoint; `None` for the run's engine.
    pub fn current(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// An endpoint named on a dial; dropping it names none.
#[must_use = "the dial names no endpoint once this is dropped"]
#[derive(Debug)]
pub struct Named(EndpointDial);

impl Drop for Named {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

/// `Endpoints` as `run.json` keeps them, beside `roleModels`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pinned {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    endpoints: BTreeMap<String, Endpoint>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    role_endpoints: BTreeMap<Role, String>,
}

impl TryFrom<Pinned> for Endpoints {
    type Error = String;
    /// A role naming an endpoint `run.json` does not list is refused, in
    /// the file's own words; an endpoint no role names is kept unused.
    fn try_from(pinned: Pinned) -> Result<Self, String> {
        let declared = pinned.endpoints;
        if let Some((role, name)) = unknown_endpoint(&declared, &pinned.role_endpoints) {
            return Err(format!(
                "roleEndpoints.{role} names {name}, which endpoints does not list"
            ));
        }
        Ok(Endpoints {
            declared,
            by_role: pinned.role_endpoints,
        })
    }
}

/// The first role whose endpoint is not in `declared`.
fn unknown_endpoint<'a>(
    declared: &BTreeMap<String, Endpoint>,
    by_role: &'a BTreeMap<Role, String>,
) -> Option<(Role, &'a str)> {
    by_role
        .iter()
        .find(|(_, name)| !declared.contains_key(*name))
        .map(|(role, name)| (*role, name.as_str()))
}

impl From<Endpoints> for Pinned {
    fn from(endpoints: Endpoints) -> Self {
        Pinned {
            endpoints: endpoints.declared,
            role_endpoints: endpoints.by_role,
        }
    }
}

impl Endpoints {
    /// `declared` and `by_role`, when they agree.
    fn checked(
        declared: BTreeMap<String, Endpoint>,
        by_role: BTreeMap<Role, String>,
    ) -> Result<Self, EndpointError> {
        if let Some((role, _)) = unknown_endpoint(&declared, &by_role) {
            return Err(EndpointError::UnknownEndpoint {
                role,
                declared: names(&declared),
            });
        }
        if let Some(name) = declared.keys().find(|n| !by_role.values().any(|v| v == *n)) {
            return Err(EndpointError::Unused(name.clone()));
        }
        Ok(Endpoints { declared, by_role })
    }

    pub fn is_empty(&self) -> bool {
        self.by_role.is_empty()
    }

    /// The endpoint that serves `role`, with its name; `None` for the
    /// run's engine.
    pub fn for_role(&self, role: Role) -> Option<(&str, &Endpoint)> {
        let name = self.by_role.get(&role)?;
        self.declared.get(name).map(|e| (name.as_str(), e))
    }

    /// The endpoints by name.
    pub fn declared(&self) -> &BTreeMap<String, Endpoint> {
        &self.declared
    }

    /// The environment variables the endpoints' keys are read from, each
    /// once: two endpoints may share one.
    pub fn key_envs(&self) -> BTreeSet<&str> {
        self.declared.values().map(|e| e.key_env.as_str()).collect()
    }

    /// The name of the endpoint each role on one is served by.
    pub fn by_role(&self) -> &BTreeMap<Role, String> {
        &self.by_role
    }

    /// Why a run with these endpoints cannot go without the engine proxy,
    /// which is what sends a role to its endpoint.
    pub fn proxy_refusal(&self, no_proxy: bool) -> Option<&'static str> {
        (no_proxy && !self.is_empty()).then_some(
            "a role on another endpoint (--endpoint-for) needs the engine proxy; leave out --no-proxy",
        )
    }
}

/// The three flags as given.
#[derive(Clone, Copy, Debug)]
pub struct EndpointFlags<'a> {
    pub endpoints: &'a [String],
    pub keys: &'a [String],
    pub roles: &'a [String],
}

const ENDPOINT: &str = "--endpoint";
const KEY: &str = "--endpoint-key";
const FOR: Flag = Flag {
    name: "--endpoint-for",
    value: "NAME",
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EndpointError {
    /// The pair is not repeated: what was given may be a URL with a key.
    #[error("--endpoint expects NAME=URL")]
    Syntax,
    /// Nor is the name, which may be part of a URL.
    #[error("--endpoint expects NAME=URL, where a name is letters, digits, - and _")]
    BadName,
    #[error("--endpoint {0}: the URL is not http:// or https:// with a host")]
    BadUrl(String),
    #[error(
        "--endpoint {0}: a URL with a user, a query or a fragment may carry a key; give the key with --endpoint-key"
    )]
    UrlCarries(String),
    #[error("{flag} {name} is given twice")]
    Twice { flag: &'static str, name: String },
    /// The name given is not repeated: it may be a key.
    #[error("--endpoint-key names no --endpoint; the endpoints are: {0}")]
    UnknownKey(String),
    #[error("--endpoint-for {role} names no --endpoint; the endpoints are: {declared}")]
    UnknownEndpoint { role: Role, declared: String },
    #[error("--endpoint-for {0} is given twice")]
    RoleTwice(Role),
    /// Nor is a malformed `--endpoint-key` or `--endpoint-for`.
    #[error("--endpoint-key expects NAME=ENV, where NAME is an --endpoint's")]
    KeySyntax,
    #[error(
        "--endpoint-for expects ROLE=NAME, where NAME is an --endpoint's and ROLE one of: {}",
        role_names()
    )]
    ForSyntax,
    #[error(
        "--endpoint-key {0}: not an environment variable name; give the name of the variable that holds the key, not the key"
    )]
    BadEnv(String),
    #[error(
        "--endpoint-key {0}: no variable of that name holds a key; give the name of the variable that holds the key, not the key"
    )]
    NoKeyInEnv(String),
    #[error("--endpoint {0} needs an --endpoint-key {0}=ENV")]
    NoKeyFlag(String),
    #[error("--endpoint {0} serves no role; give it one with --endpoint-for ROLE={0}")]
    Unused(String),
    #[error("--endpoint-for {0} needs a --model-for {0}")]
    NoModel(Role),
    #[error("--endpoint-for {0} needs a --context-window-for {0}")]
    NoWindow(Role),
}

impl EndpointFlags<'_> {
    /// The endpoints these flags declare, and the roles they serve. Each
    /// endpoint needs a key in a variable that `holds_key`, and at least one
    /// role, and each such role a model and a context window of its own
    /// (`picks`), since nothing on another endpoint can be read from the
    /// run's engine. An error repeats no URL and nothing malformed, since
    /// what was given may be or carry a key. It does repeat an
    /// `--endpoint` name that is well formed, so a key put where a name
    /// goes would be repeated.
    pub fn parse(
        self,
        picks: &BTreeMap<Role, RolePick>,
        holds_key: impl Fn(&str) -> bool,
    ) -> Result<Endpoints, EndpointError> {
        let urls = urls(self.endpoints)?;
        let mut keys = keys(&urls, self.keys, holds_key)?;
        let by_role = roles(&urls, picks, self.roles)?;
        let mut declared = BTreeMap::new();
        for (name, url) in urls {
            let key_env = keys
                .remove(&name)
                .ok_or_else(|| EndpointError::NoKeyFlag(name.clone()))?;
            declared.insert(name, Endpoint { url, key_env });
        }
        Endpoints::checked(declared, by_role)
    }
}

/// The `--endpoint` pairs: each name once, with an HTTP URL. This is a
/// first sieve: whether the key may be sent to the URL is the proxy's
/// to judge (`check_endpoint_url`), and `init` asks it too.
fn urls(raw: &[String]) -> Result<BTreeMap<String, String>, EndpointError> {
    let mut urls = BTreeMap::new();
    for pair in raw {
        let (name, url) = split_pair(pair).ok_or(EndpointError::Syntax)?;
        if !is_name(name) {
            return Err(EndpointError::BadName);
        }
        let (name, url) = (name.to_owned(), url.to_owned());
        if may_carry_a_key(&url) {
            return Err(EndpointError::UrlCarries(name));
        }
        if !is_http_url(&url) {
            return Err(EndpointError::BadUrl(name));
        }
        if urls.insert(name.clone(), url).is_some() {
            return Err(EndpointError::Twice {
                flag: ENDPOINT,
                name,
            });
        }
    }
    Ok(urls)
}

/// The `--endpoint-key` pairs, each naming a declared endpoint once.
fn keys(
    urls: &BTreeMap<String, String>,
    raw: &[String],
    holds_key: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>, EndpointError> {
    let mut keys = BTreeMap::new();
    for pair in raw {
        let (name, env) = split_pair(pair)
            .filter(|(name, _)| is_name(name))
            .ok_or(EndpointError::KeySyntax)?;
        let (name, env) = (name.to_owned(), env.to_owned());
        if !urls.contains_key(&name) {
            return Err(EndpointError::UnknownKey(names(urls)));
        }
        if !is_env_name(&env) {
            return Err(EndpointError::BadEnv(name));
        }
        if !holds_key(&env) {
            return Err(EndpointError::NoKeyInEnv(name));
        }
        if keys.insert(name.clone(), env).is_some() {
            return Err(EndpointError::Twice { flag: KEY, name });
        }
    }
    Ok(keys)
}

/// The `--endpoint-for` pairs: each role once, on a declared endpoint,
/// with a model and a window of its own.
fn roles(
    urls: &BTreeMap<String, String>,
    picks: &BTreeMap<Role, RolePick>,
    raw: &[String],
) -> Result<BTreeMap<Role, String>, EndpointError> {
    let mut roles = BTreeMap::new();
    let pairs = pairs(&FOR, raw).map_err(|_| EndpointError::ForSyntax)?;
    for (role, name) in pairs {
        if !is_name(&name) {
            return Err(EndpointError::ForSyntax);
        }
        if !urls.contains_key(&name) {
            return Err(EndpointError::UnknownEndpoint {
                role,
                declared: names(urls),
            });
        }
        let pick = picks.get(&role).ok_or(EndpointError::NoModel(role))?;
        if pick.context_window.is_none() {
            return Err(EndpointError::NoWindow(role));
        }
        if roles.insert(role, name).is_some() {
            return Err(EndpointError::RoleTwice(role));
        }
    }
    Ok(roles)
}

/// The declared endpoints' names, for an error.
fn names<T>(declared: &BTreeMap<String, T>) -> String {
    if declared.is_empty() {
        return "none".to_owned();
    }
    declared.keys().cloned().collect::<Vec<_>>().join(", ")
}

fn is_name(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// An `http://` or `https://` URL with a host.
fn is_http_url(url: &str) -> bool {
    ["http://", "https://"]
        .iter()
        .filter_map(|scheme| url.strip_prefix(scheme))
        .any(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// A URL with user info (`user:key@host`), a query or a fragment, where a
/// key could be written and so pinned in `run.json`.
pub fn may_carry_a_key(url: &str) -> bool {
    let authority = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest.split('/').next().unwrap_or(rest));
    authority.contains('@') || url.contains('?') || url.contains('#')
}

fn is_env_name(env: &str) -> bool {
    env.chars().next().is_some_and(|c| !c.is_ascii_digit())
        && env.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(any(test, feature = "testing"))]
impl Endpoints {
    /// `roles` served by one endpoint, `name`, at `url`, with its key in
    /// `key_env`.
    pub fn one(name: &str, url: &str, key_env: &str, roles: &[Role]) -> Self {
        Self::several(&[(name, url, key_env, roles)])
    }

    /// Several endpoints, each `(name, url, key_env, roles)`.
    pub fn several(endpoints: &[(&str, &str, &str, &[Role])]) -> Self {
        let declared = endpoints
            .iter()
            .map(|(name, url, key_env, _)| {
                let endpoint = Endpoint {
                    url: (*url).into(),
                    key_env: (*key_env).into(),
                };
                ((*name).to_owned(), endpoint)
            })
            .collect();
        let by_role = endpoints
            .iter()
            .flat_map(|(name, _, _, roles)| roles.iter().map(|r| (*r, (*name).to_owned())))
            .collect();
        Endpoints::checked(declared, by_role).expect("endpoints serving roles are consistent")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each variable is named once, also when two endpoints share it.
    #[test]
    fn the_key_variables_are_named_once_each() {
        let endpoint = |key_env: &str| Endpoint {
            url: "https://api.example.com/v1".into(),
            key_env: key_env.into(),
        };
        let declared = BTreeMap::from([
            ("a".to_owned(), endpoint("SHARED_KEY")),
            ("b".to_owned(), endpoint("SHARED_KEY")),
            ("c".to_owned(), endpoint("OTHER_KEY")),
        ]);
        let by_role = BTreeMap::from([
            (Role::Reviewer, "a".to_owned()),
            (Role::Builder, "b".to_owned()),
            (Role::Replan, "c".to_owned()),
        ]);
        let endpoints = Endpoints::checked(declared, by_role).unwrap();
        assert_eq!(
            endpoints.key_envs().into_iter().collect::<Vec<_>>(),
            ["OTHER_KEY", "SHARED_KEY"]
        );
        assert!(Endpoints::default().key_envs().is_empty());
    }

    /// A named endpoint stays on the dial until its guard is dropped,
    /// also when what held the guard panicked.
    #[test]
    fn the_dial_names_an_endpoint_until_its_guard_is_dropped() {
        let dial = EndpointDial::new();
        let named = dial.name(Some("cloud".to_owned()));
        assert_eq!(dial.current().as_deref(), Some("cloud"));
        drop(named);
        assert_eq!(dial.current(), None);
        let held = dial.clone();
        let panicked = std::panic::catch_unwind(move || {
            let _named = held.name(Some("cloud".to_owned()));
            panic!("the session failed");
        });
        assert!(panicked.is_err());
        assert_eq!(dial.current(), None);
    }

    fn owned(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The reviewer and the final reviewer have a model and a window of
    /// their own; the split has a model without one.
    fn picks() -> BTreeMap<Role, RolePick> {
        let pick = |id: &str, context_window| RolePick {
            id: id.into(),
            context_window,
        };
        BTreeMap::from([
            (Role::Reviewer, pick("frontier", Some(200_000))),
            (Role::FinalReviewer, pick("frontier", Some(200_000))),
            (Role::Split, pick("other", None)),
        ])
    }

    fn parse(
        endpoints: &[&str],
        keys: &[&str],
        roles: &[&str],
    ) -> Result<Endpoints, EndpointError> {
        let (endpoints, keys, roles) = (owned(endpoints), owned(keys), owned(roles));
        EndpointFlags {
            endpoints: &endpoints,
            keys: &keys,
            roles: &roles,
        }
        .parse(&picks(), |env| env != "UNSET")
    }

    #[test]
    fn an_endpoint_serves_the_roles_given_to_it_with_the_variable_of_its_key() {
        let parsed = parse(
            &["cloud=https://api.example.com/v1"],
            &["cloud=CLOUD_KEY"],
            &["reviewer=cloud", "final-reviewer=cloud"],
        )
        .unwrap();
        let cloud = Endpoint {
            url: "https://api.example.com/v1".into(),
            key_env: "CLOUD_KEY".into(),
        };
        assert_eq!(parsed.for_role(Role::Reviewer), Some(("cloud", &cloud)));
        assert_eq!(
            parsed.for_role(Role::FinalReviewer),
            Some(("cloud", &cloud))
        );
        assert_eq!(parsed.for_role(Role::Builder), None);
    }

    #[test]
    fn no_flags_leave_every_role_on_the_run_s_engine() {
        let parsed = parse(&[], &[], &[]).unwrap();
        assert!(parsed.is_empty());
        assert_eq!(parsed, Endpoints::default());
    }

    #[test]
    fn run_json_names_the_key_s_variable_and_leaves_out_what_is_empty() {
        let one = Endpoints::one("c", "http://h/v1", "K", &[Role::Reviewer]);
        assert_eq!(
            serde_json::to_value(&one).unwrap(),
            serde_json::json!({
                "endpoints": {"c": {"url": "http://h/v1", "keyEnv": "K"}},
                "roleEndpoints": {"reviewer": "c"},
            })
        );
        assert_eq!(
            serde_json::to_value(Endpoints::default()).unwrap(),
            serde_json::json!({})
        );
    }

    /// A `run.json` edited to keep an endpoint no role names any more
    /// loads: the endpoint serves nothing.
    #[test]
    fn run_json_with_an_endpoint_no_role_names_loads() {
        let edited = serde_json::json!({"endpoints": {"c": {"url": "http://h/v1", "keyEnv": "K"}}});
        let loaded = serde_json::from_value::<Endpoints>(edited).unwrap();
        assert!(loaded.is_empty());
    }

    #[test]
    fn without_the_proxy_a_run_with_endpoints_is_refused() {
        let one = Endpoints::one("c", "http://h/v1", "K", &[Role::Reviewer]);
        assert!(one.proxy_refusal(true).is_some());
        assert_eq!(one.proxy_refusal(false), None);
        assert_eq!(Endpoints::default().proxy_refusal(true), None);
    }

    /// `--endpoint`, `--endpoint-key` and `--endpoint-for` pairs, and the
    /// error they give.
    type Case = (
        &'static [&'static str],
        &'static [&'static str],
        &'static [&'static str],
        &'static str,
    );

    const WRONG: [Case; 26] = [
        (&["cloud"], &[], &[], "--endpoint expects NAME=URL"),
        (
            &["c=http://h/v1"],
            &["sk-1"],
            &[],
            "--endpoint-key expects NAME=ENV, where NAME is an --endpoint's",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["=c"],
            "--endpoint-for expects ROLE=NAME, where NAME is an --endpoint's and ROLE one of: bootstrap, builder, reviewer, split, replan, final-reviewer",
        ),
        (
            &["c d=http://h/v1"],
            &[],
            &[],
            "--endpoint expects NAME=URL, where a name is letters, digits, - and _",
        ),
        (
            &["c=h/v1"],
            &[],
            &[],
            "--endpoint c: the URL is not http:// or https:// with a host",
        ),
        (
            &["c=https://"],
            &[],
            &[],
            "--endpoint c: the URL is not http:// or https:// with a host",
        ),
        (
            &["c=http:///v1"],
            &[],
            &[],
            "--endpoint c: the URL is not http:// or https:// with a host",
        ),
        (
            &["c=https://user:sk-1@h/v1"],
            &[],
            &[],
            "--endpoint c: a URL with a user, a query or a fragment may carry a key; give the key with --endpoint-key",
        ),
        (
            &["c=https://h/v1?api-key=sk-1"],
            &[],
            &[],
            "--endpoint c: a URL with a user, a query or a fragment may carry a key; give the key with --endpoint-key",
        ),
        (
            &["c=https://h/v1#sk-1"],
            &[],
            &[],
            "--endpoint c: a URL with a user, a query or a fragment may carry a key; give the key with --endpoint-key",
        ),
        (
            &["c=http://h/v1", "c=http://i/v1"],
            &[],
            &[],
            "--endpoint c is given twice",
        ),
        (
            &[],
            &["d=K"],
            &[],
            "--endpoint-key names no --endpoint; the endpoints are: none",
        ),
        (
            &["c=http://h/v1"],
            &["d=K"],
            &[],
            "--endpoint-key names no --endpoint; the endpoints are: c",
        ),
        (
            &["c=http://h/v1"],
            &["c d=K"],
            &[],
            "--endpoint-key expects NAME=ENV, where NAME is an --endpoint's",
        ),
        (
            &["c=http://h/v1"],
            &["c=K", "c=L"],
            &[],
            "--endpoint-key c is given twice",
        ),
        (
            &["c=http://h/v1"],
            &["c=sk-1"],
            &[],
            "--endpoint-key c: not an environment variable name; give the name of the variable that holds the key, not the key",
        ),
        (
            &["c=http://h/v1"],
            &["c=UNSET"],
            &[],
            "--endpoint-key c: no variable of that name holds a key; give the name of the variable that holds the key, not the key",
        ),
        (
            &["c=h/v1?key=sk-1"],
            &[],
            &[],
            "--endpoint c: a URL with a user, a query or a fragment may carry a key; give the key with --endpoint-key",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["builder=d"],
            "--endpoint-for builder names no --endpoint; the endpoints are: c",
        ),
        (
            &["c=http://h/v1"],
            &[],
            &["reviewer=c"],
            "--endpoint c needs an --endpoint-key c=ENV",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &[],
            "--endpoint c serves no role; give it one with --endpoint-for ROLE=c",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["critic=c"],
            "--endpoint-for expects ROLE=NAME, where NAME is an --endpoint's and ROLE one of: bootstrap, builder, reviewer, split, replan, final-reviewer",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["reviewer=d"],
            "--endpoint-for reviewer names no --endpoint; the endpoints are: c",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["builder=c"],
            "--endpoint-for builder needs a --model-for builder",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["split=c"],
            "--endpoint-for split needs a --context-window-for split",
        ),
        (
            &["c=http://h/v1"],
            &["c=K"],
            &["reviewer=c", "reviewer=c"],
            "--endpoint-for reviewer is given twice",
        ),
    ];

    /// A malformed endpoint flag may hold a URL with a key in its path:
    /// the error repeats none of it.
    #[test]
    fn a_malformed_endpoint_flag_is_not_repeated() {
        let declared: &[&str] = &["c=https://h/v1"];
        let key: &[&str] = &["c=PATH"];
        let cases: [(&[&str], &[&str], &[&str]); 10] = [
            (&["https://h/v1/sk-SECRET"], &[], &[]),
            (&["https://h/SECRET=x"], &[], &[]),
            (&["c SECRET=https://h/v1"], &[], &[]),
            (declared, &["https://h/sk-SECRET"], &[]),
            (declared, &["https://h/SECRET=x"], &[]),
            (declared, key, &["https://h/sk-SECRET"]),
            (declared, key, &["https://h/SECRET=c"]),
            (declared, key, &["reviewer=https://h/sk-SECRET"]),
            (declared, &["sk-SECRET=PATH"], &[]),
            (declared, key, &["reviewer=sk-SECRET"]),
        ];
        for (endpoints, keys, roles) in cases {
            let error = parse(endpoints, keys, roles).unwrap_err().to_string();
            assert!(
                !error.contains("SECRET"),
                "{endpoints:?} {keys:?} {roles:?}: {error}"
            );
        }
    }

    #[test]
    fn wrong_flags_are_refused_with_what_is_wrong() {
        let wrong: Vec<String> = WRONG
            .iter()
            .filter_map(|(endpoints, keys, roles, expected)| {
                let got = parse(endpoints, keys, roles)
                    .map_or_else(|e| e.to_string(), |p| format!("{p:?}"));
                (got != *expected).then(|| format!("{endpoints:?} {keys:?} {roles:?}: {got}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
