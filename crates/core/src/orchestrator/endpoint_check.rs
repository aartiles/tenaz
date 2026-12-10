//! The run's other endpoints (ADR 0049) checked before its first
//! session, and again when a session's harness keeps ending before it
//! reaches its endpoint: each answers with its key and lists the model of
//! every role it serves.

use super::{RunError, Runner};
use crate::endpoints::Endpoint;
use crate::ledger::{ModelConfig, ServedBy};
use crate::ports::EndpointCheckError;

impl Runner {
    /// Before the first session: every other endpoint of the run serves,
    /// or the run stops, naming the endpoint, never its key.
    pub(super) async fn endpoints_ready(&self) -> Result<(), RunError> {
        for (name, endpoint) in self.ledger.config.endpoints.declared() {
            self.endpoint_serving(name, endpoint).await?;
        }
        Ok(())
    }

    /// Whether the endpoint `name` answers with its key and lists the
    /// model of every role it serves; it is taken to serve when the run
    /// has no check.
    pub(super) async fn endpoint_serving(
        &self,
        name: &str,
        endpoint: &Endpoint,
    ) -> Result<(), RunError> {
        let Some(check) = &self.deps.endpoint_check else {
            return Ok(());
        };
        let answered = check.models(name).await;
        match refusal(&self.ledger.config, name, &endpoint.key_env, answered) {
            Some(why) => Err(RunError::Precondition(why)),
            None => Ok(()),
        }
    }
}

/// Why the endpoint `name` of a run with `config`, its key in `key_env`,
/// cannot serve, from what it `answered`; `None` when it lists the model of
/// each role it serves. It names the variable, never the key.
fn refusal(
    config: &ModelConfig,
    name: &str,
    key_env: &str,
    answered: Result<Vec<String>, EndpointCheckError>,
) -> Option<String> {
    let listed = match answered {
        Ok(listed) => listed,
        Err(error) => {
            return Some(format!(
                "the endpoint {name} {error}. Check its URL and the key in {key_env}, then run again"
            ));
        }
    };
    let missing: Vec<String> = config
        .endpoints
        .by_role()
        .iter()
        // A role an unmetered agent serves asks nothing of the endpoint.
        .filter(|(role, _)| config.served_by(**role) == ServedBy::Endpoint(name))
        .map(|(role, _)| (role, config.model_for(*role).id))
        .filter(|(_, id)| !listed.contains(id))
        .map(|(role, id)| format!("{id}, the {role}'s model"))
        .collect();
    (!missing.is_empty()).then(|| {
        format!(
            "the endpoint {name} does not list {}. Check the model given to --model-for at tenaz init",
            missing.join("; ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoints::Endpoints;
    use crate::ledger::HarnessKind;
    use crate::role::Role;
    use crate::role_models::RoleModel;

    /// The reviewer plays `frontier` on `cloud`, its key in `CLOUD_KEY`.
    fn cloud_reviewer() -> ModelConfig {
        let mut config = ModelConfig {
            harness: HarnessKind::Fx,
            harness_version: "0.0.18".into(),
            model: "sushi/m".into(),
            provider: Some("sushi".into()),
            id: "m".into(),
            base_url: Some("http://127.0.0.1:12345/v1".into()),
            context_window: 131_072,
            input: vec!["text".into()],
            thinking: None,
            role_models: std::collections::BTreeMap::new(),
            role_thinking: std::collections::BTreeMap::new(),
            endpoints: Endpoints::default(),
            role_harnesses: std::collections::BTreeMap::new(),
        };
        let frontier = RoleModel {
            model: "cloud/frontier".into(),
            id: "frontier".into(),
            context_window: 200_000,
            input: vec!["text".into()],
        };
        config.role_models.insert(Role::Reviewer, frontier);
        config.endpoints = Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "CLOUD_KEY",
            &[Role::Reviewer],
        );
        config
    }

    #[test]
    fn an_endpoint_that_lists_its_roles_models_serves() {
        let listed = Ok(vec!["other".to_owned(), "frontier".to_owned()]);
        assert_eq!(
            refusal(&cloud_reviewer(), "cloud", "CLOUD_KEY", listed),
            None
        );
    }

    /// A role an unmetered agent serves is not the endpoint's, whatever
    /// the endpoints say: `cloud` need not list its model (ADR 0054).
    #[test]
    fn an_endpoint_need_not_list_an_unmetered_agent_s_model() {
        let mut config = cloud_reviewer();
        let agent = crate::role_harnesses::RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1.2.0".into(),
            metered: false,
        };
        config.role_harnesses.insert(Role::Reviewer, agent);
        let listed = Ok(vec!["other".to_owned()]);
        assert_eq!(refusal(&config, "cloud", "CLOUD_KEY", listed), None);
    }

    /// An endpoint is asked only for the models of the roles it serves:
    /// `cloud` need not list the builder's, which `other` serves.
    #[test]
    fn an_endpoint_need_not_list_another_endpoint_s_models() {
        let mut config = cloud_reviewer();
        let builder = RoleModel {
            model: "other/b".into(),
            id: "b".into(),
            context_window: 65_536,
            input: vec!["text".into()],
        };
        config.role_models.insert(Role::Builder, builder);
        config.endpoints = Endpoints::several(&[
            (
                "cloud",
                "https://api.example.com/v1",
                "CLOUD_KEY",
                &[Role::Reviewer],
            ),
            (
                "other",
                "https://other.example.com/v1",
                "OTHER_KEY",
                &[Role::Builder],
            ),
        ]);
        let listed = Ok(vec!["frontier".to_owned()]);
        assert_eq!(refusal(&config, "cloud", "CLOUD_KEY", listed), None);
        let listed = Ok(vec!["b".to_owned()]);
        assert_eq!(refusal(&config, "other", "OTHER_KEY", listed), None);
    }

    #[test]
    fn an_endpoint_that_does_not_list_a_role_s_model_names_it() {
        let listed = Ok(vec!["other".to_owned()]);
        assert_eq!(
            refusal(&cloud_reviewer(), "cloud", "CLOUD_KEY", listed).as_deref(),
            Some(
                "the endpoint cloud does not list frontier, the reviewer's model. Check the model given to --model-for at tenaz init"
            )
        );
    }

    /// The refusal names the endpoint and the key's variable, which is all
    /// the error has: the adapter keeps the key and the URL out of it.
    #[test]
    fn an_endpoint_that_fails_names_itself_and_the_key_s_variable() {
        for (error, said) in [
            (EndpointCheckError::KeyRefused(401), "refused its key (401)"),
            (
                EndpointCheckError::Unreachable("connection refused".into()),
                "was not reached (connection refused)",
            ),
            (EndpointCheckError::Status(503), "answered 503"),
        ] {
            assert_eq!(
                refusal(&cloud_reviewer(), "cloud", "CLOUD_KEY", Err(error)),
                Some(format!(
                    "the endpoint cloud {said}. Check its URL and the key in CLOUD_KEY, then run again"
                ))
            );
        }
    }
}
