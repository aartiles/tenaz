use super::*;
use crate::role_models::RoleModel;

/// A run on `OpenCode` with the reviewer and the split in Codex, as `init`
/// pins them.
fn started() -> ModelConfig {
    let codex = |role| {
        let pin = RoleHarness {
            kind: HarnessKind::Codex,
            version: "codex-acp 2.13.0".into(),
        };
        (role, pin)
    };
    let gpt = |role| {
        let model = RoleModel {
            model: "codex/gpt-5.5".into(),
            id: "gpt-5.5".into(),
            context_window: 400_000,
            input: vec!["text".into()],
        };
        (role, model)
    };
    ModelConfig {
        harness: HarnessKind::OpenCode,
        harness_version: "2.5.1".into(),
        model: "sushi/flash".into(),
        provider: Some("sushi".into()),
        id: "flash".into(),
        base_url: None,
        context_window: 131_072,
        input: vec!["text".into()],
        thinking: None,
        role_models: [gpt(Role::Reviewer), gpt(Role::Split)].into(),
        role_thinking: BTreeMap::new(),
        endpoints: crate::endpoints::Endpoints::default(),
        role_harnesses: [codex(Role::Reviewer), codex(Role::Split)].into(),
    }
}

fn strings(raw: &[&str]) -> Vec<String> {
    raw.iter().map(|s| (*s).to_owned()).collect()
}

/// The `--harness-for`, `--model-for` and `--context-window-for` values
/// of a `tenaz run` line.
#[derive(Clone, Copy, Default)]
struct Line<'a> {
    harnesses: &'a [&'a str],
    models: &'a [&'a str],
    windows: &'a [&'a str],
}

/// The picks of `line` on `config`.
fn picks_of(config: &ModelConfig, line: Line<'_>) -> Result<BTreeMap<Role, Move>, RepinError> {
    let (harnesses, models, windows) = (
        strings(line.harnesses),
        strings(line.models),
        strings(line.windows),
    );
    let flags = RepinFlags {
        harnesses: &harnesses,
        models: &models,
        windows: &windows,
    };
    picks(flags, config)
}

/// `config` repinned by `line`, with no new harness to version and
/// nothing known of a model.
fn repinned(config: &ModelConfig, line: Line<'_>) -> Result<Repinned, RepinError> {
    let picks = picks_of(config, line)?;
    plan(config, &picks, |_| Known::default())
}

fn pins(harness: Option<HarnessKind>, model: Option<&str>, window: Option<u64>) -> RolePins {
    RolePins {
        harness,
        model: model.map(str::to_owned),
        window,
    }
}

const GPT: (Option<HarnessKind>, Option<&str>, Option<u64>) = (
    Some(HarnessKind::Codex),
    Some("codex/gpt-5.5"),
    Some(400_000),
);

fn on_gpt() -> RolePins {
    pins(GPT.0, GPT.1, GPT.2)
}

/// Naming the run's harness brings a role back to the run's harness and
/// model, and says so.
#[test]
fn the_run_s_harness_brings_a_role_back() {
    let next = repinned(
        &started(),
        Line {
            harnesses: &["reviewer=opencode"],
            models: &[],
            windows: &[],
        },
    )
    .unwrap();
    assert!(!next.config.role_harnesses.contains_key(&Role::Reviewer));
    assert!(!next.config.role_models.contains_key(&Role::Reviewer));
    assert!(
        next.config.role_harnesses.contains_key(&Role::Split),
        "the split stays"
    );
    assert_eq!(
        next.changes,
        [RoleRepin {
            role: Role::Reviewer,
            from: on_gpt(),
            to: pins(None, None, None),
        }]
    );
}

/// A role moves to Codex with its model and window, and keeps the
/// version the run pinned for Codex, whatever `versions` says.
#[test]
fn a_role_moves_to_a_harness_the_run_pinned() {
    let config = started();
    let picks = picks_of(
        &config,
        Line {
            harnesses: &["replan=codex"],
            models: &["replan=gpt-5.5"],
            windows: &["replan=400000"],
        },
    )
    .unwrap();
    let mut next = plan(&config, &picks, |_| Known::default()).unwrap();
    assert!(next.new_kinds.is_empty());
    next.pin(&[(HarnessKind::Codex, "other".to_owned())].into())
        .unwrap();
    assert_eq!(
        next.config.role_harnesses[&Role::Replan].version,
        "codex-acp 2.13.0"
    );
    assert_eq!(
        next.config.role_models[&Role::Replan].model,
        "codex/gpt-5.5"
    );
    assert_eq!(
        next.changes,
        [RoleRepin {
            role: Role::Replan,
            from: pins(None, None, None),
            to: on_gpt(),
        }]
    );
}

/// A model on the run's harness is served by the run's provider, with
/// what `known` says of it, else the run's window and inputs.
#[test]
fn a_model_on_the_run_s_harness_takes_the_run_s_provider() {
    let config = started();
    let picks = picks_of(
        &config,
        Line {
            harnesses: &[],
            models: &["builder=pro", "replan=mini"],
            windows: &[],
        },
    )
    .unwrap();
    let known = |id: &str| Known {
        context_window: (id == "mini").then_some(32_768),
        input: None,
    };
    let next = plan(&config, &picks, known).unwrap();
    let builder = &next.config.role_models[&Role::Builder];
    assert_eq!(builder.model, "sushi/pro");
    assert_eq!(builder.context_window, 131_072);
    assert_eq!(builder.input, ["text"]);
    assert_eq!(
        next.config.role_models[&Role::Replan].context_window,
        32_768
    );
}

/// A harness the run never pinned takes the version it was given.
#[test]
fn a_new_harness_takes_the_version_given() {
    let config = started();
    let picks = picks_of(
        &config,
        Line {
            harnesses: &["reviewer=qwen"],
            models: &[],
            windows: &[],
        },
    )
    .unwrap();
    let mut next = plan(&config, &picks, |_| Known::default()).unwrap();
    assert_eq!(next.new_kinds, [HarnessKind::Qwen].into());
    next.pin(&[(HarnessKind::Qwen, "0.26.6".to_owned())].into())
        .unwrap();
    assert_eq!(
        next.config.role_harnesses[&Role::Reviewer].version,
        "0.26.6"
    );
}

#[test]
fn a_new_harness_with_no_version_is_refused() {
    let line = Line {
        harnesses: &["reviewer=qwen"],
        ..Line::default()
    };
    let mut next = repinned(&started(), line).unwrap();
    assert_eq!(
        next.pin(&BTreeMap::new()).unwrap_err(),
        RepinError::NoVersion {
            role: Role::Reviewer,
            kind: HarnessKind::Qwen
        }
    );
}

/// A change of window alone is a change: it is saved and journaled.
#[test]
fn a_new_window_alone_is_a_change() {
    let next = repinned(
        &started(),
        Line {
            harnesses: &["reviewer=codex", "split=codex"],
            models: &["reviewer=gpt-5.5", "split=gpt-5.5"],
            windows: &["reviewer=200000", "split=200000"],
        },
    )
    .unwrap();
    let narrower = |role| RoleRepin {
        role,
        from: on_gpt(),
        to: pins(GPT.0, GPT.1, Some(200_000)),
    };
    assert_eq!(
        next.changes,
        [narrower(Role::Reviewer), narrower(Role::Split)]
    );
}

/// A model with no window takes the one another role pins for it, so
/// one model keeps one window.
#[test]
fn a_model_without_a_window_takes_the_one_pinned_for_it() {
    let line = Line {
        models: &["replan=gpt-5.5"],
        ..Line::default()
    };
    let next = repinned(&started(), line).unwrap();
    assert_eq!(
        next.config.role_models[&Role::Replan].context_window,
        400_000
    );
}

#[test]
fn one_model_with_two_windows_is_refused() {
    let why = repinned(
        &started(),
        Line {
            harnesses: &["replan=codex"],
            models: &["replan=gpt-5.5"],
            windows: &["replan=200000"],
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            why,
            RepinError::Model(RoleModelError::WindowDiffers { ref model, .. }) if model == "gpt-5.5"
        ),
        "{why:?}"
    );
}

/// A move to Codex needs a model, as at init; a new model for a role
/// already in Codex needs a window (a move's window:
/// `a_needed_window_is_not_borrowed`).
#[test]
fn a_move_to_codex_needs_its_model_and_window() {
    let no_model = Line {
        harnesses: &["replan=codex"],
        ..Line::default()
    };
    assert_eq!(
        repinned(&started(), no_model).unwrap_err(),
        RepinError::Harness(RoleHarnessError::NoModel {
            role: Role::Replan,
            kind: HarnessKind::Codex
        })
    );
    let no_window = Line {
        models: &["reviewer=gpt-6"],
        ..Line::default()
    };
    assert_eq!(
        repinned(&started(), no_window).unwrap_err(),
        RepinError::Harness(RoleHarnessError::NoWindow {
            role: Role::Reviewer,
            kind: HarnessKind::Codex
        })
    );
}

/// Every role on a subscription is refused by the flags alone, as
/// `init` refuses it.
#[test]
fn every_role_on_codex_is_refused() {
    let every: Vec<String> = Role::ALL.iter().map(|r| format!("{r}=codex")).collect();
    let every: Vec<&str> = every.iter().map(String::as_str).collect();
    let models: Vec<String> = Role::ALL.iter().map(|r| format!("{r}=gpt-5.5")).collect();
    let models: Vec<&str> = models.iter().map(String::as_str).collect();
    assert_eq!(
        repinned(
            &started(),
            Line {
                harnesses: &every,
                models: &models,
                windows: &[]
            }
        )
        .unwrap_err(),
        RepinError::Harness(RoleHarnessError::EverySubscription)
    );
}

/// A role on an endpoint keeps a model and window of its own, as `init`
/// asks: it cannot go back to the run's model, nor take the run's window.
#[test]
fn a_role_on_an_endpoint_needs_its_model_and_window() {
    let mut config = started();
    config.endpoints =
        crate::endpoints::Endpoints::one("cloud", "https://c/v1", "KEY", &[Role::Replan]);
    let refused = RepinError::Endpoint { role: Role::Replan };
    let back = repinned(
        &config,
        Line {
            harnesses: &[],
            models: &["replan=flash"],
            windows: &[],
        },
    );
    assert_eq!(back.unwrap_err(), refused);
    let no_window = repinned(
        &config,
        Line {
            harnesses: &[],
            models: &["replan=big"],
            windows: &[],
        },
    );
    assert_eq!(no_window.unwrap_err(), refused);
    let moved = repinned(
        &config,
        Line {
            harnesses: &[],
            models: &["replan=big"],
            windows: &["replan=1000"],
        },
    )
    .unwrap();
    let [change] = moved.changes.as_slice() else {
        panic!("one change: {:?}", moved.changes)
    };
    let to = &change.to;
    assert_eq!(
        (to.model.as_deref(), to.window),
        (Some("sushi/big"), Some(1000)),
        "{to}"
    );
}

/// What `picks` refuses, each with the flag at fault.
#[test]
fn bad_flags_are_refused() {
    let config = started();
    let harnesses = |harnesses| Line {
        harnesses,
        ..Line::default()
    };
    let models = |models, windows| Line {
        models,
        windows,
        ..Line::default()
    };
    let cases = [
        (harnesses(&["reviewer=nope"]), "unknown harness"),
        (
            harnesses(&["reviewer=qwen", "reviewer=pi"]),
            "--harness-for reviewer",
        ),
        (
            models(&["builder=a", "builder=b"], &[]),
            "--model-for builder",
        ),
        (
            models(&["builder=a"], &["builder=1", "builder=2"]),
            "--context-window-for builder",
        ),
        (models(&[], &["builder=1000"]), "--model-for builder"),
        (
            models(&["builder=flash"], &["builder=1000"]),
            "keeps the run's window",
        ),
    ];
    for (line, said) in cases {
        let why = picks_of(&config, line).unwrap_err();
        assert!(why.to_string().contains(said), "{said}: {why}");
    }
}

/// Flags that change nothing, on a role of its own or the run's, say
/// nothing changed.
#[test]
fn naming_a_role_as_it_is_changes_nothing() {
    let config = started();
    let next = repinned(
        &config,
        Line {
            harnesses: &["builder=opencode", "reviewer=codex"],
            models: &["builder=flash", "reviewer=gpt-5.5"],
            windows: &["reviewer=400000"],
        },
    )
    .unwrap();
    assert_eq!(next.config, config);
    assert!(next.changes.is_empty());
}

/// The builder on a subscription is warned of, as `init` warns of it.
#[test]
fn the_builder_on_codex_is_warned_of() {
    let next = repinned(
        &started(),
        Line {
            harnesses: &["builder=codex"],
            models: &["builder=gpt-5.5"],
            windows: &["builder=400000"],
        },
    )
    .unwrap();
    assert!(
        matches!(next.warnings.as_slice(), [w] if w.starts_with("the builder runs in codex")),
        "{:?}",
        next.warnings
    );
}

/// What the journal and `tenaz run` print of a move.
#[test]
fn a_move_reads_from_and_to() {
    let change = RoleRepin {
        role: Role::Reviewer,
        from: on_gpt(),
        to: pins(None, None, None),
    };
    assert_eq!(
        change.to_string(),
        "reviewer: codex, codex/gpt-5.5 (400000 tokens) -> the run's harness, the run's model"
    );
}

/// `--model-for` alone keeps a role's harness: a Codex reviewer given
/// another model stays in Codex.
#[test]
fn a_new_model_alone_keeps_the_role_s_harness() {
    let line = Line {
        models: &["reviewer=gpt-6"],
        windows: &["reviewer=272000"],
        ..Line::default()
    };
    let next = repinned(&started(), line).unwrap();
    assert_eq!(
        next.changes[0].to,
        pins(Some(HarnessKind::Codex), Some("codex/gpt-6"), Some(272_000))
    );
}

/// A role that needs a window, in Codex or on an endpoint, is given one,
/// as at init: it does not borrow the window another role pins.
#[test]
fn a_needed_window_is_not_borrowed() {
    let to_codex = Line {
        harnesses: &["replan=codex"],
        models: &["replan=gpt-5.5"],
        ..Line::default()
    };
    assert_eq!(
        repinned(&started(), to_codex).unwrap_err(),
        RepinError::Harness(RoleHarnessError::NoWindow {
            role: Role::Replan,
            kind: HarnessKind::Codex
        })
    );
    let mut config = started();
    config.endpoints =
        crate::endpoints::Endpoints::one("cloud", "https://c/v1", "KEY", &[Role::Replan]);
    let on_endpoint = Line {
        models: &["replan=gpt-5.5"],
        ..Line::default()
    };
    assert_eq!(
        repinned(&config, on_endpoint).unwrap_err(),
        RepinError::Endpoint { role: Role::Replan }
    );
}

/// Every role on a subscription is refused once the roles the flags
/// leave in Codex are counted too: the flags alone pass, so only the
/// check of the pins as they will be saved refuses it.
#[test]
fn every_role_on_codex_counting_those_already_there_is_refused() {
    let rest = [
        Role::Bootstrap,
        Role::Builder,
        Role::Replan,
        Role::FinalReviewer,
    ];
    let harnesses: Vec<String> = rest.iter().map(|r| format!("{r}=codex")).collect();
    let models: Vec<String> = rest.iter().map(|r| format!("{r}=gpt-5.5")).collect();
    let windows: Vec<String> = rest.iter().map(|r| format!("{r}=400000")).collect();
    let (h, m, w): (Vec<&str>, Vec<&str>, Vec<&str>) = (
        harnesses.iter().map(String::as_str).collect(),
        models.iter().map(String::as_str).collect(),
        windows.iter().map(String::as_str).collect(),
    );
    let line = Line {
        harnesses: &h,
        models: &m,
        windows: &w,
    };
    assert_eq!(
        repinned(&started(), line).unwrap_err(),
        RepinError::Harness(RoleHarnessError::EverySubscription)
    );
}

/// One model given a window for one role and none for another is
/// refused, as at init, even when the window it would take is the same.
#[test]
fn one_model_given_a_window_once_is_refused() {
    let line = Line {
        models: &["replan=gpt-5.5", "bootstrap=gpt-5.5"],
        windows: &["replan=400000"],
        ..Line::default()
    };
    let why = repinned(&started(), line).unwrap_err();
    assert!(
        matches!(why, RepinError::Model(RoleModelError::WindowDiffers { .. })),
        "{why:?}"
    );
}
