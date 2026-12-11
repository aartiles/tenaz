//! `tenaz run` with a `run.json` edited by hand: it checks the pins
//! as `init` does before anything starts (ADR 0054).

mod common;

use common::tenaz;

/// A `run.json` edited to pin a role to the scripted harness, which
/// `init` refuses, is refused by `tenaz run` before anything starts: a
/// real run would otherwise script that role's sessions (ADR 0054).
#[test]
fn run_refuses_a_run_json_with_a_role_on_the_scripted_harness() {
    let work = tempfile::tempdir().unwrap();
    let brief = work.path().join("brief.md");
    std::fs::write(&brief, "# Fake brief\n\nBuild four trivial files.\n").unwrap();
    let project = work.path().join("project");
    let init = tenaz()
        .args(["init", "--project"])
        .arg(&project)
        .arg("--brief")
        .arg(&brief)
        .args(["--harness", "fake", "--model", "fake", "--provider", "fake"])
        .args(common::FAST)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let run_json = project.join(".tenaz/run.json");
    let mut ledger: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&run_json).unwrap()).unwrap();
    ledger["config"]["harness"] = "opencode".into();
    ledger["config"]["roleHarnesses"] =
        serde_json::json!({"reviewer": {"kind": "fake", "version": "1"}});
    std::fs::write(&run_json, ledger.to_string()).unwrap();
    let run = tenaz()
        .args(["run", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(!run.status.success(), "{stderr}");
    assert!(
        stderr.contains(
            "run.json: --harness-for reviewer=fake: the scripted harness runs a whole run or none"
        ),
        "{stderr}"
    );
}
