//! What a sandboxed run lets an agent that keeps the user's `HOME` do
//! (ADR 0054): write its own state folders, never its configuration files,
//! and read its state, which `sandboxDenyRead` cannot cover.

use std::io;
use std::path::{Path, PathBuf};

use tenaz_core::agent_host::{AgentHost, hidden_state};

use super::{Policy, listed_dirs, outermost};

impl Policy {
    /// The policy with what the run's agents need: each of their state
    /// folders that exists is writable, and their configuration files are
    /// protected. Refused when the policy cannot read a state folder.
    pub fn with_agents(mut self, host: &AgentHost) -> io::Result<Self> {
        let state = state_dirs(host);
        refuse_hidden(&self.deny_read, &state)?;
        self.write
            .extend(state.into_iter().filter(|dir| dir.is_dir()));
        self.write = outermost(self.write);
        self.deny_write
            .extend(host.config_files.iter().map(|file| resolved(file)));
        Ok(self)
    }
}

/// Refuses a `sandboxDenyRead` (a comma-separated list, `~` for the home
/// directory) that would hide a state folder of `host` from its agent,
/// whether that folder exists yet or not: as `tenaz run` refuses it in a
/// sandboxed run, for `init` to refuse it first.
pub fn check_agent_state(deny_read: &str, host: &AgentHost) -> io::Result<()> {
    refuse_hidden(&listed_dirs(deny_read), &state_dirs(host))
}

/// The state folders of `host`, resolved as far as they exist.
fn state_dirs(host: &AgentHost) -> Vec<PathBuf> {
    host.state_dirs.iter().map(|dir| resolved(dir)).collect()
}

/// An error when one of `deny_read` is, holds or lies inside one of `state`.
fn refuse_hidden(deny_read: &[PathBuf], state: &[PathBuf]) -> io::Result<()> {
    match hidden_state(deny_read, state) {
        Some((denied, dir)) => Err(io::Error::other(format!(
            "sandboxDenyRead covers {}, and an agent of the run keeps its own state in {}",
            denied.display(),
            dir.display()
        ))),
        None => Ok(()),
    }
}

/// `path` as Seatbelt matches it: its deepest existing folder resolved,
/// with the rest as given (a `..` or a dangling link in the rest is not
/// resolved).
fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|existing| {
            let real = std::fs::canonicalize(existing).ok()?;
            let rest = path.strip_prefix(existing).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent's state folder becomes writable and its configuration file
    /// protected; a state folder that does not exist is not made writable.
    #[test]
    fn an_agent_writes_its_state_but_not_its_configuration() {
        let home = tempfile::tempdir().unwrap();
        let state = std::fs::canonicalize(home.path()).unwrap().join(".agent");
        std::fs::create_dir(&state).unwrap();
        let host = AgentHost {
            state_dirs: vec![state.clone(), home.path().join(".missing")],
            config_files: vec![state.join("config.toml")],
            key_vars: Vec::new(),
        };
        let policy = Policy::default().with_agents(&host).unwrap();
        assert_eq!(policy.write, std::slice::from_ref(&state));
        assert_eq!(policy.deny_write, [state.join("config.toml")]);
        let unchanged = Policy::default().with_agents(&AgentHost::default());
        assert_eq!(unchanged.unwrap(), Policy::default());
    }

    /// A path is resolved as far as it exists: a file, a missing file in
    /// an existing folder, and one whose folder is missing too. On macOS
    /// the temporary directory is reached through `/var`, a link.
    #[test]
    fn a_path_is_resolved_as_far_as_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(dir.path().join("there"), "").unwrap();
        // A link, so that resolving shows wherever the temporary
        // directory itself is reached through none.
        std::fs::create_dir(real.join("target")).unwrap();
        std::os::unix::fs::symlink(real.join("target"), real.join("link")).unwrap();
        for (given, expected) in [
            (dir.path().join("there"), real.join("there")),
            (dir.path().join("not-yet"), real.join("not-yet")),
            (dir.path().join("no-dir/file"), real.join("no-dir/file")),
            (
                dir.path().join("link/new/file"),
                real.join("target/new/file"),
            ),
        ] {
            assert_eq!(resolved(&given), expected, "{}", given.display());
        }
    }

    /// A `sandboxDenyRead` that holds an agent's state folder is refused,
    /// by the run's policy and before it at `init`, also when the folder
    /// does not exist yet (the user has not signed in); one elsewhere is not.
    #[test]
    fn an_unreadable_folder_cannot_hide_an_agent_s_state() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        for state in [".agent", ".not-yet"] {
            let host = AgentHost {
                state_dirs: vec![home.path().join(state)],
                ..AgentHost::default()
            };
            if state == ".agent" {
                std::fs::create_dir(home.path().join(state)).unwrap();
            }
            let denied = home.path().display().to_string();
            let error = check_agent_state(&denied, &host).unwrap_err();
            assert!(
                error.to_string().starts_with("sandboxDenyRead covers "),
                "{error}"
            );
            let policy = Policy {
                deny_read: listed_dirs(&denied),
                ..Policy::default()
            };
            assert!(policy.with_agents(&host).is_err(), "{state}");
            let other = elsewhere.path().display().to_string();
            assert!(check_agent_state(&other, &host).is_ok(), "{state}");
        }
    }
}
