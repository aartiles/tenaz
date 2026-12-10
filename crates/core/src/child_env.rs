//! The environment variables that hold the keys of a run's endpoints
//! (ADR 0049), which no process a run starts after it reads `run.json`
//! inherits. Tenaz keeps them in its own environment, where the proxy
//! read them, as the workspace has no unsafe code to remove them with.
//! Every process is built by [`command`], which leaves them out; `scripts/check-architecture.sh`
//! refuses `Command::new` anywhere else. A library that starts a process
//! itself, as the ACP one does, starts it through [`env_wrapper_without`].
//!
//! The names are process-wide, as the environment is: a run keeps them
//! out while it holds the [`KeptOut`] guard. A run holds one; guards are
//! counted so that tests running side by side in one process, each with
//! its own guard, do not release each other's names. This module builds
//! commands but starts none.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::sync::{PoisonError, RwLock};

/// Each name kept out, with how many guards keep it.
static KEPT_OUT: RwLock<BTreeMap<String, usize>> = RwLock::new(BTreeMap::new());

/// Keeps its variables out of every process started while it lives.
#[derive(Debug)]
#[must_use = "the variables are kept out only while the guard lives"]
pub struct KeptOut(Vec<String>);

/// Keeps the variables `names` out of every process Tenaz starts, until
/// the guard is dropped.
pub fn keep_out<S: Into<String>>(names: impl IntoIterator<Item = S>) -> KeptOut {
    let names: Vec<String> = names.into_iter().map(Into::into).collect();
    let mut kept = KEPT_OUT.write().unwrap_or_else(PoisonError::into_inner);
    for name in &names {
        *kept.entry(name.clone()).or_default() += 1;
    }
    KeptOut(names)
}

impl Drop for KeptOut {
    fn drop(&mut self) {
        let mut kept = KEPT_OUT.write().unwrap_or_else(PoisonError::into_inner);
        for name in &self.0 {
            if let Some(count) = kept.get_mut(name) {
                *count -= 1;
                if *count == 0 {
                    kept.remove(name);
                }
            }
        }
    }
}

fn kept_out() -> Vec<String> {
    let kept = KEPT_OUT.read().unwrap_or_else(PoisonError::into_inner);
    kept.keys().cloned().collect()
}

/// `program`, to be started without the variables kept out. A variable
/// the caller then sets with `env` is passed: no caller sets a key's.
/// For tokio, convert it with tokio's `Command::from`.
pub fn command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    for name in kept_out() {
        command.env_remove(name);
    }
    command
}

/// The launcher, for `util::wrap_command`, that starts a program
/// without the variables kept out and without `names`, the ones that
/// program alone starts without (an agent's vendor keys, ADR 0054):
/// `/usr/bin/env -u NAME … --`, for a library that sets variables but
/// cannot remove one; empty when neither has any. `env` replaces itself
/// with the program, which keeps its pid and process group. It also
/// removes a variable the library sets on purpose, so `names` should not
/// hold one (`tenaz_acp::AgentEnv::new` sees to it for an agent). It
/// cannot start a program that does not
/// exist, or one that exists but cannot run (a missing interpreter), and
/// exits 127 where a spawn would fail: resolve the program first. Why it
/// failed is then in the program's stderr, not the spawn error.
pub fn env_wrapper_without(names: &[String]) -> Vec<String> {
    let mut all: std::collections::BTreeSet<String> = kept_out().into_iter().collect();
    all.extend(names.iter().cloned());
    wrapper_for(&all.into_iter().collect::<Vec<_>>())
}

/// `/usr/bin/env -u NAME … --` for `names`; empty when there are none.
fn wrapper_for(names: &[String]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let mut wrapper = vec!["/usr/bin/env".to_owned()];
    for name in names {
        wrapper.extend(["-u".to_owned(), name.clone()]);
    }
    wrapper.push("--".to_owned());
    wrapper
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a command leaves `name` out. The names are process-wide:
    /// each test keeps out a name no other test uses.
    fn removed(name: &str) -> bool {
        command("true")
            .get_envs()
            .any(|(n, value)| n == name && value.is_none())
    }

    /// A command is built without a kept-out variable while its guard
    /// lives, and with it again once dropped.
    #[test]
    fn a_variable_is_kept_out_while_its_guard_lives() {
        const NAME: &str = "TENAZ_TEST_CHILD_ENV_KEY";
        let guard = keep_out([NAME]);
        assert!(removed(NAME));
        drop(guard);
        assert!(!removed(NAME));
    }

    /// A variable two guards keep out stays out until both are dropped,
    /// as when two runs, or two tests, overlap.
    #[test]
    fn a_variable_stays_out_while_any_guard_keeps_it() {
        const NAME: &str = "TENAZ_TEST_CHILD_ENV_SHARED_KEY";
        let first = keep_out([NAME]);
        let second = keep_out([NAME]);
        drop(first);
        assert!(removed(NAME));
        drop(second);
        assert!(!removed(NAME));
    }

    /// The launcher names each variable after `-u` and ends its options
    /// before the program; with none, there is no launcher.
    #[test]
    fn the_env_wrapper_leaves_each_variable_out() {
        let names = ["A_KEY".to_owned(), "B_KEY".to_owned()];
        assert_eq!(
            wrapper_for(&names),
            ["/usr/bin/env", "-u", "A_KEY", "-u", "B_KEY", "--"]
        );
        assert!(wrapper_for(&[]).is_empty());
    }

    /// One program's own variables are left out beside the kept-out ones,
    /// each once, and only from its launcher.
    #[test]
    fn a_program_s_own_variables_are_left_out_too() {
        const NAME: &str = "TENAZ_TEST_CHILD_ENV_ALSO_KEY";
        let guard = keep_out([NAME]);
        let also = [NAME.to_owned(), "TENAZ_TEST_VENDOR_KEY".to_owned()];
        let wrapper = env_wrapper_without(&also);
        let left_out: Vec<&str> = wrapper
            .windows(2)
            .filter(|pair| pair[0] == "-u")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(
            left_out.iter().filter(|n| **n == NAME).count(),
            1,
            "{wrapper:?}"
        );
        assert!(left_out.contains(&"TENAZ_TEST_VENDOR_KEY"), "{wrapper:?}");
        assert!(!removed("TENAZ_TEST_VENDOR_KEY"));
        drop(guard);
    }
}
