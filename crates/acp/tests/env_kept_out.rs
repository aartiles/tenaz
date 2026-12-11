//! An agent is started through `env -u` while Tenaz keeps a variable out
//! (ADR 0049): it does not inherit the variable, and its handshake still
//! succeeds. An agent that does not exist, or cannot be run, still fails
//! to spawn saying why, not as an agent that closed before its handshake.
//! The kept-out names are process-wide: each test keeps out its own, and
//! none that another test's agent reads.

#![cfg(unix)]

use tenaz_acp::AcpHarness;
use tenaz_adapters::testing::write_executable;
use tenaz_core::ports::{Harness, HarnessError, HarnessInfo, SessionModel, SessionSpec};

/// A minimal ACP agent over stdio that writes the names of its
/// environment's variables to `$ENVFILE`.
const AGENT: &str = r#"#!/bin/sh
env | cut -d= -f1 > "$ENVFILE"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | grep -o '"id":[^,}]*' | head -1 | cut -d: -f2)
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"s1"}}\n' "$id" ;;
  esac
done
"#;

fn harness(agent: &std::path::Path, env: Vec<(String, String)>) -> AcpHarness {
    let info = HarnessInfo {
        name: "sh".into(),
        version: "1".into(),
    };
    AcpHarness::subprocess(info, agent, Vec::new(), env)
}

fn spec(cwd: &std::path::Path) -> SessionSpec {
    SessionSpec {
        label: "001-builder-T001".into(),
        role: None,
        cwd: cwd.to_path_buf(),
        persist_dir: None,
        raw_log: None,
        thinking_log: None,
        stderr_log: None,
        model: SessionModel {
            name: "p/m".into(),
            id: "m".into(),
            context_window: 65536,
            supports_images: false,
            thinking: None,
        },
    }
}

#[tokio::test]
async fn an_agent_inherits_no_kept_out_variable() {
    // Cargo sets it for the test: an inherited variable, as a key is.
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    let _kept_out = tenaz_core::child_env::keep_out(["CARGO_PKG_NAME"]);
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent.sh");
    let env_file = dir.path().join("env.txt");
    write_executable(&agent, AGENT);
    let env = vec![("ENVFILE".into(), env_file.display().to_string())];
    let session = harness(&agent, env).open(spec(dir.path())).await;
    session.expect("the handshake succeeds through env -u");

    let names = std::fs::read_to_string(&env_file).unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert!(names.contains(&"ENVFILE"), "{names:?}");
    // The rest of the environment is still inherited.
    assert!(names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    assert!(!names.contains(&"CARGO_PKG_NAME"), "{names:?}");
}

#[tokio::test]
async fn an_agent_that_cannot_be_started_fails_to_spawn_saying_why() {
    let _kept_out = tenaz_core::child_env::keep_out(["TENAZ_TEST_MISSING_AGENT_KEY"]);
    let dir = tempfile::tempdir().unwrap();
    let not_executable = dir.path().join("agent.txt");
    std::fs::write(&not_executable, AGENT).unwrap();
    let not_executable = not_executable.display().to_string();
    let cases = [
        ("/nonexistent/agent", "No such file"),
        ("tenaz-no-such-agent", "No such file"),
        (not_executable.as_str(), "Permission denied"),
    ];
    for (missing, why) in cases {
        let harness = harness(std::path::Path::new(missing), Vec::new());
        let error = harness.open(spec(dir.path())).await.err().unwrap();
        let HarnessError::Spawn(message) = error else {
            panic!("{missing}: {error}");
        };
        assert!(message.contains(why), "{missing}: {message}");
    }
}

/// An agent named without a path is found on the `PATH` its launch sets,
/// and starts through `env -u` too.
#[tokio::test]
async fn an_agent_found_on_the_launch_s_path_inherits_no_kept_out_variable() {
    // Cargo sets it for the test: an inherited variable, as a key is. The
    // other test of this file keeps out another.
    assert!(std::env::var_os("CARGO_PKG_VERSION").is_some());
    let _kept_out = tenaz_core::child_env::keep_out(["CARGO_PKG_VERSION"]);
    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join("env.txt");
    write_executable(&dir.path().join("tenaz-test-agent"), AGENT);
    let path = format!("{}:/usr/bin:/bin", dir.path().display());
    let env = vec![
        ("ENVFILE".into(), env_file.display().to_string()),
        ("PATH".into(), path),
    ];
    let agent = std::path::Path::new("tenaz-test-agent");
    let session = harness(agent, env).open(spec(dir.path())).await;
    session.expect("the agent is found on the launch's PATH");

    let names = std::fs::read_to_string(&env_file).unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert!(names.contains(&"ENVFILE"), "{names:?}");
    assert!(names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    assert!(!names.contains(&"CARGO_PKG_VERSION"), "{names:?}");
}
