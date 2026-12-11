//! A session's agent does not inherit a variable Tenaz keeps out, as it
//! does an endpoint's key (ADR 0049). The kept-out names are process-wide,
//! so this test has a binary of its own: no other test's agent starts
//! while it holds its guard.

use std::time::Duration;

use tenaz_core::ports::{Harness, SessionModel, SessionSpec};
use tenaz_pi::PiLaunch;

#[tokio::test]
async fn a_session_s_agent_inherits_no_endpoint_key() {
    // Cargo sets both for the test: inherited variables, as a key is.
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let _kept_out = tenaz_core::child_env::keep_out(["CARGO_PKG_NAME"]);
    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join("env.txt");
    let harness = PiLaunch::new(env!("CARGO_BIN_EXE_fake-pi"), "fake/fake")
        .env(vec![(
            "FAKE_PI_ENV".to_owned(),
            env_file.display().to_string(),
        )])
        .harness("fake-pi 0.0.1".to_owned());
    let spec = SessionSpec {
        label: "001-builder-T001".into(),
        role: None,
        cwd: dir.path().to_path_buf(),
        persist_dir: None,
        raw_log: None,
        thinking_log: None,
        stderr_log: None,
        model: SessionModel {
            name: "fake/fake".into(),
            id: "fake".into(),
            context_window: 65536,
            supports_images: false,
            thinking: None,
        },
    };
    let mut session = harness.open(spec).await.unwrap();
    assert_eq!(session.close(Duration::from_secs(5)).await.code, Some(0));

    let names = std::fs::read_to_string(&env_file).unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert!(names.contains(&"FAKE_PI_ENV"), "{names:?}");
    // The rest of the environment is still inherited.
    assert!(names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    assert!(!names.contains(&"CARGO_PKG_NAME"), "{names:?}");
}
