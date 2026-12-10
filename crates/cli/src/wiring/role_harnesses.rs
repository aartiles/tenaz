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
/// first role on it pins it, with the roles that share it: the roles on
/// one kind, unless one counts its tokens and another does not.
fn shared(config: &ModelConfig) -> Vec<(&RoleHarness, Vec<Role>)> {
    let mut by_kind: BTreeMap<(HarnessKind, bool), (&RoleHarness, Vec<Role>)> = BTreeMap::new();
    for role in Role::ALL {
        if config.own_harness(role).is_none() {
            continue;
        }
        let pinned = &config.role_harnesses[&role];
        match by_kind.entry((pinned.kind, pinned.metered)) {
            Entry::Occupied(mut group) => group.get_mut().1.push(role),
            Entry::Vacant(slot) => {
                slot.insert((pinned, vec![role]));
            }
        }
    }
    by_kind.into_values().collect()
}

/// The harness `pinned` names, built with the run's inputs. Only an ACP
/// agent can be unmetered: Pi and the fake have no figure of their own.
/// A subscription agent is always unmetered: the proxy sees none of its
/// requests.
fn role_harness(
    inputs: &HarnessInputs<'_>,
    pinned: &RoleHarness,
) -> anyhow::Result<Arc<dyn Harness>> {
    if !pinned.metered && matches!(pinned.kind, HarnessKind::Pi | HarnessKind::Fake) {
        anyhow::bail!(
            "run.json: {} cannot run unmetered; only an ACP agent can",
            pinned.kind
        );
    }
    if pinned.metered && pinned.kind.is_subscription() {
        anyhow::bail!(
            "run.json: {} is always unmetered; it talks to its vendor, not the proxy",
            pinned.kind
        );
    }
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
        unmetered: !pinned.metered,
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

    fn pinned(kind: HarnessKind, metered: bool) -> RoleHarness {
        RoleHarness {
            kind,
            version: "1".into(),
            metered,
        }
    }

    /// Roles on one kind share a harness when they count their tokens
    /// alike, and get one each otherwise: an unmetered agent takes no
    /// proxy feed (ADR 0054). A role on the run's own kind runs in the
    /// run's harness.
    #[test]
    fn roles_share_a_harness_only_when_metered_alike() {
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
                (Role::Reviewer, pinned(HarnessKind::OpenCode, false)),
                (Role::Split, pinned(HarnessKind::OpenCode, true)),
                (Role::Replan, pinned(HarnessKind::OpenCode, true)),
                (Role::Bootstrap, pinned(HarnessKind::Qwen, true)),
                // Only a hand-edited run.json pins a role to the run's kind.
                (Role::FinalReviewer, pinned(HarnessKind::Fx, true)),
            ]),
        };
        let groups: Vec<(HarnessKind, bool, Vec<Role>)> = shared(&config)
            .into_iter()
            .map(|(pinned, roles)| (pinned.kind, pinned.metered, roles))
            .collect();
        assert_eq!(
            groups,
            [
                (HarnessKind::OpenCode, false, vec![Role::Reviewer]),
                (HarnessKind::OpenCode, true, vec![Role::Split, Role::Replan]),
                (HarnessKind::Qwen, true, vec![Role::Bootstrap]),
            ]
        );
    }
}
