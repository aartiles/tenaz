//! The model and harness a run is pinned to, and the model each role plays.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::HarnessKind;
use crate::endpoints::Endpoints;
use crate::ports::SessionModel;
use crate::role::Role;
use crate::role_harnesses::RoleHarness;
use crate::role_models::{IMAGE_INPUT, RoleModel};

/// What serves a role's sessions: the run's engine, the endpoint of that
/// name (ADR 0049), or an agent of that kind that talks to its vendor's
/// own backend, past the proxy (ADR 0054). A session's errors, and its
/// out of memory, are its server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServedBy<'a> {
    Engine,
    Endpoint(&'a str),
    Agent(HarnessKind),
}

/// The model and harness a run is pinned to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConfig {
    pub harness: HarnessKind,
    pub harness_version: String,
    /// The model as the harness names it (`sushi/Qwen3.8-Flash-Next-Sushi-2.6bpw`).
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub context_window: u64,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Roles played by another model than this one (ADR 0011).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_models: BTreeMap<Role, RoleModel>,
    /// Roles that think at another level than `thinking` (ADR 0042).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_thinking: BTreeMap<Role, String>,
    /// Roles served by an endpoint other than the run's engine (ADR 0049).
    #[serde(flatten)]
    pub endpoints: Endpoints,
    /// Roles run in another harness than `harness` (ADR 0054).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub role_harnesses: BTreeMap<Role, RoleHarness>,
}

impl ModelConfig {
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|i| i == IMAGE_INPUT)
    }

    /// The model `role` plays: its own in `role_models`, else the run's,
    /// at the role's thinking level.
    pub fn model_for(&self, role: Role) -> SessionModel {
        let thinking = self.thinking_for(role);
        self.role_models.get(&role).map_or_else(
            || SessionModel {
                thinking: thinking.map(str::to_owned),
                ..self.run_model()
            },
            |model| model.session_model(thinking),
        )
    }

    /// The thinking level of `role`: its own in `role_thinking`, else the
    /// run's.
    pub fn thinking_for(&self, role: Role) -> Option<&str> {
        self.role_thinking
            .get(&role)
            .or(self.thinking.as_ref())
            .map(String::as_str)
    }

    /// The harness that runs `role`: its own in `role_harnesses`, else the
    /// run's (ADR 0054).
    pub fn harness_for(&self, role: Role) -> HarnessKind {
        self.own_harness(role).unwrap_or(self.harness)
    }

    /// The harness `role` runs in when it is not the run's (ADR 0054).
    pub fn own_harness(&self, role: Role) -> Option<HarnessKind> {
        self.role_harnesses
            .get(&role)
            .map(|h| h.kind)
            .filter(|kind| *kind != self.harness)
    }

    /// The harnesses the roles run in besides the run's, each once, in
    /// kind order. A role pinned to the run's own kind, which `init`
    /// refuses but a hand-edited `run.json` may hold, runs in the run's.
    pub fn role_kinds(&self) -> Vec<HarnessKind> {
        let mut kinds: Vec<HarnessKind> = Role::ALL
            .into_iter()
            .filter_map(|role| self.own_harness(role))
            .collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    /// Every harness the run uses, the run's first, each once.
    pub fn harness_kinds(&self) -> Vec<HarnessKind> {
        let mut kinds = vec![self.harness];
        kinds.extend(self.role_kinds());
        kinds
    }

    /// The run's own model, the one `--model` named.
    pub fn run_model(&self) -> SessionModel {
        SessionModel {
            name: self.model.clone(),
            id: self.id.clone(),
            context_window: self.context_window,
            supports_images: self.supports_images(),
            thinking: self.thinking.clone(),
        }
    }

    /// The ids of the models the run's engine serves, the run's first,
    /// each once: what the lease loads and swaps, and what the engine
    /// check asks for. A role on another endpoint plays a model the engine
    /// does not hold (ADR 0049).
    pub fn engine_model_ids(&self) -> Vec<String> {
        let mut ids = vec![self.id.clone()];
        for model in self.engine_role_models() {
            if !ids.contains(&model.id) {
                ids.push(model.id.clone());
            }
        }
        ids
    }

    /// What serves `role`: a subscription agent of its own, which talks
    /// to its vendor and runs unmetered (ADR 0054), else another endpoint
    /// (ADR 0049), else the run's engine.
    pub fn served_by(&self, role: Role) -> ServedBy<'_> {
        if let Some(kind) = self.own_harness(role)
            && kind.is_subscription()
        {
            return ServedBy::Agent(kind);
        }
        self.endpoints
            .for_role(role)
            .map_or(ServedBy::Engine, |(name, _)| ServedBy::Endpoint(name))
    }

    /// Whether the run counts the tokens of `role`'s sessions: not for a
    /// role on a subscription agent, which `served_by` names (ADR 0054).
    pub fn metered(&self, role: Role) -> bool {
        !matches!(self.served_by(role), ServedBy::Agent(_))
    }

    /// Whether the run's engine serves `role`, not another endpoint
    /// (ADR 0049).
    pub fn engine_serves(&self, role: Role) -> bool {
        self.served_by(role) == ServedBy::Engine
    }

    /// Whether the run's engine serves more than one model: then the run
    /// can swap them (ADR 0015), as the lease's own check says.
    pub fn engine_serves_several_models(&self) -> bool {
        self.engine_model_ids().len() > 1
    }

    /// The models of the roles the run's engine serves.
    fn engine_role_models(&self) -> impl Iterator<Item = &RoleModel> {
        self.role_models
            .iter()
            .filter(|(role, _)| self.engine_serves(**role))
            .map(|(_, model)| model)
    }

    /// The largest context window of the models the run's engine serves:
    /// a model on another endpoint is not held back by what the engine
    /// holds (ADR 0049).
    pub fn largest_engine_context_window(&self) -> u64 {
        self.engine_role_models()
            .map(|m| m.context_window)
            .fold(self.context_window, u64::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::tests::{config, role_model};

    #[test]
    fn a_role_plays_its_own_model_and_the_others_the_run_s() {
        let mut config = config();
        config
            .role_models
            .insert(Role::Reviewer, role_model("r", 65536));
        assert_eq!(
            config.model_for(Role::Reviewer),
            SessionModel {
                name: "sushi/r".into(),
                id: "r".into(),
                context_window: 65536,
                supports_images: false,
                thinking: Some("medium".into()),
            }
        );
        assert_eq!(
            config.model_for(Role::Builder),
            SessionModel {
                name: "sushi/m".into(),
                id: "m".into(),
                context_window: 131_072,
                supports_images: true,
                thinking: Some("medium".into()),
            }
        );
    }

    #[test]
    fn a_role_runs_in_its_own_harness_and_the_others_in_the_run_s() {
        let mut config = config();
        let opencode = RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1.2".into(),
        };
        config
            .role_harnesses
            .insert(Role::Reviewer, opencode.clone());
        config.role_harnesses.insert(Role::Replan, opencode);
        assert_eq!(config.harness_for(Role::Reviewer), HarnessKind::OpenCode);
        assert_eq!(config.harness_for(Role::Builder), config.harness);
        assert_eq!(
            config.harness_kinds(),
            [config.harness, HarnessKind::OpenCode]
        );
        assert_eq!(config.role_kinds(), [HarnessKind::OpenCode]);
    }

    /// A subscription agent serves its role: neither the engine nor an
    /// endpoint the role names, so the engine holds none of its model, and
    /// its tokens are not counted (ADR 0054).
    #[test]
    fn a_subscription_agent_serves_its_role() {
        let mut config = config();
        config.role_models.insert(
            Role::Reviewer,
            RoleModel {
                model: "openai/frontier".into(),
                id: "frontier".into(),
                context_window: 200_000,
                input: vec!["text".into()],
            },
        );
        let agent = RoleHarness {
            kind: HarnessKind::Codex,
            version: "1".into(),
        };
        config.role_harnesses.insert(Role::Reviewer, agent);
        config.endpoints = Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "KEY",
            &[Role::Reviewer],
        );
        assert_eq!(
            config.served_by(Role::Reviewer),
            ServedBy::Agent(HarnessKind::Codex)
        );
        assert!(!config.metered(Role::Reviewer));
        assert!(config.metered(Role::Builder));
        assert!(!config.engine_serves(Role::Reviewer));
        assert_eq!(config.engine_model_ids(), [config.id.clone()]);
        assert_eq!(config.served_by(Role::Replan), ServedBy::Engine);
    }

    /// A role on an agent that is not a subscription's is metered, served
    /// by the engine or its endpoint as the run's harness would be.
    #[test]
    fn a_role_on_another_agent_is_served_as_in_the_run_s_harness() {
        let mut config = config();
        let opencode = RoleHarness {
            kind: HarnessKind::OpenCode,
            version: "1".into(),
        };
        config.role_harnesses.insert(Role::Reviewer, opencode);
        assert_eq!(config.served_by(Role::Reviewer), ServedBy::Engine);
        assert!(config.metered(Role::Reviewer));
        config.endpoints = Endpoints::one(
            "cloud",
            "https://api.example.com/v1",
            "KEY",
            &[Role::Reviewer],
        );
        assert_eq!(
            config.served_by(Role::Reviewer),
            ServedBy::Endpoint("cloud")
        );
        assert!(config.metered(Role::Reviewer));
    }

    /// A `run.json` written before `metered` followed from the kind still
    /// loads: the field is dropped, and the kind alone decides, even for
    /// an `OpenCode` once marked unmetered by hand, which is now metered.
    #[test]
    fn a_role_harness_with_metered_still_loads() {
        for (kind, metered) in [(HarnessKind::Codex, false), (HarnessKind::OpenCode, true)] {
            let mut json = serde_json::to_value(config()).unwrap();
            json["roleHarnesses"] = serde_json::json!({
                "reviewer": {"kind": kind, "version": "1", "metered": false},
            });
            let loaded: ModelConfig = serde_json::from_value(json).unwrap();
            assert_eq!(loaded.metered(Role::Reviewer), metered, "{kind}");
        }
    }

    /// A role pinned to the run's own kind, as only a hand-edited
    /// `run.json` can hold, runs in the run's harness, not a second one.
    #[test]
    fn a_role_on_the_run_s_own_kind_runs_in_the_run_s_harness() {
        let mut config = config();
        let same = RoleHarness {
            kind: config.harness,
            version: "other".into(),
        };
        config.role_harnesses.insert(Role::Reviewer, same);
        assert_eq!(config.own_harness(Role::Reviewer), None);
        assert_eq!(config.role_kinds(), []);
        assert_eq!(config.harness_kinds(), [config.harness]);
    }

    /// `roleHarnesses` is left out of `run.json` when no role has a
    /// harness of its own, so a run without one reads as before.
    #[test]
    fn role_harnesses_are_written_only_when_a_role_has_one() {
        let mut config = config();
        let json = serde_json::to_value(&config).unwrap();
        assert!(json.get("roleHarnesses").is_none(), "{json}");
        config.role_harnesses.insert(
            Role::Reviewer,
            RoleHarness {
                kind: HarnessKind::OpenCode,
                version: "1.2".into(),
            },
        );
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(
            json["roleHarnesses"],
            serde_json::json!({"reviewer": {"kind": "opencode", "version": "1.2"}})
        );
        assert_eq!(serde_json::from_value::<ModelConfig>(json).unwrap(), config);
    }

    #[test]
    fn a_role_thinks_at_its_own_level_and_the_others_at_the_run_s() {
        let mut config = config();
        config.role_thinking.insert(Role::Reviewer, "high".into());
        config
            .role_models
            .insert(Role::Reviewer, role_model("r", 65536));
        assert_eq!(config.thinking_for(Role::Reviewer), Some("high"));
        assert_eq!(config.thinking_for(Role::Builder), Some("medium"));
        assert_eq!(
            config.model_for(Role::Reviewer).thinking.as_deref(),
            Some("high")
        );
        assert_eq!(
            config.model_for(Role::Builder).thinking.as_deref(),
            Some("medium")
        );
        config.thinking = None;
        assert_eq!(config.thinking_for(Role::Builder), None);
        assert_eq!(config.thinking_for(Role::Reviewer), Some("high"));
    }

    /// `roleThinking` is left out of `run.json` when no role has a level
    /// of its own, so a run without it reads and writes as before.
    #[test]
    fn role_thinking_is_written_only_when_some_role_has_its_own() {
        let mut config = config();
        let json = serde_json::to_value(&config).unwrap();
        assert!(json.get("roleThinking").is_none(), "{json}");
        let read: ModelConfig = serde_json::from_value(json).unwrap();
        assert!(read.role_thinking.is_empty());
        config.role_thinking.insert(Role::Builder, "low".into());
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["roleThinking"], serde_json::json!({"builder": "low"}));
        assert_eq!(json["thinking"], "medium");
    }

    #[test]
    fn the_run_s_models_are_listed_once_each_the_run_s_first() {
        let mut config = config();
        config
            .role_models
            .insert(Role::Reviewer, role_model("r", 65536));
        config
            .role_models
            .insert(Role::FinalReviewer, role_model("r", 65536));
        config
            .role_models
            .insert(Role::Bootstrap, role_model("b", 65536));
        config
            .role_models
            .insert(Role::Split, role_model("m", 65536));
        // The roles in their order after the run's: bootstrap before reviewer.
        assert_eq!(config.engine_model_ids(), ["m", "b", "r"]);
    }

    /// The lease loads and swaps what the engine serves: a model on
    /// another endpoint is not one of them, unless an engine role plays
    /// it too.
    #[test]
    fn the_engine_s_models_leave_out_those_on_another_endpoint() {
        let mut config = config();
        config
            .role_models
            .insert(Role::Builder, role_model("b", 65536));
        config
            .role_models
            .insert(Role::Reviewer, role_model("r", 65536));
        on_cloud(&mut config, Role::Reviewer);
        assert_eq!(config.engine_model_ids(), ["m", "b"]);
        config
            .role_models
            .insert(Role::Split, role_model("r", 65536));
        assert_eq!(config.engine_model_ids(), ["m", "b", "r"]);
    }

    #[test]
    fn a_run_whose_role_models_are_all_on_endpoints_has_none_to_swap() {
        let mut config = config();
        config
            .role_models
            .insert(Role::Reviewer, role_model("r", 65536));
        assert!(config.engine_serves_several_models());
        on_cloud(&mut config, Role::Reviewer);
        assert!(!config.engine_serves_several_models());
    }

    /// Gives `role` to the endpoint `cloud`.
    fn on_cloud(config: &mut ModelConfig, role: Role) {
        config.endpoints = Endpoints::one("cloud", "https://api.example.com/v1", "KEY", &[role]);
    }
}
