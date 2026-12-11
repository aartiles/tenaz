//! Helpers for tests of the adapters and the crates above them.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `text` to `path` as an executable, from a child `sh`, for a test
/// that runs it.
///
/// Linux refuses to exec a file that any process holds open for writing
/// ("Text file busy"). Written here with `std::fs::write`, the file is open
/// in the test process for a moment, and a child that another test thread
/// forks in that moment keeps the descriptor until it execs. Written by
/// `sh`, the descriptor is never in the test process.
pub fn write_executable(path: &Path, text: &str) {
    let mut sh = Command::new("sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    // A `sh` that failed closes the pipe early: its status says why.
    // Dropped at the end of the statement, so `cat` reads to the end.
    let _ = sh.stdin.take().unwrap().write_all(text.as_bytes());
    assert!(
        sh.wait().unwrap().success(),
        "cannot write {}",
        path.display()
    );
}

/// Whether process `pid` is gone within `limit`: not running, or a zombie
/// only waiting to be reaped (`kill -0` still succeeds on one of those).
/// A number, so that a pid a test failed to read cannot count as gone.
pub fn gone_within(pid: u32, limit: std::time::Duration) -> bool {
    state_within(pid, limit, |state| {
        state.is_empty() || state.starts_with('Z')
    })
}

/// Whether process `pid` has been reaped within `limit`: gone, not even a
/// zombie.
pub fn reaped_within(pid: u32, limit: std::time::Duration) -> bool {
    state_within(pid, limit, str::is_empty)
}

/// Whether `ps`'s state of process `pid` (empty once it is reaped) is
/// `done` within `limit`.
fn state_within(pid: u32, limit: std::time::Duration, done: impl Fn(&str) -> bool) -> bool {
    let pid = pid.to_string();
    let started = std::time::Instant::now();
    loop {
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .expect("ps runs");
        if done(&state) {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Shell lines that start `sleep 30` in a session of its own that keeps
/// the caller's output open, as a daemon a CLI starts may, and wait until
/// its pid is a line in `pidfile`, written once it has left the caller's
/// process group. They exit 1 after about 5 s if it never does.
pub fn detached_sleep_keeping_output(pidfile: &Path) -> String {
    let pidfile = pidfile.display();
    format!(
        "perl -MPOSIX -e 'POSIX::setsid() or die; open my $f, \">\", shift or die; print $f \"$$\\n\"; close $f; exec @ARGV' '{pidfile}' sleep 30 &\n\
         tries=0; while [ ! -s '{pidfile}' ]; do tries=$((tries+1)); [ $tries -gt 500 ] && {{ echo 'the sleep did not detach' >&2; exit 1; }}; sleep 0.01; done\n"
    )
}

/// Waits up to `limit` for `future`; a stall of the test process uses up
/// at most a twentieth of it. `None` if it did not end.
///
/// `tokio::time::timeout` counts all the time that passes. When the whole
/// test process stalls for longer than its limit (swapped out, or
/// stopped), the deadline has passed when it runs again, before another
/// thread has told the future what happened during the stall: a child's
/// exit or the end of its output, which `async-process` learns on threads
/// of its own. The test then fails though nothing hung. Here the limit is
/// a [`stall_tolerant_sleep`](crate::process::stall_tolerant_sleep), and
/// the future wins when both are ready. The sleep is out of tokio's coop
/// budget, as `timeout`'s is, so a future that spends the budget on every
/// poll is still given up on.
pub async fn within<F: Future>(limit: std::time::Duration, future: F) -> Option<F::Output> {
    let limit = tokio::task::unconstrained(crate::process::stall_tolerant_sleep(limit));
    tokio::select! {
        biased;
        output = future => Some(output),
        () = limit => None,
    }
}

/// Shell lines that start `sleep 30` in a session of its own, as Node's
/// `spawn(..., { detached: true })` does, and wait until it has written
/// its pid to `pidfile`, which it does once it has left the caller's
/// process group. They exit 1 after about 5 s if it never does. A test
/// that leaves one behind runs in a temporary directory of its own: the
/// tests of one binary share Tenaz's pid, and only the project's
/// directory keeps one test's sweep from stopping another's.
pub fn detached_sleep(pidfile: &Path) -> String {
    let pidfile = pidfile.display();
    format!(
        "perl -MPOSIX -e 'POSIX::setsid() or die; open my $f, \">\", shift or die; print $f $$; close $f; exec @ARGV' '{pidfile}' sleep 30 </dev/null >/dev/null 2>&1 &\n\
         tries=0; while [ ! -s '{pidfile}' ]; do tries=$((tries+1)); [ $tries -gt 100 ] && {{ echo 'the sleep did not detach' >&2; exit 1; }}; sleep 0.05; done\n"
    )
}

/// Shell lines that, as Pi's bash tool does, run a command in a session
/// of its own; the command starts `sleep 30` without detaching it and
/// exits, as a check that starts a browser and exits without stopping
/// it. The `sleep` is left, adopted, in a group whose leader is gone
/// (ADR 0051). Its pid is in `pidfile` once the lines end, written only
/// once `sleep` runs: the pipe's end in the child closes when it execs,
/// and a child that cannot exec writes to it. The caveat of
/// [`detached_sleep`] applies.
pub fn orphaned_sleep(pidfile: &Path) -> String {
    let pidfile = pidfile.display();
    format!(
        "perl -MPOSIX -e 'POSIX::setsid() or die; pipe my $r, my $w or die; my $pid = fork() // die; if (!$pid) {{ close $r; exec qw(sleep 30); print $w \"x\"; exit 1 }} close $w; die \"no sleep\" if sysread $r, my $b, 1; open my $f, \">\", shift or die; print $f $pid; close $f' '{pidfile}' </dev/null >/dev/null 2>&1 || {{ echo 'the sleep was not left' >&2; exit 1; }}\n"
    )
}

/// The pid in `pidfile`, killed when dropped, so a failed test leaves
/// nothing running; `None` when there is no pid to read.
#[derive(Debug)]
pub struct KillOnDrop(Option<u32>);

impl KillOnDrop {
    pub fn read(pidfile: &Path) -> Self {
        let pid = std::fs::read_to_string(pidfile)
            .ok()
            .and_then(|t| t.trim().parse().ok());
        Self(pid)
    }

    /// The pid; a test that needs one fails here without it.
    pub fn pid(&self) -> u32 {
        self.0.expect("a pid was written")
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use super::*;

    /// Threads that fork without pause until dropped.
    struct Forkers {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
    }

    impl Forkers {
        fn start(count: usize) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let threads = (0..count)
                .map(|_| {
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            let _ = Command::new("true").status();
                        }
                    })
                })
                .collect();
            Self { stop, threads }
        }
    }

    impl Drop for Forkers {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for thread in self.threads.drain(..) {
                let _ = thread.join();
            }
        }
    }

    /// Other tests fork now and then while one writes its script; here
    /// threads fork without pause. Written with `std::fs::write` instead,
    /// this failed on Linux with "Text file busy" in every run. macOS
    /// does not refuse the exec, so there it passes either way.
    #[test]
    fn an_executable_it_writes_runs_while_other_threads_fork() {
        let dir = tempfile::tempdir().unwrap();
        let _forkers = Forkers::start(4);
        let mut failures = Vec::new();
        for i in 0..200 {
            let path = dir.path().join(format!("script{i}"));
            write_executable(&path, "#!/bin/sh\nexit 0\n");
            match Command::new(&path).status() {
                Ok(status) if status.success() => {}
                other => failures.push(format!("{other:?}")),
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// `ps -o <column>=` of `pid`, trimmed; empty when it is gone.
    fn ps(column: &str, pid: &str) -> String {
        let out = Command::new("ps")
            .args(["-o", &format!("{column}="), "-p", pid])
            .output()
            .expect("ps runs");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// What the sweep tests rely on: the `sleep` runs, does not lead its
    /// group, the group's leader is gone, and its parent, the `perl` that
    /// forked it, is gone too: it was adopted.
    #[test]
    fn an_orphaned_sleep_is_left_in_a_group_whose_leader_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("sleep.pid");
        let mut sh = Command::new("sh")
            .args(["-c", &orphaned_sleep(&pidfile)])
            .spawn()
            .unwrap();
        assert!(sh.wait().unwrap().success());
        let sleep = KillOnDrop::read(&pidfile);
        let pid = sleep.pid().to_string();
        let group = ps("pgid", &pid);
        assert!(!group.is_empty(), "the sleep does not run");
        assert_ne!(group, pid, "the sleep leads its group");
        assert!(ps("pid", &group).is_empty(), "the group's leader runs");
        let parent = ps("comm", &ps("ppid", &pid));
        assert!(!parent.ends_with("perl"), "the sleep was not adopted");
    }

    /// A stall: the clock passes the limit three times over while the
    /// future is not polled, and it is woken only after that, as a child's
    /// exit is once `async-process`'s thread runs again. Polled by hand, so
    /// that each step happens in this order. `tokio::time::timeout` gives
    /// up at the second poll.
    #[tokio::test(start_paused = true)]
    async fn a_stall_longer_than_the_limit_does_not_use_it_up() {
        use std::task::{Context, Poll, Waker};
        let limit = std::time::Duration::from_millis(200);
        let (exit, exited) = tokio::sync::oneshot::channel::<()>();
        let mut waiting = std::pin::pin!(within(limit, exited));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        tokio::time::advance(limit * 3).await;
        assert!(
            waiting.as_mut().poll(&mut cx).is_pending(),
            "within gave up during the stall"
        );
        // The stall used up one of the steps. All but the last of the
        // rest pass, and the exit comes in the last one.
        let slices = crate::process::STALL_SLICES;
        for _ in 0..slices - 2 {
            tokio::time::advance(limit / slices).await;
            assert!(
                waiting.as_mut().poll(&mut cx).is_pending(),
                "the stall used up more than a step"
            );
        }
        exit.send(()).unwrap();
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(Some(Ok(()))));
    }

    #[tokio::test(start_paused = true)]
    async fn a_future_that_never_ends_is_given_up_on_at_the_limit() {
        let limit = std::time::Duration::from_millis(200);
        // 200 ms splits into whole-millisecond slices (`STALL_SLICES` of
        // them), so the paused clock stops exactly at the limit.
        let start = tokio::time::Instant::now();
        let given_up = tokio::time::timeout(limit * 2, within(limit, std::future::pending::<()>()))
            .await
            .expect("within gave up by twice its limit");
        assert_eq!(given_up, None);
        assert_eq!(start.elapsed(), limit);
    }
}
