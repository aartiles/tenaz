use tenaz_core::ledger::{HarnessKind, JournalRecord, Ledger};
use tenaz_core::project::Project;
use tenaz_core::role::Role;
use tenaz_core::role_repin::{RolePins, RoleRepin};

use super::{RunJson, on_pi_after};
use crate::commands::run::tests::{opencode_reviewer, run_args};

/// `ledger` with the roles `line` moves, and the moves.
fn moved(
    line: &[&str],
    ledger: &mut Ledger,
) -> anyhow::Result<Vec<tenaz_core::role_repin::RoleRepin>> {
    let args = run_args(line);
    let mut repinned = args.repin(ledger)?.expect("a move");
    args.pin_versions(ledger, &mut repinned)?;
    ledger.config = repinned.config;
    Ok(repinned.changes)
}

/// The flags reach the move: the run's harness brings a role back.
#[test]
fn run_brings_a_role_back_to_the_run_s_harness() {
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    let changes = moved(
        &["tenaz", "run", "--harness-for", "reviewer=fx"],
        &mut ledger,
    )
    .unwrap();
    assert!(ledger.config.role_harnesses.is_empty());
    assert_eq!(changes.len(), 1, "{changes:?}");
}

/// All three flags reach the move: harness, model and window.
#[test]
fn run_moves_a_role_with_its_model_and_window() {
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "replan=opencode",
        "--model-for",
        "replan=big",
        "--context-window-for",
        "replan=200000",
    ];
    moved(&line, &mut ledger).unwrap();
    let model = &ledger.config.role_models[&Role::Replan];
    assert_eq!((model.id.as_str(), model.context_window), ("big", 200_000));
    assert_eq!(
        ledger.config.role_harnesses[&Role::Replan].kind,
        HarnessKind::OpenCode
    );
}

/// A move `init` would refuse is refused: Codex without its model.
#[test]
fn run_refuses_a_move_init_would_refuse() {
    let ledger = opencode_reviewer(HarnessKind::Fx);
    let line = ["tenaz", "run", "--harness-for", "reviewer=codex"];
    let why = run_args(&line).repin(&ledger).unwrap_err();
    assert!(
        why.to_string().contains("needs --model-for reviewer=ID"),
        "{why}"
    );
}

#[test]
fn run_without_role_flags_moves_nothing() {
    let ledger = opencode_reviewer(HarnessKind::Fx);
    assert!(
        run_args(&["tenaz", "run"])
            .repin(&ledger)
            .unwrap()
            .is_none()
    );
}

/// A harness the run has not pinned is pinned at the version its binary
/// answers.
#[test]
fn run_pins_a_new_harness_at_its_binary_s_version() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("qwen");
    tenaz_adapters::testing::write_executable(&bin, "#!/bin/sh\necho 9.9.9\n");
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    let bin = bin.to_str().unwrap();
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "reviewer=qwen",
        "--qwen-bin",
        bin,
    ];
    moved(&line, &mut ledger).unwrap();
    assert_eq!(
        ledger.config.role_harnesses[&Role::Reviewer].version,
        "9.9.9"
    );
}

/// The generic agent has no name to find on PATH: it needs its command.
#[test]
fn run_moves_a_role_to_the_generic_agent_only_with_its_command() {
    let ledger = opencode_reviewer(HarnessKind::Fx);
    let line = ["tenaz", "run", "--harness-for", "reviewer=acp"];
    let why = run_args(&line).repin(&ledger).unwrap_err();
    assert_eq!(
        why.to_string(),
        "--harness-for reviewer=acp needs --acp-bin <command>"
    );
}

/// Every check comes before a new agent is asked its version: a model
/// given two windows is refused though the new agent's binary does not
/// exist, and nothing is saved.
#[test]
fn run_checks_a_move_before_asking_a_new_agent_its_version() {
    let (_dir, project, loaded) = a_saved_run();
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "replan=qwen",
        "--qwen-bin",
        "/nonexistent",
        "--model-for",
        "replan=big",
        "--context-window-for",
        "replan=1000",
        "--model-for",
        "split=big",
        "--context-window-for",
        "split=2000",
    ];
    let mut ledger = loaded.clone();
    let why = super::super::save_flags(&run_args(&line), &project, &mut ledger).unwrap_err();
    assert!(why.to_string().contains("different windows"), "{why}");
    assert_eq!(project.load_ledger().unwrap(), loaded);
    assert!(records(&project).is_empty());
}

/// A window left with no room for the run's `maxOutputTokens` is refused,
/// as at init.
#[test]
fn run_refuses_a_window_too_small_for_the_output_limit() {
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    ledger.params.max_output_tokens = std::num::NonZeroU64::new(16_000);
    let line = [
        "tenaz",
        "run",
        "--model-for",
        "replan=big",
        "--context-window-for",
        "replan=8000",
    ];
    let why = run_args(&line).repin(&ledger).unwrap_err();
    assert!(why.to_string().contains("maxOutputTokens"), "{why}");
}

/// A harness the run already pinned keeps its version: its binary is not
/// run again.
#[test]
fn run_keeps_the_version_of_a_harness_it_pinned() {
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "split=opencode",
        "--opencode-bin",
        "/nonexistent",
    ];
    moved(&line, &mut ledger).unwrap();
    assert_eq!(ledger.config.role_harnesses[&Role::Split].version, "1");
}

/// A project with `ledger` saved, kept with its directory.
fn saved(ledger: &Ledger) -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::new(dir.path());
    project.save_ledger(ledger).unwrap();
    (dir, project)
}

fn records(project: &Project) -> Vec<JournalRecord> {
    project.journal().into_iter().map(|e| e.record).collect()
}

/// `line`'s move saved on `project`, read as `loaded`.
fn save_line(project: &Project, loaded: &Ledger, line: &[&str]) -> anyhow::Result<()> {
    let args = run_args(line);
    let repinned = args.repin(loaded)?.expect("a move");
    let mut ledger = loaded.clone();
    let run_json = RunJson {
        loaded,
        ledger: &mut ledger,
    };
    args.save_move(project, run_json, repinned)
}

/// A run whose reviewer is in `OpenCode`, saved in a project kept with
/// its directory.
fn a_saved_run() -> (tempfile::TempDir, Project, Ledger) {
    let loaded = opencode_reviewer(HarnessKind::Fx);
    let (dir, project) = saved(&loaded);
    (dir, project, loaded)
}

const BRING_BACK: [&str; 4] = ["tenaz", "run", "--harness-for", "reviewer=fx"];

/// A move is saved with its `roles-changed` record.
#[test]
fn a_move_is_saved_with_its_record() {
    let (_dir, project, loaded) = a_saved_run();
    save_line(&project, &loaded, &BRING_BACK).unwrap();
    let config = project.load_ledger().unwrap().config;
    assert!(config.role_harnesses.is_empty());
    let brought_back = RoleRepin {
        role: Role::Reviewer,
        from: RolePins {
            harness: Some(HarnessKind::OpenCode),
            model: None,
            window: None,
        },
        to: RolePins {
            harness: None,
            model: None,
            window: None,
        },
    };
    assert_eq!(
        records(&project),
        [JournalRecord::RolesChanged {
            roles: vec![brought_back]
        }]
    );
}

/// While another run holds the project, a move is refused before a new
/// agent is asked its version (its binary does not exist), and neither
/// `run.json` nor the journal changes.
#[test]
fn a_move_is_refused_while_another_run_works() {
    let (_dir, project, loaded) = a_saved_run();
    let _other = project.lock_run().unwrap().unwrap();
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "reviewer=qwen",
        "--qwen-bin",
        "/nonexistent",
    ];
    let why = save_line(&project, &loaded, &line).unwrap_err();
    assert!(
        why.to_string().contains("Another tenaz run is working"),
        "{why}"
    );
    assert_eq!(project.load_ledger().unwrap(), loaded);
    assert!(records(&project).is_empty());
}

/// A `run.json` that changed after `tenaz run` read it, as when another
/// run ended in between, is not overwritten.
#[test]
fn a_move_is_refused_over_a_run_json_that_changed() {
    let (_dir, project, loaded) = a_saved_run();
    let mut ended = loaded.clone();
    ended.runner_version = "other".into();
    project.save_ledger(&ended).unwrap();
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "reviewer=qwen",
        "--qwen-bin",
        "/nonexistent",
    ];
    let why = save_line(&project, &loaded, &line).unwrap_err();
    assert!(why.to_string().contains("run.json changed"), "{why}");
    assert_eq!(project.load_ledger().unwrap(), ended);
    assert!(records(&project).is_empty());
}

/// When the journal cannot take the record, `run.json` is put back.
#[test]
fn a_move_whose_record_cannot_be_written_is_undone() {
    let (_dir, project, loaded) = a_saved_run();
    std::fs::create_dir_all(project.root().join(".tenaz/journal.jsonl")).unwrap();
    let why = save_line(&project, &loaded, &BRING_BACK).unwrap_err();
    assert!(
        format!("{why:#}").contains("run.json is as it was"),
        "{why:#}"
    );
    assert_eq!(project.load_ledger().unwrap(), loaded);
}

/// When Pi's models.json applies to a moved role's model: the run or a
/// role on Pi once the move is made.
#[test]
fn pi_s_models_apply_when_pi_runs_a_role_after_the_move() {
    use std::collections::BTreeMap;
    use tenaz_core::role_repin::Move;
    let on_pi = Move {
        harness: Some(HarnessKind::Pi),
        model: None,
    };
    let off = Move::default();
    let reviewer_on_pi = |run| {
        let mut ledger = opencode_reviewer(run);
        ledger
            .config
            .role_harnesses
            .get_mut(&Role::Reviewer)
            .unwrap()
            .kind = HarnessKind::Pi;
        ledger.config
    };
    let cases = [
        (
            "the run on Pi",
            reviewer_on_pi(HarnessKind::Pi),
            BTreeMap::new(),
            true,
        ),
        (
            "a role staying on Pi",
            reviewer_on_pi(HarnessKind::Fx),
            [(Role::Split, off.clone())].into(),
            true,
        ),
        (
            "the only Pi role moved off",
            reviewer_on_pi(HarnessKind::Fx),
            [(Role::Reviewer, off)].into(),
            false,
        ),
        (
            "a role moved to Pi",
            opencode_reviewer(HarnessKind::Fx).config,
            [(Role::Split, on_pi)].into(),
            true,
        ),
    ];
    for (case, config, picks, expected) in cases {
        assert_eq!(on_pi_after(&config, &picks), expected, "{case}");
    }
}

/// A move to a harness that would not see the pinned MCP servers names
/// the --harness-for as a way out.
#[test]
fn a_move_out_of_sight_of_the_mcp_servers_names_its_flag() {
    let mut ledger = opencode_reviewer(HarnessKind::Fx);
    ledger.launch.mcp_servers = [("old".to_owned(), "http://o/".to_owned())].into();
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "split=dsh",
        "--dsh-bin",
        "/nonexistent",
    ];
    let args = run_args(&line);
    let repinned = args.repin(&ledger).unwrap().expect("a move");
    ledger.config = repinned.config;
    let why = args.launch_for(&ledger).unwrap_err();
    assert!(
        why.to_string().contains("leave out the --harness-for"),
        "{why}"
    );
}

/// A move a launch check refuses saves nothing: here the moved role's
/// harness would not see the pinned MCP servers.
#[test]
fn a_move_a_launch_check_refuses_saves_nothing() {
    let (_dir, project, mut loaded) = a_saved_run();
    loaded.launch.mcp_servers = [("old".to_owned(), "http://o/".to_owned())].into();
    project.save_ledger(&loaded).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dsh = dir.path().join("dsh");
    tenaz_adapters::testing::write_executable(&dsh, "#!/bin/sh\necho 1.0.0\n");
    let line = [
        "tenaz",
        "run",
        "--harness-for",
        "split=dsh",
        "--dsh-bin",
        dsh.to_str().unwrap(),
    ];
    let mut ledger = loaded.clone();
    let why = super::super::save_flags(&run_args(&line), &project, &mut ledger).unwrap_err();
    assert!(
        why.to_string().contains("leave out the --harness-for"),
        "{why}"
    );
    assert_eq!(project.load_ledger().unwrap(), loaded);
    assert!(records(&project).is_empty());
}

/// Launch flags alone are not saved over a `run.json` that changed since
/// it was read.
#[test]
fn launch_flags_do_not_save_over_a_changed_run_json() {
    let (_dir, project, loaded) = a_saved_run();
    let mut ended = loaded.clone();
    ended.runner_version = "other".into();
    project.save_ledger(&ended).unwrap();
    let mut ledger = loaded.clone();
    let why = super::super::save_flags(
        &run_args(&["tenaz", "run", "--no-mcp"]),
        &project,
        &mut ledger,
    )
    .unwrap_err();
    assert!(why.to_string().contains("run.json changed"), "{why}");
    assert_eq!(project.load_ledger().unwrap(), ended);
}

/// Launch flags alone are not saved while another run works on the
/// project.
#[test]
fn launch_flags_are_not_saved_while_another_run_works() {
    let (_dir, project, loaded) = a_saved_run();
    let _other = project.lock_run().unwrap().unwrap();
    let mut ledger = loaded.clone();
    let why = super::super::save_flags(
        &run_args(&["tenaz", "run", "--no-mcp"]),
        &project,
        &mut ledger,
    )
    .unwrap_err();
    assert!(
        why.to_string().contains("Another tenaz run is working"),
        "{why}"
    );
    assert_eq!(project.load_ledger().unwrap(), loaded);
}
