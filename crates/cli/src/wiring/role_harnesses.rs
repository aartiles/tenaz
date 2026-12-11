//! The harness each role runs in when `run.json` gives it another than
//! the run's (ADR 0054), built beside the run's and routed by role.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::PathBuf;
use std::sync::Arc;

use tenaz_adapters::routed::RoutedHarness;
use tenaz_core::ledger::{HarnessKind, ModelConfig};
use tenaz_core::ports::Harness;
use tenaz_core::role::Role;
use tenaz_core::role_harnesses::RoleHarness;

use super::HarnessOptions;
use super::harness::{HarnessInputs, build_harness};

/// The run's harness, and the one each role runs in when `run.json` gives
/// it another (ADR 0054): each built as [`build_harness`] builds the
/// run's, with its kind, version and executable. A run with no role on
/// another harness gets its own harness alone.
pub(super) fn build_harnesses(inputs: &HarnessInputs<'_>) -> anyhow::Result<Arc<dyn Harness>> {
    let run = build_harness(inputs)?;
    let mut roles = BTreeMap::new();
    for (pinned, sharing) in shared(inputs.config) {
        let harness = role_harness(inputs, pinned)?;
        for role in sharing {
            roles.insert(role, harness.clone());
        }
    }
    if roles.is_empty() {
        return Ok(run);
    }
    Ok(Arc::new(RoutedHarness::new(run, roles)))
}

/// Each harness the roles of `config` run in instead of the run's, as the
/// first role on it pins it, with the roles on its kind, which share it.
fn shared(config: &ModelConfig) -> Vec<(&RoleHarness, Vec<Role>)> {
    let mut by_kind: BTreeMap<HarnessKind, (&RoleHarness, Vec<Role>)> = BTreeMap::new();
    for role in Role::ALL {
        if config.own_harness(role).is_none() {
            continue;
        }
        let pinned = &config.role_harnesses[&role];
        match by_kind.entry(pinned.kind) {
            Entry::Occupied(mut group) => group.get_mut().1.push(role),
            Entry::Vacant(slot) => {
                slot.insert((pinned, vec![role]));
            }
        }
    }
    by_kind.into_values().collect()
}

/// The harness `pinned` names, built with the run's inputs. A
/// subscription agent's runs unmetered, as its kind says (ADR 0054).
fn role_harness(
    inputs: &HarnessInputs<'_>,
    pinned: &RoleHarness,
) -> anyhow::Result<Arc<dyn Harness>> {
    let config = ModelConfig {
        harness: pinned.kind,
        harness_version: pinned.version.clone(),
        ..inputs.config.clone()
    };
    let options = HarnessOptions {
        bin: inputs.options.role_bins.get(&pinned.kind).map_or_else(
            || PathBuf::from(crate::commands::harness_bins::default_program(pinned.kind)),
            Clone::clone,
        ),
        fx_args: inputs.options.fx_args.clone(),
        acp_args: inputs.options.acp_args.clone(),
        role_bins: BTreeMap::new(),
    };
    build_harness(&HarnessInputs {
        config: &config,
        options: &options,
        base_url: inputs.base_url.clone(),
        ..*inputs
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned(kind: HarnessKind) -> RoleHarness {
        RoleHarness {
            kind,
            version: "1".into(),
        }
    }

    /// Roles on one kind share a harness; a role on the run's own kind
    /// runs in the run's harness.
    #[test]
    fn roles_on_one_kind_share_a_harness() {
        let config = ModelConfig {
            harness: HarnessKind::Fx,
            harness_version: "1".into(),
            model: "engine/m".into(),
            provider: Some("engine".into()),
            id: "m".into(),
            base_url: None,
            context_window: 65_536,
            input: vec!["text".into()],
            thinking: None,
            role_models: BTreeMap::new(),
            role_thinking: BTreeMap::new(),
            endpoints: tenaz_core::endpoints::Endpoints::default(),
            role_harnesses: BTreeMap::from([
                (Role::Reviewer, pinned(HarnessKind::Codex)),
                (Role::Split, pinned(HarnessKind::OpenCode)),
                (Role::Replan, pinned(HarnessKind::OpenCode)),
                (Role::FinalReviewer, pinned(HarnessKind::Codex)),
                (Role::Bootstrap, pinned(HarnessKind::Qwen)),
                // Only a hand-edited run.json pins a role to the run's kind.
                (Role::Builder, pinned(HarnessKind::Fx)),
            ]),
        };
        let groups: Vec<(HarnessKind, Vec<Role>)> = shared(&config)
            .into_iter()
            .map(|(pinned, roles)| (pinned.kind, roles))
            .collect();
        assert_eq!(
            groups,
            [
                (HarnessKind::OpenCode, vec![Role::Split, Role::Replan]),
                (HarnessKind::Qwen, vec![Role::Bootstrap]),
                (
                    HarnessKind::Codex,
                    vec![Role::Reviewer, Role::FinalReviewer]
                ),
            ]
        );
    }
}
