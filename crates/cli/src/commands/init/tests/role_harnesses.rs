//! `init --harness-for`: a role in another harness than the run's
//! (ADR 0054).

use super::*;

/// `--harness-for` gives a role another harness; its executable comes
/// from its own `--*-bin` flag, is pinned by kind, and the command line
/// gives both back (ADR 0054).
#[test]
fn init_pins_a_role_s_harness_and_its_executable() {
    let line = with(&[
        "--harness",
        "pi",
        "--harness-for",
        "reviewer=opencode",
        "--opencode-bin",
        "/opt/opencode",
    ]);
    let plan = plan(&line, None);
    assert_eq!(
        plan.role_harnesses,
        BTreeMap::from([(Role::Reviewer, HarnessKind::OpenCode)])
    );
    let pinned = launch(&plan).unwrap();
    assert_eq!(
        pinned.harness_bins,
        BTreeMap::from([(HarnessKind::OpenCode, "/opt/opencode".to_owned())])
    );
    assert_eq!(pinned.harness_bin, None);
    let command = init_args(&line).command_line();
    assert!(
        command
            .contains("--harness pi --harness-for reviewer=opencode --opencode-bin /opt/opencode"),
        "{command}"
    );
}

/// A role's harness that would not see the `--mcp` servers stops `init`,
/// as the run's would.
#[test]
fn the_plan_refuses_mcp_servers_a_role_s_harness_would_not_see() {
    let why = plan_error(&["--harness-for", "reviewer=pi", "--mcp", "b=http://h/"]);
    assert!(
        why.ends_with("; drop --mcp or run reviewer in another harness"),
        "{why}"
    );
}

/// The generic agent needs its command for a role too, named by the
/// flag that chose it.
#[test]
fn a_role_on_the_generic_agent_needs_its_command() {
    assert_eq!(
        plan_error(&["--harness-for", "reviewer=acp"]),
        "--harness-for reviewer=acp needs --acp-bin <command>"
    );
    assert_eq!(
        plan_error(&["--harness-for", "reviewer=acp", "--acp-bin", "/opt/acp"]),
        ""
    );
}

/// A role's harness given no `--*-bin` is found on PATH: nothing is
/// pinned for it.
#[test]
fn a_role_s_harness_without_its_flag_pins_no_executable() {
    let line = with(&["--harness-for", "reviewer=opencode"]);
    let pinned = launch(&plan(&line, None)).unwrap();
    assert!(pinned.harness_bins.is_empty());
}
