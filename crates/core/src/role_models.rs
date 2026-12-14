//! Which model plays each role, and how hard it thinks: the
//! `--model-for ROLE=ID`, `--context-window-for ROLE=N` and
//! `--thinking-for ROLE=LEVEL` pairs `init` checks and pins in `run.json`.
//! A role without an entry is played by the run's model (ADR 0011), at
//! the run's thinking level (ADR 0042).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ledger::HarnessKind;
use crate::ports::SessionModel;
use crate::role::Role;

/// A model that plays one role instead of the run's. It is served by the
/// run's engine, at the run's base URL, through the run's provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleModel {
    /// The model as the harness names it (`provider/id`).
    pub model: String,
    pub id: String,
    pub context_window: u64,
    #[serde(default)]
    pub input: Vec<String>,
}

/// The `input` entry of a model that reads images.
pub const IMAGE_INPUT: &str = "image";

impl RoleModel {
    pub fn supports_images(&self) -> bool {
        self.input.iter().any(|i| i == IMAGE_INPUT)
    }

    /// This model for a session at the thinking level `thinking`.
    pub fn session_model(&self, thinking: Option<&str>) -> SessionModel {
        SessionModel {
            name: self.model.clone(),
            id: self.id.clone(),
            context_window: self.context_window,
            supports_images: self.supports_images(),
            thinking: thinking.map(str::to_owned),
        }
    }
}

/// A role's model as `init` was given it, before the defaults fill in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RolePick {
    pub id: String,
    /// `--context-window-for`; without it, the run's window.
    pub context_window: Option<u64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RoleModelError {
    #[error("{} expects ROLE={}, got {got}", flag.name, flag.value)]
    Syntax { flag: &'static Flag, got: String },
    #[error("{}: unknown role {role}; roles: {roles}", flag.name, roles = role_names())]
    UnknownRole { flag: &'static Flag, role: String },
    #[error("{} {role} is given twice", flag.name)]
    Twice { flag: &'static Flag, role: Role },
    #[error("{} {role}={id} names the run's --model; leave it out", MODEL.name)]
    SameAsDefault { role: Role, id: String },
    #[error("{window} {0} needs a {model} {0}", window = WINDOW.name, model = MODEL.name)]
    WindowWithoutModel(Role),
    #[error("{} {role}: unknown level {got}; levels: {}", THINKING.name, THINKING_LEVELS.join(", "))]
    UnknownLevel { role: Role, got: String },
    #[error("{} {role} is not a positive number of tokens: {got}", WINDOW.name)]
    BadWindow { role: Role, got: String },
    #[error(
        "{model} is given to {role} and {other} with different windows; give both the same {}, or neither",
        WINDOW.name
    )]
    WindowDiffers {
        model: String,
        role: Role,
        other: Role,
    },
}

/// A flag of `ROLE=VALUE` pairs, and what its errors call VALUE.
#[derive(Debug, PartialEq, Eq)]
pub struct Flag {
    pub name: &'static str,
    pub value: &'static str,
}

pub(crate) const MODEL: Flag = Flag {
    name: "--model-for",
    value: "ID",
};
pub(crate) const WINDOW: Flag = Flag {
    name: "--context-window-for",
    value: "N",
};

const THINKING: Flag = Flag {
    name: "--thinking-for",
    value: "LEVEL",
};

/// The thinking levels `--thinking-for` takes: those Pi takes, which the
/// other harnesses and the engine proxy map to a reasoning effort.
pub const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The `--thinking-for` pairs as a level per role. A pair that is not
/// `ROLE=LEVEL`, an unknown role or level, and a role given twice are
/// errors.
pub fn role_thinking(raw: &[String]) -> Result<BTreeMap<Role, String>, RoleModelError> {
    let mut levels = BTreeMap::new();
    for (role, level) in pairs(&THINKING, raw)? {
        if !THINKING_LEVELS.contains(&level.as_str()) {
            return Err(RoleModelError::UnknownLevel { role, got: level });
        }
        if levels.insert(role, level).is_some() {
            return Err(RoleModelError::Twice {
                flag: &THINKING,
                role,
            });
        }
    }
    Ok(levels)
}

pub(crate) fn role_names() -> String {
    Role::ALL.map(Role::as_str).join(", ")
}

/// The `--model-for` and `--context-window-for` pairs as given.
#[derive(Clone, Copy, Debug)]
pub struct RoleFlags<'a> {
    pub models: &'a [String],
    pub windows: &'a [String],
}

impl RoleFlags<'_> {
    /// The picks these flags make. A pair that is not `ROLE=VALUE`, an
    /// unknown role, a role given twice, a model the same as the run's
    /// `default_id`, a window for a role with no model of its own, a
    /// window that is not a positive number, and one model given different
    /// windows for two roles are errors.
    pub fn picks(self, default_id: &str) -> Result<BTreeMap<Role, RolePick>, RoleModelError> {
        let mut picks = BTreeMap::new();
        for (role, id) in pairs(&MODEL, self.models)? {
            if id == default_id {
                return Err(RoleModelError::SameAsDefault { role, id });
            }
            let pick = RolePick {
                id,
                context_window: None,
            };
            if picks.insert(role, pick).is_some() {
                return Err(RoleModelError::Twice { flag: &MODEL, role });
            }
        }
        for (role, raw) in pairs(&WINDOW, self.windows)? {
            add_window(&mut picks, role, &raw)?;
        }
        one_window_per_model(&picks)?;
        Ok(picks)
    }
}

/// The engine holds a model with one window: roles that name the same
/// model must give it the same one.
pub(crate) fn one_window_per_model(picks: &BTreeMap<Role, RolePick>) -> Result<(), RoleModelError> {
    let mut first: BTreeMap<&str, (Role, Option<u64>)> = BTreeMap::new();
    for (role, pick) in picks {
        let (other, window) = *first
            .entry(pick.id.as_str())
            .or_insert((*role, pick.context_window));
        if window != pick.context_window {
            return Err(RoleModelError::WindowDiffers {
                model: pick.id.clone(),
                role: other,
                other: *role,
            });
        }
    }
    Ok(())
}

fn add_window(
    picks: &mut BTreeMap<Role, RolePick>,
    role: Role,
    raw: &str,
) -> Result<(), RoleModelError> {
    let pick = picks
        .get_mut(&role)
        .ok_or(RoleModelError::WindowWithoutModel(role))?;
    if pick.context_window.is_some() {
        return Err(RoleModelError::Twice {
            flag: &WINDOW,
            role,
        });
    }
    pick.context_window = Some(parse_window(role, raw)?);
    Ok(())
}

pub(crate) fn parse_window(role: Role, raw: &str) -> Result<u64, RoleModelError> {
    match raw.parse::<u64>() {
        Ok(window) if window > 0 => Ok(window),
        _ => Err(RoleModelError::BadWindow {
            role,
            got: raw.to_owned(),
        }),
    }
}

/// `pair`'s two sides around its first `=`, when neither is empty.
pub(crate) fn split_pair(pair: &str) -> Option<(&str, &str)> {
    pair.split_once('=')
        .filter(|(left, right)| !left.is_empty() && !right.is_empty())
}

/// `flag`'s `ROLE=VALUE` pairs, the role parsed.
pub(crate) fn pairs(
    flag: &'static Flag,
    raw: &[String],
) -> Result<Vec<(Role, String)>, RoleModelError> {
    raw.iter()
        .map(|pair| {
            let (role, given) = split_pair(pair).ok_or_else(|| RoleModelError::Syntax {
                flag,
                got: pair.clone(),
            })?;
            let role = role
                .parse::<Role>()
                .map_err(|_| RoleModelError::UnknownRole {
                    flag,
                    role: role.to_owned(),
                })?;
            Ok((role, given.to_owned()))
        })
        .collect()
}

/// What a role's model takes from the run's.
#[derive(Clone, Copy, Debug)]
pub struct RunDefaults<'a> {
    pub provider: &'a str,
    pub context_window: u64,
    pub input: &'a [String],
    /// The harness each role runs in, when not the run's (`--harness-for`).
    pub harnesses: &'a BTreeMap<Role, HarnessKind>,
}

/// What the harness's own configuration says of a model, when it says
/// anything: with Pi, the user's `models.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    pub context_window: Option<u64>,
    pub input: Option<Vec<String>>,
}

/// The models to pin: each pick under the run's provider, or under its
/// subscription agent (`codex/<id>`) for a role that runs in one (ADR
/// 0054), since that agent serves it, not the run's engine. Its window is
/// the flag's, else what `known` says of its model, else the run's; its
/// inputs are what `known` says, else the run's: a role's model is taken
/// to read images when the run's does.
pub fn pin(
    picks: &BTreeMap<Role, RolePick>,
    run: RunDefaults<'_>,
    known: impl Fn(&str) -> Known,
) -> BTreeMap<Role, RoleModel> {
    picks
        .iter()
        .map(|(role, pick)| {
            let known = known(&pick.id);
            let provider = run
                .harnesses
                .get(role)
                .filter(|kind| kind.is_subscription())
                .map_or(run.provider, |kind| kind.as_str());
            let model = RoleModel {
                model: format!("{provider}/{}", pick.id),
                id: pick.id.clone(),
                context_window: pick
                    .context_window
                    .or(known.context_window)
                    .unwrap_or(run.context_window),
                input: known.input.unwrap_or_else(|| run.input.to_vec()),
            };
            (*role, model)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(id: &str, context_window: Option<u64>) -> RolePick {
        RolePick {
            id: id.into(),
            context_window,
        }
    }

    #[test]
    fn picks_name_a_model_per_role_and_an_optional_window() {
        let flags = RoleFlags {
            models: &["reviewer=B", "final-reviewer=B", "split=C"].map(String::from),
            windows: &["reviewer=65536", "final-reviewer=65536"].map(String::from),
        };
        let picks = flags.picks("A").unwrap();
        assert_eq!(
            picks.into_iter().collect::<Vec<_>>(),
            vec![
                (Role::Reviewer, pick("B", Some(65536))),
                (Role::Split, pick("C", None)),
                (Role::FinalReviewer, pick("B", Some(65536))),
            ]
        );
    }

    /// `--model-for` and `--context-window-for` pairs, and the error each gives.
    const WRONG: [(&[&str], &[&str], &str); 12] = [
        (
            &["reviewer"],
            &[],
            "--model-for expects ROLE=ID, got reviewer",
        ),
        (
            &["reviewer="],
            &[],
            "--model-for expects ROLE=ID, got reviewer=",
        ),
        (&["=B"], &[], "--model-for expects ROLE=ID, got =B"),
        (
            &["critic=B"],
            &[],
            "--model-for: unknown role critic; roles: bootstrap, builder, reviewer, split, replan, final-reviewer",
        ),
        (
            &["reviewer=B", "reviewer=C"],
            &[],
            "--model-for reviewer is given twice",
        ),
        (
            &["builder=A"],
            &[],
            "--model-for builder=A names the run's --model; leave it out",
        ),
        (
            &["reviewer=B"],
            &["reviewer"],
            "--context-window-for expects ROLE=N, got reviewer",
        ),
        (
            &["reviewer=B"],
            &["split=1000"],
            "--context-window-for split needs a --model-for split",
        ),
        (
            &["reviewer=B"],
            &["reviewer=1", "reviewer=2"],
            "--context-window-for reviewer is given twice",
        ),
        (
            &["reviewer=B"],
            &["reviewer=big"],
            "--context-window-for reviewer is not a positive number of tokens: big",
        ),
        (
            &["reviewer=B"],
            &["reviewer=0"],
            "--context-window-for reviewer is not a positive number of tokens: 0",
        ),
        (
            &["reviewer=B", "final-reviewer=B"],
            &["reviewer=65536"],
            "B is given to reviewer and final-reviewer with different windows; give both the same --context-window-for, or neither",
        ),
    ];

    /// Two roles on one model with no window of their own both take the
    /// run's.
    #[test]
    fn roles_on_one_model_may_both_leave_the_window_out() {
        let flags = RoleFlags {
            models: &["reviewer=B", "final-reviewer=B"].map(String::from),
            windows: &[],
        };
        let picks = flags.picks("A").unwrap();
        assert_eq!(
            picks.into_values().collect::<Vec<_>>(),
            vec![pick("B", None), pick("B", None)]
        );
    }

    #[test]
    fn a_wrong_pair_is_refused_with_what_is_wrong() {
        let wrong: Vec<String> = WRONG
            .iter()
            .filter_map(|(models, windows, expected)| {
                let owned = |raw: &[&str]| raw.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
                let (models, windows) = (owned(models), owned(windows));
                let flags = RoleFlags {
                    models: &models,
                    windows: &windows,
                };
                let got = flags
                    .picks("A")
                    .map_or_else(|e| e.to_string(), |p| format!("{p:?}"));
                (got != *expected).then(|| format!("{models:?} {windows:?}: {got}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn thinking_levels_are_given_per_role() {
        let raw = ["reviewer=high", "builder=low"].map(String::from);
        assert_eq!(
            role_thinking(&raw).unwrap(),
            BTreeMap::from([
                (Role::Builder, "low".to_owned()),
                (Role::Reviewer, "high".to_owned()),
            ])
        );
    }

    #[test]
    fn a_wrong_thinking_pair_is_refused_with_what_is_wrong() {
        for (raw, expected) in [
            (
                "reviewer",
                "--thinking-for expects ROLE=LEVEL, got reviewer",
            ),
            (
                "critic=high",
                "--thinking-for: unknown role critic; roles: bootstrap, builder, reviewer, split, replan, final-reviewer",
            ),
            (
                "reviewer=hard",
                "--thinking-for reviewer: unknown level hard; levels: off, minimal, low, medium, high, xhigh, max",
            ),
        ] {
            let got = role_thinking(&[raw.to_owned()]).unwrap_err().to_string();
            assert_eq!(got, expected, "{raw}");
        }
        let twice = ["reviewer=high", "reviewer=low"].map(String::from);
        assert_eq!(
            role_thinking(&twice).unwrap_err().to_string(),
            "--thinking-for reviewer is given twice"
        );
    }

    #[test]
    fn pinned_models_take_the_run_s_provider_window_and_input() {
        let picks = BTreeMap::from([
            (Role::Reviewer, pick("B", None)),
            (Role::Split, pick("C", Some(32768))),
        ]);
        let input = ["text", "image"].map(String::from).to_vec();
        let pinned = pin(
            &picks,
            RunDefaults {
                provider: "sushi",
                context_window: 131_072,
                input: &input,
                harnesses: &BTreeMap::new(),
            },
            |_| Known::default(),
        );
        let model = |id: &str, context_window| RoleModel {
            model: format!("sushi/{id}"),
            id: id.into(),
            context_window,
            input: input.clone(),
        };
        assert_eq!(
            pinned.into_iter().collect::<Vec<_>>(),
            vec![
                (Role::Reviewer, model("B", 131_072)),
                (Role::Split, model("C", 32768)),
            ]
        );
    }

    /// What the harness's configuration knows of a model comes before the
    /// run's window and inputs, and a window flag before both.
    #[test]
    fn what_is_known_of_a_model_comes_before_the_run_s() {
        let picks = BTreeMap::from([
            (Role::Reviewer, pick("B", None)),
            (Role::Split, pick("C", Some(16384))),
            (Role::Replan, pick("D", None)),
        ]);
        let input = ["text", "image"].map(String::from).to_vec();
        let run = RunDefaults {
            provider: "sushi",
            context_window: 131_072,
            input: &input,
            harnesses: &BTreeMap::new(),
        };
        let text = vec!["text".to_owned()];
        let known = |id: &str| match id {
            "B" | "C" => Known {
                context_window: Some(32768),
                input: Some(text.clone()),
            },
            _ => Known::default(),
        };
        let pinned: BTreeMap<Role, (u64, Vec<String>)> = pin(&picks, run, known)
            .into_iter()
            .map(|(role, m)| (role, (m.context_window, m.input)))
            .collect();
        assert_eq!(
            pinned,
            BTreeMap::from([
                (Role::Reviewer, (32768, text.clone())),
                (Role::Split, (16384, text.clone())),
                (Role::Replan, (131_072, input.clone())),
            ])
        );
    }

    /// A role on a subscription agent names its model after that agent,
    /// which serves it; a role on another harness keeps the run's provider.
    #[test]
    fn a_model_a_subscription_agent_serves_is_named_after_it() {
        let picks = BTreeMap::from([
            (Role::Reviewer, pick("gpt-5.5", Some(400_000))),
            (Role::Split, pick("C", None)),
        ]);
        let harnesses = BTreeMap::from([
            (Role::Reviewer, HarnessKind::Codex),
            (Role::Split, HarnessKind::OpenCode),
        ]);
        let run = RunDefaults {
            provider: "sushi",
            context_window: 131_072,
            input: &[],
            harnesses: &harnesses,
        };
        let pinned = pin(&picks, run, |_| Known::default());
        assert_eq!(pinned[&Role::Reviewer].model, "codex/gpt-5.5");
        assert_eq!(pinned[&Role::Split].model, "sushi/C");
    }
}
