//! What an agent that keeps the user's `HOME` needs of the machine it runs
//! on (ADR 0054): the folders where it writes its own state, the
//! configuration files the sandbox protects, and its vendor's API key
//! variables, which it starts without. Each harness kind answers here, so
//! that `init` and the sandbox know them before any agent is built. Only
//! the subscription agents need anything: Codex CLI so far.

use std::path::{Path, PathBuf};

use crate::ledger::{HarnessKind, ModelConfig};

/// Where the user's own agents keep their state: the user's `HOME`, and
/// the variables that move an agent's folder out of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserHome {
    /// `HOME`; `None` when it is not known, and then no folder under it is.
    pub home: Option<PathBuf>,
    /// What `CODEX_HOME` says of Codex CLI's folder.
    pub codex_home: CodexHome,
}

/// What `CODEX_HOME` says of Codex CLI's folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CodexHome {
    /// Unset or empty: `~/.codex`.
    #[default]
    Unset,
    /// An absolute path: the folder.
    At(PathBuf),
    /// A relative path, which Codex would read from the project: not
    /// used, and Codex starts without it, in `~/.codex`.
    Relative,
}

impl UserHome {
    /// The user's home `home` and the variables `var` reads.
    pub fn new(home: Option<PathBuf>, var: impl Fn(&str) -> Option<String>) -> Self {
        let codex_home = match var("CODEX_HOME").filter(|dir| !dir.is_empty()) {
            None => CodexHome::Unset,
            Some(dir) if Path::new(&dir).is_absolute() => CodexHome::At(dir.into()),
            Some(_) => CodexHome::Relative,
        };
        Self { home, codex_home }
    }

    /// Codex CLI's folder: an absolute `CODEX_HOME`, else `~/.codex`.
    fn codex(&self) -> Option<PathBuf> {
        match &self.codex_home {
            CodexHome::At(dir) => Some(dir.clone()),
            CodexHome::Unset | CodexHome::Relative => Some(self.home.as_ref()?.join(".codex")),
        }
    }
}

/// What one agent, or every agent of a run, needs of the machine. Its
/// paths are absolute, under the user's `HOME` or where a variable moves
/// them ([`UserHome`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentHost {
    /// Folders the agent writes its own state to (token refresh, session
    /// logs): every session of a sandboxed run may write them.
    pub state_dirs: Vec<PathBuf>,
    /// The agent's configuration files, which the sandbox protects as it
    /// protects the git hooks. Never a credentials file: on Linux the
    /// sandbox's guard keeps a copy of each.
    pub config_files: Vec<PathBuf>,
    /// Variables the agent starts without: the vendor's API keys, so that
    /// it uses the user's sign-in and never bills per token, and a
    /// variable that would move its folder where Tenaz does not look.
    pub key_vars: Vec<String>,
}

impl AgentHost {
    /// What the agent of `kind` needs, for the user whose home is `home`.
    pub fn of(kind: HarnessKind, home: &UserHome) -> Self {
        match kind {
            // Each of these gets an isolated `HOME` with the configuration
            // Tenaz writes, or (the generic agent) is the user's own command.
            HarnessKind::Fx
            | HarnessKind::Pi
            | HarnessKind::OpenCode
            | HarnessKind::Qwen
            | HarnessKind::Dsh
            | HarnessKind::Acp
            | HarnessKind::Fake => Self::default(),
            HarnessKind::Codex => Self::codex(home.codex(), home.codex_home == CodexHome::Relative),
        }
    }

    /// Codex CLI, whose folder is `dir`: it writes its sessions, logs and
    /// refreshed sign-in there, and reads its configuration and the user's
    /// own instructions from it. `auth.json` holds the sign-in, so it is
    /// never listed as a configuration file. Codex reads `CODEX_API_KEY`
    /// and `OPENAI_API_KEY` in place of the sign-in (ADR 0054), and a
    /// `relative` `CODEX_HOME` from the project.
    fn codex(dir: Option<PathBuf>, relative: bool) -> Self {
        let mut key_vars = ["CODEX_API_KEY", "OPENAI_API_KEY"]
            .map(str::to_owned)
            .to_vec();
        if relative {
            key_vars.push("CODEX_HOME".to_owned());
        }
        Self {
            config_files: dir
                .iter()
                .flat_map(|dir| ["config.toml", "AGENTS.md"].map(|file| dir.join(file)))
                .collect(),
            state_dirs: dir.into_iter().collect(),
            key_vars,
        }
    }

    /// What the agents of the run `config` need together, for the user
    /// whose home is `home`: its own harness's and every role harness's.
    pub fn for_run(config: &ModelConfig, home: &UserHome) -> Self {
        Self::for_run_with(config, |kind| Self::of(kind, home))
    }

    /// [`Self::for_run`], with `of` saying what each kind needs.
    pub fn for_run_with(config: &ModelConfig, of: impl Fn(HarnessKind) -> Self) -> Self {
        let mut all = Self::default();
        for kind in config.harness_kinds() {
            all.add(of(kind));
        }
        all
    }

    /// Adds what `other` needs, each entry once.
    fn add(&mut self, other: Self) {
        fn extend<T: PartialEq>(into: &mut Vec<T>, from: Vec<T>) {
            for item in from {
                if !into.contains(&item) {
                    into.push(item);
                }
            }
        }
        extend(&mut self.state_dirs, other.state_dirs);
        extend(&mut self.config_files, other.config_files);
        extend(&mut self.key_vars, other.key_vars);
    }
}

/// The first unreadable folder of `deny_read` that would hide one of
/// `state_dirs` from its agent, with that folder: one that is it, holds it
/// or lies inside it. Paths are compared as given: resolve both first.
pub fn hidden_state<'a>(
    deny_read: &'a [PathBuf],
    state_dirs: &'a [PathBuf],
) -> Option<(&'a Path, &'a Path)> {
    deny_read.iter().find_map(|denied| {
        state_dirs
            .iter()
            .find(|state| state.starts_with(denied) || denied.starts_with(state))
            .map(|state| (denied.as_path(), state.as_path()))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::role::Role;
    use crate::role_harnesses::RoleHarness;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    /// A run needs what its own harness's agent and each role harness's
    /// agent need, the run's first.
    #[test]
    fn a_run_needs_what_each_of_its_agents_needs() {
        fn of(kind: HarnessKind) -> AgentHost {
            let dir = match kind {
                HarnessKind::Fx => "/u/.fx",
                HarnessKind::OpenCode => "/u/.oc",
                _ => return AgentHost::default(),
            };
            AgentHost {
                state_dirs: paths(&[dir]),
                key_vars: vec![format!("{kind}_KEY")],
                ..AgentHost::default()
            }
        }
        let config = ModelConfig {
            harness: HarnessKind::Fx,
            harness_version: "1".into(),
            model: "engine/m".into(),
            provider: None,
            id: "m".into(),
            base_url: None,
            context_window: 65_536,
            input: vec!["text".into()],
            thinking: None,
            role_models: BTreeMap::new(),
            role_thinking: BTreeMap::new(),
            endpoints: crate::endpoints::Endpoints::default(),
            role_harnesses: BTreeMap::from([(
                Role::Reviewer,
                RoleHarness {
                    kind: HarnessKind::OpenCode,
                    version: "1".into(),
                    metered: false,
                },
            )]),
        };
        let run = AgentHost::for_run_with(&config, of);
        assert_eq!(run.state_dirs, paths(&["/u/.fx", "/u/.oc"]));
        assert_eq!(run.key_vars, ["fx_KEY", "opencode_KEY"]);
    }

    /// What Codex needs for the user whose home is `/u` and whose
    /// `CODEX_HOME` is `codex_home`.
    fn codex(codex_home: Option<&str>) -> AgentHost {
        let var = |name: &str| {
            (name == "CODEX_HOME")
                .then_some(codex_home)
                .flatten()
                .map(str::to_owned)
        };
        AgentHost::of(HarnessKind::Codex, &UserHome::new(Some("/u".into()), var))
    }

    /// The state folder, configuration files and dropped variables of
    /// Codex in `~/.codex`.
    fn in_dot_codex(extra_var: Option<&str>) -> AgentHost {
        AgentHost {
            state_dirs: paths(&["/u/.codex"]),
            config_files: paths(&["/u/.codex/config.toml", "/u/.codex/AGENTS.md"]),
            key_vars: ["CODEX_API_KEY", "OPENAI_API_KEY"]
                .into_iter()
                .chain(extra_var)
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Codex keeps its state in `~/.codex`, protects its configuration
    /// there but never its sign-in, and starts without `OpenAI`'s key
    /// variables. An empty `CODEX_HOME` is unset.
    #[test]
    fn codex_keeps_its_state_in_dot_codex() {
        assert_eq!(codex(None), in_dot_codex(None));
        assert_eq!(codex(Some("")), in_dot_codex(None));
    }

    #[test]
    fn an_absolute_codex_home_moves_its_folder() {
        let moved = codex(Some("/data/codex"));
        assert_eq!(moved.state_dirs, paths(&["/data/codex"]));
        assert_eq!(
            moved.config_files,
            paths(&["/data/codex/config.toml", "/data/codex/AGENTS.md"])
        );
    }

    /// A relative `CODEX_HOME` would be read from the project: Codex
    /// starts without it, in `~/.codex`.
    #[test]
    fn a_relative_codex_home_is_dropped() {
        assert_eq!(codex(Some("codex")), in_dot_codex(Some("CODEX_HOME")));
    }

    /// Without a known `HOME`, Codex needs no folder, but still starts
    /// without the key variables.
    #[test]
    fn without_a_home_codex_needs_no_folder() {
        let homeless = AgentHost::of(HarnessKind::Codex, &UserHome::default());
        assert_eq!(
            homeless,
            AgentHost {
                key_vars: in_dot_codex(None).key_vars,
                ..AgentHost::default()
            }
        );
    }

    #[test]
    fn the_other_kinds_need_nothing() {
        let home = UserHome::new(Some("/u".into()), |_| None);
        for kind in HarnessKind::ALL
            .into_iter()
            .filter(|k| *k != HarnessKind::Codex)
        {
            assert_eq!(AgentHost::of(kind, &home), AgentHost::default(), "{kind}");
        }
    }

    /// Two agents that share a folder or a key list it once.
    #[test]
    fn a_run_s_agents_need_each_thing_once() {
        let mut run = AgentHost {
            state_dirs: paths(&["/u/.a"]),
            config_files: paths(&["/u/.a/config.toml"]),
            key_vars: vec!["A_KEY".into()],
        };
        run.add(AgentHost {
            state_dirs: paths(&["/u/.a", "/u/.b"]),
            config_files: Vec::new(),
            key_vars: vec!["A_KEY".into(), "B_KEY".into()],
        });
        assert_eq!(run.state_dirs, paths(&["/u/.a", "/u/.b"]));
        assert_eq!(run.config_files, paths(&["/u/.a/config.toml"]));
        assert_eq!(run.key_vars, ["A_KEY", "B_KEY"]);
    }

    /// An unreadable folder hides an agent's state when it is the state
    /// folder, holds it or lies inside it; a sibling does not.
    #[test]
    fn an_unreadable_folder_hides_the_state_it_covers() {
        // (unreadable folders, the pair found)
        type Case<'a> = (&'a [&'a str], Option<(&'a str, &'a str)>);
        let state = paths(&["/u/.agent"]);
        let cases: [Case; 5] = [
            (&["/u/.agent"], Some(("/u/.agent", "/u/.agent"))),
            (&["/u"], Some(("/u", "/u/.agent"))),
            (&["/u/.agent/auth"], Some(("/u/.agent/auth", "/u/.agent"))),
            (&["/u/.ssh", "/u/.agentx"], None),
            (&[], None),
        ];
        for (denied, expected) in cases {
            let denied = paths(denied);
            let found = hidden_state(&denied, &state);
            let expected = expected.map(|(d, s)| (Path::new(d), Path::new(s)));
            assert_eq!(found, expected, "{denied:?}");
        }
    }
}
