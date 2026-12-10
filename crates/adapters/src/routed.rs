//! A harness per role (ADR 0054): each session opens in the harness of
//! the role it plays, and a role without one, or the preflight, in the
//! run's.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use tenaz_core::ports::{Harness, HarnessError, HarnessInfo, Session, SessionSpec};
use tenaz_core::role::Role;

/// The run's harness, and the harnesses some roles run in instead.
pub struct RoutedHarness {
    run: Arc<dyn Harness>,
    roles: BTreeMap<Role, Arc<dyn Harness>>,
}

impl RoutedHarness {
    pub fn new(run: Arc<dyn Harness>, roles: BTreeMap<Role, Arc<dyn Harness>>) -> Self {
        Self { run, roles }
    }

    fn for_spec(&self, spec: &SessionSpec) -> &Arc<dyn Harness> {
        spec.role
            .and_then(|role| self.roles.get(&role))
            .unwrap_or(&self.run)
    }
}

impl std::fmt::Debug for RoutedHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let roles: BTreeMap<Role, String> = self
            .roles
            .iter()
            .map(|(role, harness)| (*role, harness.info().name))
            .collect();
        f.debug_struct("RoutedHarness")
            .field("run", &self.run.info())
            .field("roles", &roles)
            .finish()
    }
}

#[async_trait]
impl Harness for RoutedHarness {
    /// The run's harness: the one `run.json` pins as `harness`.
    fn info(&self) -> HarnessInfo {
        self.run.info()
    }

    async fn open(&self, spec: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
        self.for_spec(&spec).open(spec).await
    }
}

#[cfg(test)]
mod tests {
    use tenaz_core::ports::SessionModel;

    use super::*;

    /// A harness that opens no session and says its name in the error.
    struct Named(&'static str);

    #[async_trait]
    impl Harness for Named {
        fn info(&self) -> HarnessInfo {
            HarnessInfo {
                name: self.0.to_owned(),
                version: "1".to_owned(),
            }
        }

        async fn open(&self, _: SessionSpec) -> Result<Box<dyn Session>, HarnessError> {
            Err(HarnessError::Spawn(self.0.to_owned()))
        }
    }

    fn spec(role: Option<Role>) -> SessionSpec {
        SessionSpec {
            label: "001".into(),
            role,
            cwd: "/work".into(),
            persist_dir: None,
            raw_log: None,
            thinking_log: None,
            stderr_log: None,
            model: SessionModel {
                name: "p/m".into(),
                id: "m".into(),
                context_window: 65536,
                supports_images: false,
                thinking: None,
            },
        }
    }

    async fn opened_by(harness: &RoutedHarness, role: Option<Role>) -> String {
        match harness.open(spec(role)).await {
            Err(HarnessError::Spawn(name)) => name,
            _ => panic!("expected the named harness's error"),
        }
    }

    #[tokio::test]
    async fn a_session_opens_in_its_role_s_harness_and_the_others_in_the_run_s() {
        let harness = RoutedHarness::new(
            Arc::new(Named("pi")),
            BTreeMap::from([(
                Role::Reviewer,
                Arc::new(Named("opencode")) as Arc<dyn Harness>,
            )]),
        );
        assert_eq!(opened_by(&harness, Some(Role::Reviewer)).await, "opencode");
        assert_eq!(opened_by(&harness, Some(Role::Builder)).await, "pi");
        assert_eq!(opened_by(&harness, None).await, "pi");
        assert_eq!(harness.info().name, "pi");
    }
}
