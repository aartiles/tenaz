//! `init --harness-for`: which harness runs each role besides the run's,
//! checked against the other flags and pinned with its version
//! (ADR 0054).

use std::collections::{BTreeMap, BTreeSet};

use tenaz_core::endpoints::Endpoints;
use tenaz_core::ledger::HarnessKind;
use tenaz_core::role::Role;
use tenaz_core::role_harnesses::{self as core, RoleHarness};
use tenaz_core::role_models::RolePick;

use super::{InitArgs, InitPlan, Listed, needs_acp_bin, pin_harness};

/// The `--harness-for` picks for a run in `harness`, refused as
/// [`core::picks`] refuses them, or when a role on the generic
/// agent has no `--acp-bin`.
pub(super) fn picks(
    args: &InitArgs,
    harness: HarnessKind,
) -> anyhow::Result<BTreeMap<Role, HarnessKind>> {
    let picks = core::picks(&args.harnesses_for, harness)?;
    for (role, kind) in &picks {
        needs_acp_bin(
            *kind,
            args.bins.get(*kind),
            &format!("--harness-for {role}={kind}"),
        )?;
    }
    Ok(picks)
}

/// Refuses a role on a subscription agent without its model and window
/// or with an endpoint, or every role on one, and warns for the builder
/// on one (ADR 0054).
pub(super) fn check_subscriptions(
    picks: &BTreeMap<Role, HarnessKind>,
    models: &BTreeMap<Role, RolePick>,
    endpoints: &Endpoints,
) -> anyhow::Result<()> {
    let warning =
        core::check_subscriptions(picks, models, |role| endpoints.for_role(role).is_some())?;
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

/// Each role's harness with its version, each kind asked once. When a
/// role runs in Pi, also what Pi's models.json lists: it says what Pi
/// knows of the role models, while the run's own model keeps what the
/// run's harness says.
pub(super) fn pin(
    plan: &InitPlan,
) -> anyhow::Result<(BTreeMap<Role, RoleHarness>, Option<Listed>)> {
    let mut pi_listed = None;
    let mut versions = BTreeMap::new();
    let kinds: BTreeSet<HarnessKind> = plan.role_harnesses.values().copied().collect();
    for kind in kinds {
        let (version, listed) = pin_harness(kind, plan.args.bins.get(kind), &plan.provider)?;
        if kind == HarnessKind::Pi {
            pi_listed = Some(listed);
        }
        versions.insert(kind, version);
    }
    let pinned = plan
        .role_harnesses
        .iter()
        .map(|(role, kind)| {
            let version = versions[kind].clone();
            (
                *role,
                RoleHarness {
                    kind: *kind,
                    version,
                },
            )
        })
        .collect();
    Ok((pinned, pi_listed))
}
