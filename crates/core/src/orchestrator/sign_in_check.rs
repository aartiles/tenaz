//! Each subscription agent of the run signed in to the user's
//! subscription before its first session (ADR 0054), as the agent's own
//! CLI says.

use std::collections::BTreeMap;

use super::{RunError, Runner};
use crate::ledger::{HarnessKind, ModelConfig, ServedBy};
use crate::role::Role;

impl Runner {
    /// Before the first session: the CLI of each subscription agent a role
    /// runs in says the user is signed in to their subscription, or the run
    /// stops, naming the agent and its roles. Each agent is asked once.
    pub(super) async fn agents_signed_in(&self) -> Result<(), RunError> {
        let Some(check) = &self.deps.sign_in else {
            return Ok(());
        };
        for (kind, roles) in subscribed(&self.ledger.config) {
            let found = check.sign_in(kind).await;
            if let Some(why) = crate::sign_in::refusal(kind, &roles, found) {
                return Err(RunError::Precondition(why));
            }
        }
        Ok(())
    }
}

/// The roles of the run `config` on each subscription agent, as
/// `served_by` names them.
fn subscribed(config: &ModelConfig) -> BTreeMap<HarnessKind, Vec<Role>> {
    let mut roles: BTreeMap<HarnessKind, Vec<Role>> = BTreeMap::new();
    for role in Role::ALL {
        if let ServedBy::Agent(kind) = config.served_by(role) {
            roles.entry(kind).or_default().push(role);
        }
    }
    roles
}
