//! Which harness runs each role: the `--harness-for ROLE=KIND` pairs
//! `init` checks and pins in `run.json` (ADR 0054). A role without an
//! entry runs in the run's harness.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ledger::HarnessKind;
use crate::role::Role;
use crate::role_models::{Flag, RoleModelError, pairs};

/// A harness that runs one role instead of the run's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleHarness {
    pub kind: HarnessKind,
    /// What `<bin> --version` said at `init`.
    pub version: String,
    /// Whether the run counts its sessions' tokens: `false` for an agent
    /// that talks to its vendor's own backend, past the proxy (ADR 0054).
    /// Written only when `false`.
    #[serde(default = "metered", skip_serializing_if = "is_metered")]
    pub metered: bool,
}

/// What a `run.json` without `metered` means: the session is metered.
pub(crate) fn metered() -> bool {
    true
}

/// Whether `metered` is the default, which is not written.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes the field by reference"
)]
pub(crate) fn is_metered(metered: &bool) -> bool {
    *metered
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RoleHarnessError {
    #[error(transparent)]
    Pair(#[from] RoleModelError),
    #[error("{} {role}: unknown harness {got}; harnesses: {}", HARNESS.name, kind_names())]
    UnknownKind { role: Role, got: String },
    #[error("{} {role}={kind} names the run's --harness; leave it out", HARNESS.name)]
    SameAsRun { role: Role, kind: HarnessKind },
    #[error("{} {role}=fake: the scripted harness runs a whole run or none", HARNESS.name)]
    Fake { role: Role },
    #[error(
        "{} with --harness fake: the scripted harness turns off the engine for the whole run",
        HARNESS.name
    )]
    FakeRun,
}

const HARNESS: Flag = Flag {
    name: "--harness-for",
    value: "HARNESS",
};

/// The harnesses `--harness-for` takes: every kind but the scripted one.
fn kind_names() -> String {
    HarnessKind::ALL
        .iter()
        .filter(|kind| **kind != HarnessKind::Fake)
        .map(|kind| kind.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `--harness-for` pairs as a harness per role, for a run in `run`.
/// A pair that is not `ROLE=HARNESS`, an unknown role or harness, a role
/// given twice, the run's own harness, the scripted harness, and any pair
/// in a run on the scripted harness are errors.
pub fn picks(
    raw: &[String],
    run: HarnessKind,
) -> Result<BTreeMap<Role, HarnessKind>, RoleHarnessError> {
    if run == HarnessKind::Fake && !raw.is_empty() {
        return Err(RoleHarnessError::FakeRun);
    }
    let mut picks = BTreeMap::new();
    for (role, given) in pairs(&HARNESS, raw)? {
        let kind = given
            .parse::<HarnessKind>()
            .map_err(|()| RoleHarnessError::UnknownKind { role, got: given })?;
        if kind == HarnessKind::Fake {
            return Err(RoleHarnessError::Fake { role });
        }
        if kind == run {
            return Err(RoleHarnessError::SameAsRun { role, kind });
        }
        if picks.insert(role, kind).is_some() {
            return Err(RoleModelError::Twice {
                flag: &HARNESS,
                role,
            }
            .into());
        }
    }
    Ok(picks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(pairs: &[&str]) -> Vec<String> {
        pairs.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn each_role_gets_the_harness_it_names() {
        let picks = picks(
            &given(&["reviewer=opencode", "final-reviewer=qwen"]),
            HarnessKind::Pi,
        )
        .unwrap();
        assert_eq!(
            picks,
            BTreeMap::from([
                (Role::Reviewer, HarnessKind::OpenCode),
                (Role::FinalReviewer, HarnessKind::Qwen),
            ])
        );
    }

    #[test]
    fn two_roles_may_name_one_harness() {
        let picks = picks(
            &given(&["reviewer=opencode", "replan=opencode"]),
            HarnessKind::Fx,
        )
        .unwrap();
        assert_eq!(
            picks,
            BTreeMap::from([
                (Role::Replan, HarnessKind::OpenCode),
                (Role::Reviewer, HarnessKind::OpenCode),
            ])
        );
    }

    #[test]
    fn a_pair_that_cannot_be_pinned_is_refused() {
        // (the pairs, the run's harness, how the refusal starts)
        let cases: [(&[&str], HarnessKind, &str); 8] = [
            (
                &["reviewer"],
                HarnessKind::Fx,
                "--harness-for expects ROLE=HARNESS, got reviewer",
            ),
            (
                &["critic=pi"],
                HarnessKind::Fx,
                "--harness-for: unknown role critic",
            ),
            (
                &["reviewer=codex"],
                HarnessKind::Fx,
                "--harness-for reviewer: unknown harness codex; \
                 harnesses: fx, pi, opencode, qwen, dsh, acp",
            ),
            (
                &["reviewer=fx"],
                HarnessKind::Fx,
                "--harness-for reviewer=fx names the run's --harness; leave it out",
            ),
            (
                &["reviewer=fake"],
                HarnessKind::Fx,
                "--harness-for reviewer=fake: the scripted harness runs a whole run or none",
            ),
            (
                &["reviewer=pi"],
                HarnessKind::Fake,
                "--harness-for with --harness fake",
            ),
            // A run on the scripted harness takes no pair, known or not.
            (
                &["reviewer=codex"],
                HarnessKind::Fake,
                "--harness-for with --harness fake",
            ),
            (
                &["reviewer=pi", "reviewer=qwen"],
                HarnessKind::Fx,
                "--harness-for reviewer is given twice",
            ),
        ];
        for (raw, run, expected) in cases {
            let why = picks(&given(raw), run).unwrap_err().to_string();
            assert!(why.starts_with(expected), "{raw:?} on {run}: {why}");
        }
    }
}
