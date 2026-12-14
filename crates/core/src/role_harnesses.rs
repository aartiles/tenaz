//! Which harness runs each role: the `--harness-for ROLE=KIND` pairs
//! `init` checks and pins in `run.json` (ADR 0054). A role without an
//! entry runs in the run's harness.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ledger::{HarnessKind, ModelConfig};
use crate::role::Role;
use crate::role_models::{Flag, RoleModelError, pairs};

/// A harness that runs one role instead of the run's. Whether the run
/// counts its sessions' tokens follows from its kind
/// ([`HarnessKind::is_subscription`]), so it is not written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleHarness {
    pub kind: HarnessKind,
    /// What `<bin> --version` said at `init`.
    pub version: String,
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
    #[error(
        "{} puts every role on a subscription agent; the run's --harness must run at least one \
         on the local model",
        HARNESS.name
    )]
    EverySubscription,
    #[error("{} {role}={kind} needs --model-for {role}=ID, the id {kind} knows the model by", HARNESS.name)]
    NoModel { role: Role, kind: HarnessKind },
    #[error(
        "{} {role}={kind} needs --context-window-for {role}=N, the window of its model",
        HARNESS.name
    )]
    NoWindow { role: Role, kind: HarnessKind },
    #[error(
        "--endpoint-for {role} with {} {role}={kind}: {kind} talks to its vendor, never to an \
         endpoint",
        HARNESS.name
    )]
    Endpoint { role: Role, kind: HarnessKind },
    #[error("{kind} runs a role ({}), never the run", HARNESS.name)]
    SubscriptionRun { kind: HarnessKind },
}

/// The harnesses `config` pins, checked as `init` checks them, for a
/// `run.json` edited by hand (ADR 0054): the run's own harness is never
/// a subscription agent, which drives no local model; a run on the
/// scripted harness pins no role, and no role is pinned to it or to the
/// run's own kind; a role on a subscription agent has a model of its own
/// and no endpoint; and at least one role stays on the local model. The
/// reasons name `init`'s flags, which made the pins.
pub fn check_pins(config: &ModelConfig) -> Result<(), RoleHarnessError> {
    let run = config.harness;
    if run.is_subscription() {
        return Err(RoleHarnessError::SubscriptionRun { kind: run });
    }
    if run == HarnessKind::Fake && !config.role_harnesses.is_empty() {
        return Err(RoleHarnessError::FakeRun);
    }
    for (role, pinned) in &config.role_harnesses {
        check_pin(config, *role, pinned.kind)?;
    }
    let subscribed = |role: &Role| {
        config
            .role_harnesses
            .get(role)
            .is_some_and(|pinned| pinned.kind.is_subscription())
    };
    if Role::ALL.iter().all(subscribed) {
        return Err(RoleHarnessError::EverySubscription);
    }
    Ok(())
}

/// `role`'s pin to `kind` in `config`, as [`check_pins`] checks each.
fn check_pin(config: &ModelConfig, role: Role, kind: HarnessKind) -> Result<(), RoleHarnessError> {
    if kind == HarnessKind::Fake {
        return Err(RoleHarnessError::Fake { role });
    }
    if kind == config.harness {
        return Err(RoleHarnessError::SameAsRun { role, kind });
    }
    if !kind.is_subscription() {
        return Ok(());
    }
    if !config.role_models.contains_key(&role) {
        return Err(RoleHarnessError::NoModel { role, kind });
    }
    if config.endpoints.for_role(role).is_some() {
        return Err(RoleHarnessError::Endpoint { role, kind });
    }
    Ok(())
}

/// What a role on a subscription agent needs, from `picks` (ADR 0054):
/// its model's vendor id and window (`--model-for`, `--context-window-for`
/// in `models`), and no endpoint (`on_endpoint`); and at least one role
/// left on the local model. The warning: the builder on a subscription,
/// which spends its quota first.
pub fn check_subscriptions(
    picks: &BTreeMap<Role, HarnessKind>,
    models: &BTreeMap<Role, crate::role_models::RolePick>,
    on_endpoint: impl Fn(Role) -> bool,
) -> Result<Option<String>, RoleHarnessError> {
    let subscribed = |role: &Role| picks.get(role).is_some_and(|kind| kind.is_subscription());
    if Role::ALL.iter().all(subscribed) {
        return Err(RoleHarnessError::EverySubscription);
    }
    for (role, kind) in picks.iter().filter(|(role, _)| subscribed(role)) {
        let (role, kind) = (*role, *kind);
        let Some(pick) = models.get(&role) else {
            return Err(RoleHarnessError::NoModel { role, kind });
        };
        if pick.context_window.is_none() {
            return Err(RoleHarnessError::NoWindow { role, kind });
        }
        if on_endpoint(role) {
            return Err(RoleHarnessError::Endpoint { role, kind });
        }
    }
    Ok(picks
        .get(&Role::Builder)
        .filter(|kind| kind.is_subscription())
        .map(|kind| {
            format!(
                "the builder runs in {kind}: it has the most sessions and the longest, and spends \
                 the subscription's quota first"
            )
        }))
}

pub(crate) const HARNESS: Flag = Flag {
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
    use crate::role_models::RolePick;

    /// A run on `run` with `pins`, each at version 1, and a model of its
    /// own for each role on a subscription agent, as `init` pins it.
    fn pinned(run: HarnessKind, pins: &[(Role, HarnessKind)]) -> ModelConfig {
        let role_models = pins
            .iter()
            .filter(|(_, kind)| kind.is_subscription())
            .map(|(role, _)| {
                let model = crate::role_models::RoleModel {
                    model: "codex/gpt-5.5".into(),
                    id: "gpt-5.5".into(),
                    context_window: 400_000,
                    input: vec!["text".into()],
                };
                (*role, model)
            })
            .collect();
        ModelConfig {
            harness: run,
            harness_version: "1".into(),
            model: "engine/m".into(),
            provider: Some("engine".into()),
            id: "m".into(),
            base_url: None,
            context_window: 65_536,
            input: vec!["text".into()],
            thinking: None,
            role_models,
            role_thinking: BTreeMap::new(),
            endpoints: crate::endpoints::Endpoints::default(),
            role_harnesses: pins
                .iter()
                .map(|(role, kind)| {
                    let pin = RoleHarness {
                        kind: *kind,
                        version: "1".into(),
                    };
                    (*role, pin)
                })
                .collect(),
        }
    }

    /// A loaded `run.json` whose pins `init` would refuse is refused,
    /// with `init`'s reason; one it would pin loads.
    #[test]
    fn a_loaded_run_json_s_pins_are_checked_as_init_checks_them() {
        use HarnessKind::{Codex, Fake, Fx, OpenCode};
        let mut on_endpoint = pinned(Fx, &[(Role::Reviewer, Codex)]);
        on_endpoint.endpoints = crate::endpoints::Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "KEY",
            &[Role::Reviewer],
        );
        let mut no_model = pinned(Fx, &[(Role::Reviewer, Codex)]);
        no_model.role_models.clear();
        let every: Vec<(Role, HarnessKind)> = Role::ALL.iter().map(|r| (*r, Codex)).collect();
        let cases = [
            (
                pinned(Codex, &[]),
                "codex runs a role (--harness-for), never the run",
            ),
            (
                pinned(Fake, &[(Role::Reviewer, OpenCode)]),
                "--harness-for with --harness fake: the scripted harness turns off the engine \
                 for the whole run",
            ),
            (
                pinned(Fx, &[(Role::Reviewer, Fake)]),
                "--harness-for reviewer=fake: the scripted harness runs a whole run or none",
            ),
            (
                pinned(Fx, &[(Role::Reviewer, Fx)]),
                "--harness-for reviewer=fx names the run's --harness; leave it out",
            ),
            (
                no_model,
                "--harness-for reviewer=codex needs --model-for reviewer=ID, the id codex knows \
                 the model by",
            ),
            (
                on_endpoint,
                "--endpoint-for reviewer with --harness-for reviewer=codex: codex talks to its \
                 vendor, never to an endpoint",
            ),
            (
                pinned(Fx, &every),
                "--harness-for puts every role on a subscription agent; the run's --harness \
                 must run at least one on the local model",
            ),
        ];
        for (config, expected) in cases {
            let refused = check_pins(&config).map_err(|why| why.to_string());
            assert_eq!(refused, Err(expected.to_owned()));
        }
        let fine = pinned(Fx, &[(Role::Reviewer, Codex), (Role::Split, OpenCode)]);
        assert_eq!(check_pins(&fine), Ok(()));
        assert_eq!(check_pins(&pinned(Fake, &[])), Ok(()));
    }

    fn model(window: Option<u64>) -> RolePick {
        RolePick {
            id: "gpt-5.5".into(),
            context_window: window,
        }
    }

    fn codex(roles: &[Role]) -> BTreeMap<Role, HarnessKind> {
        roles.iter().map(|r| (*r, HarnessKind::Codex)).collect()
    }

    fn reviewer_with(window: Option<u64>) -> BTreeMap<Role, RolePick> {
        BTreeMap::from([(Role::Reviewer, model(window))])
    }

    fn refused(
        picks: &BTreeMap<Role, HarnessKind>,
        models: &BTreeMap<Role, RolePick>,
        on_endpoint: bool,
    ) -> String {
        check_subscriptions(picks, models, |_| on_endpoint)
            .unwrap_err()
            .to_string()
    }

    /// A role on Codex needs the vendor's model id and its window; another
    /// kind needs neither (ADR 0054).
    #[test]
    fn a_subscription_role_needs_its_model_and_window() {
        let reviewer = codex(&[Role::Reviewer]);
        assert_eq!(
            check_subscriptions(&reviewer, &reviewer_with(Some(400_000)), |_| false),
            Ok(None)
        );
        assert_eq!(
            refused(&reviewer, &BTreeMap::new(), false),
            "--harness-for reviewer=codex needs --model-for reviewer=ID, the id codex knows the \
             model by"
        );
        assert_eq!(
            refused(&reviewer, &reviewer_with(None), false),
            "--harness-for reviewer=codex needs --context-window-for reviewer=N, the window of \
             its model"
        );
        let opencode = BTreeMap::from([(Role::Reviewer, HarnessKind::OpenCode)]);
        assert_eq!(
            check_subscriptions(&opencode, &BTreeMap::new(), |_| false),
            Ok(None)
        );
    }

    /// A role on Codex never talks to an endpoint; another kind may.
    #[test]
    fn a_subscription_role_takes_no_endpoint() {
        assert_eq!(
            refused(
                &codex(&[Role::Reviewer]),
                &reviewer_with(Some(400_000)),
                true
            ),
            "--endpoint-for reviewer with --harness-for reviewer=codex: codex talks to its \
             vendor, never to an endpoint"
        );
        let opencode = BTreeMap::from([(Role::Reviewer, HarnessKind::OpenCode)]);
        assert_eq!(
            check_subscriptions(&opencode, &BTreeMap::new(), |_| true),
            Ok(None)
        );
    }

    #[test]
    fn a_run_keeps_one_role_on_the_local_model() {
        let models = Role::ALL
            .iter()
            .map(|role| (*role, model(Some(400_000))))
            .collect();
        let why = refused(&codex(&Role::ALL), &models, false);
        assert!(why.contains("every role on a subscription agent"), "{why}");
    }

    /// The builder spends the quota first: `init` warns, and goes on.
    #[test]
    fn the_builder_on_a_subscription_is_warned_about() {
        let models = BTreeMap::from([(Role::Builder, model(Some(400_000)))]);
        let warned = check_subscriptions(&codex(&[Role::Builder]), &models, |_| false)
            .unwrap()
            .expect("a warning");
        assert!(warned.starts_with("the builder runs in codex"), "{warned}");
        // Another role on Codex is not warned about: see
        // a_subscription_role_needs_its_model_and_window.
    }

    fn given(pairs: &[&str]) -> Vec<String> {
        pairs.iter().map(|p| (*p).to_owned()).collect()
    }

    /// Each role gets the harness it names, and two roles may name one.
    #[test]
    fn each_role_gets_the_harness_it_names() {
        use HarnessKind::{OpenCode, Qwen};
        type Pinned = &'static [(Role, HarnessKind)];
        let cases: [(&[&str], HarnessKind, Pinned); 2] = [
            (
                &["reviewer=opencode", "final-reviewer=qwen"],
                HarnessKind::Pi,
                &[(Role::Reviewer, OpenCode), (Role::FinalReviewer, Qwen)],
            ),
            (
                &["reviewer=opencode", "replan=opencode"],
                HarnessKind::Fx,
                &[(Role::Replan, OpenCode), (Role::Reviewer, OpenCode)],
            ),
        ];
        for (pairs, run, expected) in cases {
            assert_eq!(
                picks(&given(pairs), run),
                Ok(expected.iter().copied().collect()),
                "{pairs:?}"
            );
        }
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
                &["reviewer=claude"],
                HarnessKind::Fx,
                "--harness-for reviewer: unknown harness claude; \
                 harnesses: fx, pi, opencode, qwen, dsh, acp, codex",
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
                &["reviewer=claude"],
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
