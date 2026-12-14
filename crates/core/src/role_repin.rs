//! `tenaz run --harness-for/--model-for/--context-window-for`: a started
//! run moves a role to another harness or model, with `init`'s checks,
//! and says what changed (ADR 0057, option F). `--model-for` alone keeps
//! a role's harness; `--harness-for` alone gives it the run's model; the
//! run's own harness or model brings it back, as
//! `--harness-for ROLE=<the run's harness>` does.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ledger::{HarnessKind, ModelConfig};
use crate::role::Role;
use crate::role_harnesses::{self, RoleHarness, RoleHarnessError};
use crate::role_models::{self, Known, RoleModelError, RolePick, RunDefaults};

/// The `tenaz run` flags that move roles, as given.
#[derive(Clone, Copy, Debug, Default)]
pub struct RepinFlags<'a> {
    pub harnesses: &'a [String],
    pub models: &'a [String],
    pub windows: &'a [String],
}

impl RepinFlags<'_> {
    pub fn is_empty(&self) -> bool {
        self.harnesses.is_empty() && self.models.is_empty() && self.windows.is_empty()
    }
}

/// What runs a role, as the journal names it: `None` is the run's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolePins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The window of `model`; `None` with the run's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

/// One role a started run moved, from and to its pins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRepin {
    pub role: Role,
    pub from: RolePins,
    pub to: RolePins,
}

impl std::fmt::Display for RolePins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.harness {
            Some(kind) => write!(f, "{kind}")?,
            None => f.write_str("the run's harness")?,
        }
        match (&self.model, self.window) {
            (Some(model), Some(window)) => write!(f, ", {model} ({window} tokens)"),
            (Some(model), None) => write!(f, ", {model}"),
            _ => f.write_str(", the run's model"),
        }
    }
}

impl std::fmt::Display for RoleRepin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} -> {}", self.role, self.from, self.to)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RepinError {
    #[error(transparent)]
    Model(#[from] RoleModelError),
    #[error(transparent)]
    Harness(#[from] RoleHarnessError),
    #[error(
        "{role} runs on an endpoint: moving it needs --model-for {role}=ID and \
         --context-window-for {role}=N, as at init"
    )]
    Endpoint { role: Role },
    #[error("{0}")]
    OutputLimit(String),
    #[error("--context-window-for {0}: the run's --model keeps the run's window")]
    WindowForRunModel(Role),
    #[error("--harness-for {role}={kind}: no version of {kind} was found to pin")]
    NoVersion { role: Role, kind: HarnessKind },
}

/// Where a role the flags name moves: its harness and model, `None` for
/// the run's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Move {
    pub harness: Option<HarnessKind>,
    pub model: Option<RolePick>,
}

/// The roles `flags` name, each with where it moves: `--model-for` alone
/// keeps a role's harness, and `--harness-for` alone gives it the run's
/// model. A role given twice, or a window for a role with no model of its
/// own, is an error.
pub fn picks(
    flags: RepinFlags<'_>,
    config: &ModelConfig,
) -> Result<BTreeMap<Role, Move>, RepinError> {
    let harnesses = harness_flags(flags.harnesses, config)?;
    let models = model_flags(flags, config)?;
    let named: BTreeSet<Role> = harnesses.keys().chain(models.keys()).copied().collect();
    Ok(named
        .into_iter()
        .map(|role| {
            // `--model-for` alone keeps the role's harness; `--harness-for`
            // alone gives it the run's model.
            let harness = match harnesses.get(&role) {
                Some(kind) => *kind,
                None => config.role_harnesses.get(&role).map(|pinned| pinned.kind),
            };
            let model = models.get(&role).cloned().flatten();
            (role, Move { harness, model })
        })
        .collect())
}

/// Each `--harness-for` role's harness, `None` for the run's.
fn harness_flags(
    raw: &[String],
    config: &ModelConfig,
) -> Result<BTreeMap<Role, Option<HarnessKind>>, RepinError> {
    let mut harnesses = BTreeMap::new();
    for (role, given) in role_models::pairs(&role_harnesses::HARNESS, raw)? {
        let kind = given
            .parse::<HarnessKind>()
            .map_err(|()| RoleHarnessError::UnknownKind { role, got: given })?;
        let own = (kind != config.harness).then_some(kind);
        if harnesses.insert(role, own).is_some() {
            return Err(twice(&role_harnesses::HARNESS, role));
        }
    }
    Ok(harnesses)
}

/// Each `--model-for` role's model with its `--context-window-for`,
/// `None` for the run's.
fn model_flags(
    flags: RepinFlags<'_>,
    config: &ModelConfig,
) -> Result<BTreeMap<Role, Option<RolePick>>, RepinError> {
    let mut models = BTreeMap::new();
    for (role, id) in role_models::pairs(&role_models::MODEL, flags.models)? {
        let own = (id != config.id).then_some(RolePick {
            id,
            context_window: None,
        });
        if models.insert(role, own).is_some() {
            return Err(twice(&role_models::MODEL, role));
        }
    }
    for (role, raw) in role_models::pairs(&role_models::WINDOW, flags.windows)? {
        let pick = match models.get_mut(&role) {
            Some(Some(pick)) => pick,
            Some(None) => return Err(RepinError::WindowForRunModel(role)),
            None => return Err(RoleModelError::WindowWithoutModel(role).into()),
        };
        if pick.context_window.is_some() {
            return Err(twice(&role_models::WINDOW, role));
        }
        pick.context_window = Some(role_models::parse_window(role, &raw)?);
    }
    Ok(models)
}

fn twice(flag: &'static role_models::Flag, role: Role) -> RepinError {
    RoleModelError::Twice { flag, role }.into()
}

/// A run's pins after a move.
#[derive(Debug, PartialEq)]
pub struct Repinned {
    pub config: ModelConfig,
    /// The roles whose harness, model or window changed.
    pub changes: Vec<RoleRepin>,
    /// What `init` would warn of, such as the builder on a subscription.
    pub warnings: Vec<String>,
    /// The harnesses the run had not pinned, whose versions
    /// [`Repinned::pin`] fills in.
    pub new_kinds: BTreeSet<HarnessKind>,
}

/// `config` with the roles `picks` names moved, checked as `init` and
/// `tenaz run` check pins, and what changed: no agent is asked anything,
/// so every refusal comes first. A harness the run pinned keeps its
/// version; one it did not is in `new_kinds`, for [`Repinned::pin`]. A
/// model with no window takes the one another role pins for it, else
/// what `known` says of it (Pi's `models.json`), else the run's.
pub fn plan(
    config: &ModelConfig,
    picks: &BTreeMap<Role, Move>,
    known: impl Fn(&str) -> Known,
) -> Result<Repinned, RepinError> {
    let warning = check(config, picks)?;
    let kinds = harness_picks(picks);
    let models = model_picks(config, picks);
    let mut next = config.clone();
    let mut new_kinds = BTreeSet::new();
    for (role, to) in picks {
        next.role_harnesses.remove(role);
        next.role_models.remove(role);
        if let Some(kind) = to.harness {
            let version = pinned_version(config, kind).unwrap_or_else(|| {
                new_kinds.insert(kind);
                String::new()
            });
            next.role_harnesses
                .insert(*role, RoleHarness { kind, version });
        }
    }
    let run = RunDefaults {
        provider: config.provider.as_deref().unwrap_or_default(),
        context_window: config.context_window,
        input: &config.input,
        harnesses: &kinds,
    };
    next.role_models
        .extend(role_models::pin(&models, run, known));
    role_models::one_window_per_model(&pinned_picks(&next))?;
    role_harnesses::check_pins(&next)?;
    let changes = picks
        .keys()
        .map(|role| RoleRepin {
            role: *role,
            from: pins(config, *role),
            to: pins(&next, *role),
        })
        .filter(|change| change.from != change.to)
        .collect();
    Ok(Repinned {
        config: next,
        changes,
        warnings: warning.into_iter().collect(),
        new_kinds,
    })
}

impl Repinned {
    /// Refuses a move that leaves a role's window no room for a prompt
    /// next to `params.maxOutputTokens`, as `init` refuses it; keeps what
    /// it would warn of.
    pub fn check_output_limit(
        &mut self,
        params: &crate::params::RunParams,
    ) -> Result<(), RepinError> {
        let warnings =
            crate::output_limit::check(params, &self.config).map_err(RepinError::OutputLimit)?;
        self.warnings.extend(warnings);
        Ok(())
    }

    /// Pins each harness the run had not pinned at its version in
    /// `versions`.
    pub fn pin(&mut self, versions: &BTreeMap<HarnessKind, String>) -> Result<(), RepinError> {
        for (role, pinned) in &mut self.config.role_harnesses {
            if self.new_kinds.contains(&pinned.kind) {
                pinned.version =
                    versions
                        .get(&pinned.kind)
                        .cloned()
                        .ok_or(RepinError::NoVersion {
                            role: *role,
                            kind: pinned.kind,
                        })?;
            }
        }
        Ok(())
    }
}

/// What `init` refuses of `picks` on `config`, checked before any agent
/// is asked its version; what it would warn of.
fn check(config: &ModelConfig, picks: &BTreeMap<Role, Move>) -> Result<Option<String>, RepinError> {
    let on_endpoint = |role: Role| config.endpoints.for_role(role).is_some();
    // As at init, a role that needs a window is given one: it does not
    // borrow another role's.
    let models: BTreeMap<Role, RolePick> = picks
        .iter()
        .filter_map(|(role, to)| Some((*role, to.model.clone()?)))
        .collect();
    role_models::one_window_per_model(&models)?;
    for role in picks.keys().filter(|role| on_endpoint(**role)) {
        if models
            .get(role)
            .is_none_or(|pick| pick.context_window.is_none())
        {
            return Err(RepinError::Endpoint { role: *role });
        }
    }
    Ok(role_harnesses::check_subscriptions(
        &harness_picks(picks),
        &models,
        on_endpoint,
    )?)
}

fn harness_picks(picks: &BTreeMap<Role, Move>) -> BTreeMap<Role, HarnessKind> {
    picks
        .iter()
        .filter_map(|(role, to)| Some((*role, to.harness?)))
        .collect()
}

/// The models `picks` names, each with its window or the one pinned for it.
fn model_picks(config: &ModelConfig, picks: &BTreeMap<Role, Move>) -> BTreeMap<Role, RolePick> {
    picks
        .iter()
        .filter_map(|(role, to)| Some((*role, to.model.clone()?)))
        .map(|(role, pick)| (role, with_pinned_window(config, picks, pick)))
        .collect()
}

/// `pick`, with the window a role the flags leave alone pins for its
/// model when it gives none: one model has one window.
fn with_pinned_window(
    config: &ModelConfig,
    picks: &BTreeMap<Role, Move>,
    pick: RolePick,
) -> RolePick {
    if pick.context_window.is_some() {
        return pick;
    }
    let pinned = config
        .role_models
        .iter()
        .find(|(role, model)| !picks.contains_key(role) && model.id == pick.id)
        .map(|(_, model)| model.context_window);
    RolePick {
        context_window: pinned,
        ..pick
    }
}

/// The version `config` pins for `kind` on some role, if any.
fn pinned_version(config: &ModelConfig, kind: HarnessKind) -> Option<String> {
    config
        .role_harnesses
        .values()
        .find(|pinned| pinned.kind == kind)
        .map(|pinned| pinned.version.clone())
}

/// The role models of `config` as picks with their windows, to check that
/// one model has one window.
fn pinned_picks(config: &ModelConfig) -> BTreeMap<Role, RolePick> {
    config
        .role_models
        .iter()
        .map(|(role, model)| {
            let pick = RolePick {
                id: model.id.clone(),
                context_window: Some(model.context_window),
            };
            (*role, pick)
        })
        .collect()
}

fn pins(config: &ModelConfig, role: Role) -> RolePins {
    RolePins {
        harness: config.role_harnesses.get(&role).map(|pinned| pinned.kind),
        model: config
            .role_models
            .get(&role)
            .map(|model| model.model.clone()),
        window: config
            .role_models
            .get(&role)
            .map(|model| model.context_window),
    }
}

#[cfg(test)]
mod tests;
