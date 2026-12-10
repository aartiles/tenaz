//! `tenaz init --final-cycles` end to end: the binary pins the limit in
//! `run.json`.

mod common;

use common::tenaz;

#[test]
fn init_final_cycles_pins_max_final_cycles_in_run_json() {
    let work = tempfile::tempdir().unwrap();
    let brief = work.path().join("brief.md");
    std::fs::write(&brief, "# Brief\n").unwrap();
    let project = work.path().join("project");
    let init = tenaz()
        .args(["init", "--project"])
        .arg(&project)
        .arg("--brief")
        .arg(&brief)
        .args(["--harness", "fake", "--model", "m", "--provider", "p"])
        .args(["--final-cycles", "5"])
        .args(common::FAST)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let ledger: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".tenaz/run.json")).unwrap())
            .unwrap();
    assert_eq!(ledger["params"]["maxFinalCycles"], 5);
}
