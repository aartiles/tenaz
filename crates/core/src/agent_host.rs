//! What an agent that keeps the user's `HOME` needs of the machine it runs
//! on (ADR 0054): the folders where it writes its own state, the
//! configuration files the sandbox protects, and its vendor's API key
//! variables, which it starts without. Each harness kind answers here, so
//! that `init` and the sandbox know them before any agent is built. No
//! kind needs anything yet: the subscription profiles add theirs.

use std::path::{Path, PathBuf};

use crate::ledger::{HarnessKind, ModelConfig};

/// What one agent, or every agent of a run, needs of the machine. Its
/// paths are absolute: a kind whose folders are under the user's `HOME`
/// is given it when the first one is added (step 4 of ADR 0054).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentHost {
    /// Folders the agent writes its own state to (token refresh, session
    /// logs): every session of a sandboxed run may write them.
    pub state_dirs: Vec<PathBuf>,
    /// The agent's configuration files, which the sandbox protects as it
    /// protects the git hooks. Never a credentials file: on Linux the
    /// sandbox's guard keeps a copy of each.
    pub config_files: Vec<PathBuf>,
    /// The vendor's API key variables, which the agent starts without, so
    /// that it uses the user's sign-in and never bills per token.
    pub key_vars: Vec<String>,
}

impl AgentHost {
    /// What the agent of `kind` needs.
    pub fn of(kind: HarnessKind) -> Self {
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
        }
    }

    /// What the agents of the run `config` need together: its own
    /// harness's and every role harness's.
    pub fn for_run(config: &ModelConfig) -> Self {
        Self::for_run_with(config, Self::of)
    }

    /// [`Self::for_run`], with `of` saying what each kind needs.
    pub fn for_run_with(config: &ModelConfig, of: fn(HarnessKind) -> Self) -> Self {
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
