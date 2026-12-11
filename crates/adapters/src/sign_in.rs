//! Asks a subscription agent's own CLI how the user is signed in (ADR
//! 0054): `codex login status` for Codex. It never signs in, never reads
//! the credentials, and keeps none of what the CLI prints: only how it
//! reads.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use tenaz_core::agent_host::{AgentHost, UserHome};
use tenaz_core::ledger::HarnessKind;
use tenaz_core::ports::SignInCheck;
use tenaz_core::sign_in::{SignIn, SignInError, read_codex_status};
use tokio::io::{AsyncRead, AsyncReadExt as _};

use crate::process::{kill_group, tokio_command};

/// How long a CLI has to answer, by default.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// The vendors' CLIs: Codex CLI, started without the variables its agent
/// starts without (its API keys, a relative `CODEX_HOME`), so that it
/// answers for the sign-in the agent will use.
#[derive(Clone, Debug)]
pub struct VendorCli {
    pub codex: PathBuf,
    pub codex_unset: Vec<String>,
    /// How long each CLI has to answer.
    pub timeout: Duration,
}

impl VendorCli {
    /// The CLIs on PATH, for the user whose home is `home`: `codex`,
    /// started without what Codex's agent starts without.
    pub fn new(home: &UserHome) -> Self {
        Self {
            codex: PathBuf::from("codex"),
            codex_unset: AgentHost::of(HarnessKind::Codex, home).key_vars,
            timeout: TIMEOUT,
        }
    }

    /// What `codex login status` says, or no answer once `deadline`
    /// passes, while it runs or while its output is read. Its whole
    /// process group is stopped when it ends, so what it left running
    /// neither stays nor holds its output open.
    async fn codex(&self, deadline: impl Future<Output = ()>) -> Result<SignIn, SignInError> {
        let mut command = tokio_command(&self.codex);
        command
            .args(["login", "status"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // In a group of its own, so that what it starts (npm's `codex`
            // starts Codex's binary) is stopped with it.
            .process_group(0)
            .kill_on_drop(true);
        for name in &self.codex_unset {
            command.env_remove(name);
        }
        let program = self.codex.display().to_string();
        let cannot_run = |error: std::io::Error| SignInError::CannotRun {
            program: program.clone(),
            why: error.to_string(),
        };
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                SignInError::NotInstalled {
                    program: program.clone(),
                    why: error.to_string(),
                }
            } else {
                cannot_run(error)
            }
        })?;
        let group = child.id();
        // Read while it runs, so that a full pipe never stops it.
        let mut stdout = tokio::spawn(read_all(child.stdout.take()));
        let mut stderr = tokio::spawn(read_all(child.stderr.take()));
        tokio::pin!(deadline);
        let exited = tokio::select! {
            // An exit and a deadline both ready: the answer counts.
            biased;
            status = child.wait() => Some(status),
            () = &mut deadline => None,
        };
        // The group first: its id is held while the leader runs and, once
        // it has exited, while what it left is still in the group.
        if let Some(group) = group {
            kill_group(group).await;
        }
        let read = match exited {
            // Killed without waiting: a process stuck in the kernel would
            // outlast the deadline; it is reaped when it goes.
            None => {
                let _ = child.start_kill();
                None
            }
            Some(Err(error)) => {
                stdout.abort();
                stderr.abort();
                return Err(cannot_run(error));
            }
            // What left its group can still hold the output open.
            Some(Ok(status)) => tokio::select! {
                read = async { ((&mut stdout).await, (&mut stderr).await) } => Some((status, read)),
                () = &mut deadline => None,
            },
        };
        let Some((status, (stdout, stderr))) = read else {
            stdout.abort();
            stderr.abort();
            return Err(SignInError::NoAnswer);
        };
        // Codex prints its answer to stderr; stdout is read too, each on
        // lines of its own.
        let said = [
            stdout.unwrap_or_default(),
            b"\n".to_vec(),
            stderr.unwrap_or_default(),
        ]
        .concat();
        read_codex_status(status.success(), &String::from_utf8_lossy(&said))
    }
}

/// All of `stream`, or what was read of it before it failed.
async fn read_all(stream: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut read = Vec::new();
    if let Some(mut stream) = stream {
        let _ = stream.read_to_end(&mut read).await;
    }
    read
}

#[async_trait]
impl SignInCheck for VendorCli {
    async fn sign_in(&self, kind: HarnessKind) -> Result<SignIn, SignInError> {
        match kind {
            HarnessKind::Codex => self.codex(tokio::time::sleep(self.timeout)).await,
            HarnessKind::Fx
            | HarnessKind::Pi
            | HarnessKind::OpenCode
            | HarnessKind::Qwen
            | HarnessKind::Dsh
            | HarnessKind::Acp
            | HarnessKind::Fake => Err(SignInError::NoCheck),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{
        KillOnDrop, detached_sleep_keeping_output, gone_within, reaped_within, within,
        write_executable,
    };

    /// Codex CLI as a script that says `script` to `login status`.
    fn codex(dir: &std::path::Path, script: &str, unset: &[&str]) -> VendorCli {
        let path = dir.join("codex");
        write_executable(&path, &format!("#!/bin/sh\n{script}\n"));
        VendorCli {
            codex: path,
            codex_unset: unset.iter().map(|n| (*n).to_owned()).collect(),
            timeout: TIMEOUT,
        }
    }

    /// What Codex CLI says, on stderr as it prints it or on stdout, is
    /// read as its sign-in; one that does not start says whether it is
    /// missing or cannot run.
    #[tokio::test]
    async fn codex_cli_says_how_the_user_is_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            (
                r#"[ "$1 $2" = "login status" ] && echo 'Logged in using ChatGPT' >&2"#,
                Ok(SignIn::Subscription),
            ),
            ("echo 'Not logged in' >&2; exit 1", Ok(SignIn::Out)),
            ("echo 'Logged in using ChatGPT'", Ok(SignIn::Subscription)),
        ];
        for (script, expected) in cases {
            let cli = codex(dir.path(), script, &[]);
            assert_eq!(cli.sign_in(HarnessKind::Codex).await, expected, "{script}");
        }
        let missing = VendorCli {
            codex: dir.path().join("no-such-codex"),
            ..codex(dir.path(), "", &[])
        };
        let error = missing.sign_in(HarnessKind::Codex).await.unwrap_err();
        assert!(matches!(error, SignInError::NotInstalled { .. }), "{error}");
        // There, but not runnable: not a missing CLI.
        let not_runnable = dir.path().join("not-runnable");
        std::fs::write(&not_runnable, "").unwrap();
        let denied = VendorCli {
            codex: not_runnable,
            ..codex(dir.path(), "", &[])
        };
        let error = denied.sign_in(HarnessKind::Codex).await.unwrap_err();
        assert!(matches!(error, SignInError::CannotRun { .. }), "{error}");
    }

    /// Waits until the file `path` holds a whole line.
    async fn written(path: &std::path::Path) {
        while !std::fs::read_to_string(path).is_ok_and(|text| text.ends_with('\n')) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Codex CLI as a script that starts a `sleep` in its group, writes the
    /// sleep's pid, then runs `rest`.
    fn leaving_a_sleep(dir: &std::path::Path, rest: &str) -> (VendorCli, std::path::PathBuf) {
        let pid = dir.join("pid");
        let script = format!("sleep 30 &\necho $! > '{}'\n{rest}", pid.display());
        (codex(dir, &script, &[]), pid)
    }

    fn pid_in(path: &std::path::Path) -> u32 {
        std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// A CLI that has not answered by the deadline is no answer, and what
    /// it started is stopped with it.
    #[tokio::test]
    async fn a_cli_that_does_not_answer_in_time_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, pid) = leaving_a_sleep(dir.path(), "wait");
        // The deadline passes once the sleep has started. After it, Tenaz
        // still waits for `kill`: a stall of the test process does not
        // fail the test, and a check that never returns fails it.
        let read = within(Duration::from_secs(20), cli.codex(written(&pid))).await;
        let _sleep = KillOnDrop::read(&pid);
        assert_eq!(read.expect("no wait for ever"), Err(SignInError::NoAnswer));
        assert!(
            gone_within(pid_in(&pid), Duration::from_secs(5)),
            "the sleep it started"
        );
    }

    /// A CLI that answers and leaves something running that holds its
    /// output open is read when it exits, and what it left is stopped.
    #[tokio::test]
    async fn a_cli_that_leaves_a_process_behind_is_read_when_it_exits() {
        let dir = tempfile::tempdir().unwrap();
        let (cli, pid) = leaving_a_sleep(dir.path(), "echo 'Logged in using ChatGPT' >&2");
        let never = std::future::pending::<()>();
        // Without the group stopped, its output would stay open 30 s.
        let read = within(Duration::from_secs(20), cli.codex(never)).await;
        let _sleep = KillOnDrop::read(&pid);
        assert_eq!(read.expect("read when it exits"), Ok(SignIn::Subscription));
        assert!(
            gone_within(pid_in(&pid), Duration::from_secs(5)),
            "the sleep it left"
        );
    }

    /// A CLI that answers but leaves, outside its group, something that
    /// holds its output open is no answer once the deadline passes, not a
    /// wait for ever.
    #[tokio::test]
    async fn output_held_open_from_outside_the_group_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let exited = dir.path().join("exited");
        let script = format!(
            "{}echo 'Logged in using ChatGPT' >&2\necho $$ > '{}'",
            detached_sleep_keeping_output(&pid),
            exited.display()
        );
        let cli = codex(dir.path(), &script, &[]);
        // The deadline passes once the CLI has been reaped, which only
        // Tenaz's wait for it does: its exit is seen, and its output is
        // what the deadline stops.
        let after_exit = async {
            written(&exited).await;
            let cli = pid_in(&exited);
            let reaped =
                tokio::task::spawn_blocking(move || reaped_within(cli, Duration::from_secs(10)));
            assert!(reaped.await.unwrap(), "the CLI is reaped");
        };
        let read = within(Duration::from_secs(20), cli.codex(after_exit)).await;
        let _sleep = KillOnDrop::read(&pid);
        assert_eq!(read.expect("no wait for ever"), Err(SignInError::NoAnswer));
    }

    /// An answer on stdout without a final newline is not run into one on
    /// stderr.
    #[tokio::test]
    async fn the_two_streams_are_read_apart() {
        let dir = tempfile::tempdir().unwrap();
        let script = "printf 'note'; echo 'Logged in using ChatGPT' >&2";
        let cli = codex(dir.path(), script, &[]);
        assert_eq!(
            cli.sign_in(HarnessKind::Codex).await,
            Ok(SignIn::Subscription)
        );
    }

    /// On PATH, Codex CLI drops what its agent drops: `OpenAI`'s keys, and
    /// a relative `CODEX_HOME`.
    #[test]
    fn codex_cli_drops_what_codex_s_agent_drops() {
        let relative = |name: &str| (name == "CODEX_HOME").then(|| "codex".to_owned());
        let cli = VendorCli::new(&UserHome::new(Some("/u".into()), relative));
        assert_eq!(cli.codex, PathBuf::from("codex"));
        assert_eq!(
            cli.codex_unset,
            ["CODEX_API_KEY", "OPENAI_API_KEY", "CODEX_HOME"]
        );
    }

    /// Codex CLI starts without the variables it is to drop.
    #[tokio::test]
    async fn codex_cli_starts_without_the_agent_s_dropped_variables() {
        let dir = tempfile::tempdir().unwrap();
        // HOME is always set here; the script is signed in only without it.
        let script = r#"[ -z "${HOME+set}" ] && echo 'Logged in using ChatGPT' >&2 || exit 1"#;
        let cli = codex(dir.path(), script, &["HOME"]);
        assert_eq!(
            cli.sign_in(HarnessKind::Codex).await,
            Ok(SignIn::Subscription)
        );
    }
}
