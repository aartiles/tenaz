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
    let config = inputs.config;
    // Roles on one kind share its harness, unless one counts its tokens
    // and another does not.
    let mut by_kind: BTreeMap<(HarnessKind, bool), Arc<dyn Harness>> = BTreeMap::new();
    let mut roles = BTreeMap::new();
    for role in Role::ALL {
        let Some(kind) = config.own_harness(role) else {
            continue;
        };
        let pinned = &config.role_harnesses[&role];
        let harness = match by_kind.entry((kind, pinned.metered)) {
            Entry::Occupied(built) => built.get().clone(),
            Entry::Vacant(slot) => slot.insert(role_harness(inputs, pinned)?).clone(),
        };
        roles.insert(role, harness);
    }
    if roles.is_empty() {
        return Ok(run);
    }
    Ok(Arc::new(RoutedHarness::new(run, roles)))
}

/// The harness `pinned` names, built with the run's inputs. Only an ACP
/// agent can be unmetered: Pi and the fake have no figure of their own.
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
    let config = ModelConfig {
        harness: pinned.kind,
        harness_version: pinned.version.clone(),
        ..inputs.config.clone()
    };
    let options = HarnessOptions {
        bin: inputs
            .options
            .role_bins
            .get(&pinned.kind)
            .map_or_else(|| PathBuf::from(pinned.kind.as_str()), Clone::clone),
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
