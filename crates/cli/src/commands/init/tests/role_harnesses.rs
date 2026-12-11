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

/// A role on Codex needs the vendor's model and its window (each
/// refusal is worded in core's tests); with both, `init` goes on (ADR
/// 0054).
#[test]
fn a_role_on_codex_needs_its_model_and_window() {
    let no_model = plan_error(&["--harness-for", "reviewer=codex"]);
    assert!(
        no_model.contains("needs --model-for reviewer=ID"),
        "{no_model}"
    );
    assert_eq!(
        plan_error(&[
            "--harness-for",
            "reviewer=codex",
            "--model-for",
            "reviewer=gpt-5.5",
            "--context-window-for",
            "reviewer=400000"
        ]),
        ""
    );
}

/// A role on Codex talks to its vendor, never to an endpoint; another
/// role may still have one.
#[test]
fn a_role_on_codex_takes_no_endpoint() {
    // The reviewer has its model, window and endpoint.
    let with_codex = |codex: &[&'static str]| {
        let line: Vec<&'static str> = CLOUD_REVIEWER.iter().chain(codex).copied().collect();
        plan_error(&line)
    };
    assert_eq!(
        with_codex(&["--harness-for", "reviewer=codex"]),
        "--endpoint-for reviewer with --harness-for reviewer=codex: codex talks to its vendor, \
         never to an endpoint"
    );
    assert_eq!(
        with_codex(&[
            "--harness-for",
            "split=codex",
            "--model-for",
            "split=gpt-5.5",
            "--context-window-for",
            "split=400000",
        ]),
        ""
    );
}

/// Codex runs a role, never the whole run: `--harness` does not take it.
#[test]
fn the_run_s_harness_is_never_codex() {
    let error = crate::Cli::try_parse_from(with(&["--harness", "codex"])).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
    assert!(error.to_string().contains("'codex'"), "{error}");
}

/// `init` pins a role on Codex, unmetered as its kind says, with the
/// adapter's version and its model named `codex/<id>`.
#[cfg(unix)]
#[test]
fn init_pins_a_role_on_codex_unmetered() {
    let dir = tempfile::tempdir().unwrap();
    let fx = dir.path().join("fx");
    let adapter = dir.path().join("codex-acp");
    tenaz_adapters::testing::write_executable(&fx, "#!/bin/sh\necho 0.0.18\n");
    tenaz_adapters::testing::write_executable(&adapter, "#!/bin/sh\necho 2.13.0\n");
    let (fx, adapter) = (fx.display().to_string(), adapter.display().to_string());
    let line: Vec<&str> = BASE
        .iter()
        .copied()
        .chain([
            "--fx-bin",
            &fx,
            "--harness-for",
            "reviewer=codex",
            "--codex-bin",
            &adapter,
            "--model-for",
            "reviewer=gpt-5.5",
            "--context-window-for",
            "reviewer=400000",
        ])
        .collect();
    let config = model_config(&plan(&line, None)).unwrap();
    let pinned = &config.role_harnesses[&Role::Reviewer];
    assert_eq!(
        (pinned.kind, pinned.version.as_str()),
        (HarnessKind::Codex, "2.13.0")
    );
    assert!(!config.metered(Role::Reviewer));
    let model = &config.role_models[&Role::Reviewer];
    assert_eq!(
        (model.model.as_str(), model.context_window),
        ("codex/gpt-5.5", 400_000)
    );
}
