//! A fake run, end to end, against an engine address that answers
//! nothing: it must not reach it at all.

mod common;

use common::tenaz;

/// A run with the fake harness asks its engine nothing, neither its models
/// nor its counters, so the tests do not depend on an engine running on
/// this machine at the default address. The engine's port is bound here
/// and never accepted on: the connections queued on it after the run are
/// every connection the run made.
#[test]
fn a_fake_run_never_reaches_its_engine() {
    let engine = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    engine.set_nonblocking(true).unwrap();
    let port = engine.local_addr().unwrap().port();
    let work = tempfile::tempdir().unwrap();
    let brief = work.path().join("brief.md");
    std::fs::write(&brief, "# Fake brief\n\nBuild four trivial files.\n").unwrap();
    let project = work.path().join("project");
    // With the API and the provider given, `init` asks the engine nothing.
    let init = tenaz()
        .args(["init", "--project"])
        .arg(&project)
        .arg("--brief")
        .arg(&brief)
        .args(["--harness", "fake", "--model", "fake", "--provider", "fake"])
        .args(["--engine", "load-api", "--base-url"])
        .arg(format!("http://127.0.0.1:{port}/v1"))
        .args(common::FAST)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert_eq!(connections(&engine), 0, "init reached the engine");
    let run = tenaz()
        .args(["run", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    assert!(stderr.contains("Run finished: COMPLETE"), "{stderr}");
    assert_eq!(
        connections(&engine),
        0,
        "the run reached the engine\n{stderr}"
    );
}

/// The connections queued on the non-blocking `listener`, taken off it.
/// One whose client closed before it was taken still counts.
fn connections(listener: &std::net::TcpListener) -> usize {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionReset, WouldBlock};
    let mut queued = 0;
    loop {
        match listener.accept() {
            Ok(_) => queued += 1,
            Err(e) if matches!(e.kind(), ConnectionAborted | ConnectionReset) => queued += 1,
            Err(e) if e.kind() == WouldBlock => return queued,
            Err(e) => panic!("cannot count the engine's connections: {e}"),
        }
    }
}
