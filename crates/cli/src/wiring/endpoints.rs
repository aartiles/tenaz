//! The dials the orchestrator sets for each session and the engine proxy
//! reads, and the proxy's routes to the run's other endpoints (ADR 0049).

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context as _, bail};
use tenaz_adapters::endpoint_check::{Access, HttpEndpointCheck};
use tenaz_core::child_env::{KeptOut, keep_out};
use tenaz_core::effort::EffortDial;
use tenaz_core::endpoints::{EndpointDial, Endpoints};
use tenaz_core::ports::EndpointCheck;
use tenaz_proxy::{Route, Routes};

/// The dials the orchestrator sets for each session and the engine proxy
/// reads: its effort (ADR 0042), and, through the proxy's routes to the
/// run's other endpoints, its endpoint (ADR 0049). None without a proxy.
/// With them, the check that asks each endpoint for its models.
#[derive(Default)]
pub(super) struct Dials {
    pub(super) effort: Option<EffortDial>,
    pub(super) routes: Option<Routes>,
    pub(super) check: Option<Arc<dyn EndpointCheck>>,
}

impl Dials {
    /// The dials of a run with the engine proxy (`proxy`) and other
    /// `endpoints`, each key read from its variable by `key`. Each key is
    /// read once, here: a missing one stops the run before anything
    /// starts. Only the proxy can send a role's requests to its endpoint,
    /// so a run without it cannot have one.
    pub(super) fn for_run(
        proxy: bool,
        endpoints: &Endpoints,
        key: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Self> {
        if let Some(refusal) = endpoints.proxy_refusal(!proxy) {
            bail!(refusal);
        }
        if !proxy {
            return Ok(Self::default());
        }
        let (routes, check) = reached(endpoints, key)?.unzip();
        Ok(Self {
            effort: Some(EffortDial::new()),
            routes,
            check: check.map(|c| Arc::new(c) as Arc<dyn EndpointCheck>),
        })
    }

    /// The dial the orchestrator names each session's endpoint on: the
    /// one the proxy's routes are picked by.
    pub(super) fn endpoint(&self) -> Option<EndpointDial> {
        self.routes.as_ref().map(Routes::dial)
    }
}

/// Keeps the variables that hold the `endpoints`' keys out of every
/// process started until the guard is dropped (ADR 0049). The proxy reads
/// the keys from Tenaz's own environment; a run holds the guard from the
/// moment it reads `run.json`.
pub(crate) fn keep_keys_out(endpoints: &Endpoints) -> KeptOut {
    keep_out(endpoints.key_envs())
}

/// The key in the environment variable `env`: `None` when it is not set,
/// is empty or is not UTF-8. `init` and `run` both read keys with it, so
/// `init` pins no run that `run` would refuse.
pub(crate) fn endpoint_key(env: &str) -> Option<String> {
    std::env::var(env).ok().filter(|k| !k.is_empty())
}

/// The proxy's routes to the run's other endpoints, and the check that
/// asks each for its models, each with its key read from its variable by
/// `key` (`endpoint_key`); `None` for a run without them. A variable with
/// no key is an error that names it, never its value.
fn reached(
    endpoints: &Endpoints,
    key: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<Option<(Routes, HttpEndpointCheck)>> {
    if endpoints.is_empty() {
        return Ok(None);
    }
    let mut by_name = BTreeMap::new();
    let mut check = HttpEndpointCheck::new();
    for (name, endpoint) in endpoints.declared() {
        let value = key(&endpoint.key_env).with_context(|| {
            format!(
                "endpoint {name} has no key: export {} before tenaz run (ADR 0049)",
                endpoint.key_env
            )
        })?;
        // The check asks the URL the route judged, never the raw one.
        let route = Route::new(name, &endpoint.url, &value)?;
        check = check.with(
            name,
            Access {
                url: route.base(),
                key: &value,
                in_clear: route.sends_key_in_clear(),
            },
        );
        by_name.insert(name.clone(), route);
    }
    Ok(Some((Routes::new(by_name), check)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tenaz_core::effort::{EffortDial, SessionEffort};
    use tenaz_core::endpoints::Endpoints;
    use tenaz_core::lease::Gate;
    use tenaz_core::ledger::HarnessKind;
    use tenaz_core::role::Role;

    use super::{Dials, keep_keys_out, reached};

    fn cloud() -> Endpoints {
        Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "CLOUD_KEY",
            &[Role::Reviewer],
        )
    }

    /// The proxy is given the dials the orchestrator sets: the effort it
    /// reads for each request, and the routes to the run's endpoints,
    /// picked by the dial the orchestrator names each session's on.
    #[test]
    fn the_proxy_is_given_the_run_s_dials() {
        let dials = Dials::for_run(true, &cloud(), |_| Some("sk-test".to_owned())).unwrap();
        let mut proxy = tenaz_proxy::Proxy::new(
            "http://127.0.0.1:1",
            tenaz_adapters::http::client(),
            Gate::new(),
            Arc::new(|_| {}),
        );
        let ledger = crate::testing::ledger_for(HarnessKind::Fx);
        super::super::set_up_for_run(&mut proxy, &ledger, &dials);
        let high = SessionEffort::for_session(Some("high"), false);
        dials.effort.as_ref().unwrap().set(high.clone());
        let read = proxy.effort.as_ref().and_then(EffortDial::current);
        assert_eq!(read, high);
        assert!(dials.check.is_some());
        let named = dials.endpoint().unwrap();
        let given = proxy.endpoints.as_ref().map(tenaz_proxy::Routes::dial);
        named.set(Some("cloud".to_owned()));
        assert_eq!(
            given.and_then(|dial| dial.current()),
            Some("cloud".to_owned())
        );
    }

    /// While the run holds the guard, no process it starts inherits its
    /// keys' variables; once it is dropped, the variables are no longer
    /// left out.
    #[test]
    fn an_endpoint_s_key_variable_is_kept_out_while_the_guard_lives() {
        const KEY: &str = "TENAZ_TEST_DIALS_KEY";
        let endpoints = Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            KEY,
            &[Role::Reviewer],
        );
        let left_out = || {
            tenaz_core::child_env::command("true")
                .get_envs()
                .any(|(name, value)| name == KEY && value.is_none())
        };
        let guard = keep_keys_out(&endpoints);
        assert!(left_out());
        drop(guard);
        assert!(!left_out());
    }

    /// A run with another endpoint reads its key from the variable
    /// `run.json` names; one with no key stops the run with an error that
    /// names the variable, never a value.
    #[test]
    fn an_endpoint_s_key_is_read_from_its_variable() {
        let endpoints = cloud();
        let read = |value: Option<&str>| {
            reached(&endpoints, |env| {
                assert_eq!(env, "CLOUD_KEY");
                value.map(str::to_owned)
            })
        };
        let (_, check) = read(Some("sk-test")).unwrap().unwrap();
        let check = format!("{check:?}");
        assert!(check.contains(r#"endpoints: ["cloud"]"#), "{check}");
        let error = read(None).unwrap_err().to_string();
        assert!(
            error.contains("cloud") && error.contains("export CLOUD_KEY"),
            "{error}"
        );
        let none = reached(&Endpoints::default(), |_| unreachable!());
        assert!(none.unwrap().is_none());
    }

    /// A key a header cannot carry stops the run without being repeated.
    #[test]
    fn a_key_a_header_cannot_carry_is_refused_unrepeated() {
        let error = reached(&cloud(), |_| Some("sk-a\nb".to_owned()))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("cloud") && !error.contains("sk-a"),
            "{error}"
        );
    }

    /// Without the proxy nothing can send a role's requests to its
    /// endpoint: a run that gives one a role is refused, and one that
    /// gives none gets no dials.
    #[test]
    fn a_run_without_the_proxy_cannot_give_a_role_an_endpoint() {
        let key = |_: &str| Some("sk-test".to_owned());
        let error = Dials::for_run(false, &cloud(), key)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("proxy"), "{error}");
        let none = Dials::for_run(false, &Endpoints::default(), key).unwrap();
        assert!(none.effort.is_none() && none.routes.is_none() && none.check.is_none());
    }
}
