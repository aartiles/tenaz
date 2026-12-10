use super::*;
use clap::Parser as _;

fn init_args(line: &[&str]) -> InitArgs {
    let crate::Command::Init(args) = crate::Cli::parse_from(line).command else {
        panic!("not an init line: {line:?}");
    };
    *args
}

#[test]
fn the_command_line_gives_every_answer_back_in_flag_order() {
    let args = init_args(&[
        "tenaz",
        "init",
        "--project",
        "bob's goal",
        "--brief",
        "b.md",
        "--harness",
        "pi",
        "--fx-bin",
        "/opt/fx",
        "--pi-bin",
        "/opt/pi",
        "--model",
        "m",
        "--provider",
        "p",
        "--base-url",
        "http://h:1/v1",
        "--context-window",
        "65536",
        "--vision",
        "--thinking",
        "high",
        "--set",
        "a=1",
        "--set",
        "b=2",
        "--skill",
        "s1",
        "--skill",
        "s2",
        "--engine",
        "generic",
        "--engine-start",
        "serve it",
        "--engine-stop",
        "stop",
        "--no-proxy",
        "--swap-models",
        "--comfyui",
        "http://c",
        "--workflow",
        "w=w.json",
        "--workflow",
        "v=v.json",
        "--images",
        "http://i/v1",
        "--image-model",
        "im",
        "--media-timeout",
        "60",
        "--worktree",
        "../wt",
        "--name",
        "slug",
    ]);
    assert_eq!(
        args.command_line(),
        "tenaz init --project 'bob'\\''s goal' --brief b.md --harness pi --fx-bin /opt/fx \
         --pi-bin /opt/pi --model m --provider p --base-url http://h:1/v1 \
         --context-window 65536 --thinking high --set a=1 --set b=2 --skill s1 --skill s2 \
         --engine generic --engine-start 'serve it' --engine-stop stop \
         --comfyui http://c --workflow w=w.json --workflow v=v.json --images http://i/v1 --image-model im \
         --media-timeout 60 --vision --no-proxy --swap-models --worktree ../wt --name slug"
    );
}

#[test]
fn init_pins_the_mcp_servers_and_gives_them_back_on_its_command_line() {
    let line = with(&[
        "--mcp",
        "blender=http://127.0.0.1:9191/",
        "--mcp",
        "docs=https://d/mcp",
    ]);
    let pinned = launch(&plan(&line, None)).unwrap();
    assert_eq!(
        pinned.mcp_servers,
        BTreeMap::from([
            ("blender".to_owned(), "http://127.0.0.1:9191/".to_owned()),
            ("docs".to_owned(), "https://d/mcp".to_owned()),
        ])
    );
    let command = init_args(&line).command_line();
    assert!(
        command.ends_with("--mcp blender=http://127.0.0.1:9191/ --mcp docs=https://d/mcp"),
        "{command}"
    );
}

#[test]
fn the_command_line_leaves_out_defaults_and_keeps_in_place() {
    let args = init_args(&[
        "tenaz",
        "init",
        "--model",
        "m",
        "--thinking",
        "medium",
        "--interactive",
        "--in-place",
    ]);
    assert_eq!(args.command_line(), "tenaz init --model m --in-place");
}

fn plan(line: &[&str], engine: Option<&Engine>) -> InitPlan {
    InitPlan::from_args(init_args(line), engine, None).unwrap()
}

const BASE: [&str; 6] = ["tenaz", "init", "--project", "p", "--model", "m"];

fn with(extra: &[&'static str]) -> Vec<&'static str> {
    BASE.iter().chain(extra).copied().collect()
}

/// LM Studio, answering on a port no engine usually uses, with the
/// load API (the guess for that port would be generic).
fn lm_studio() -> Engine {
    Engine {
        label: "LM Studio".to_owned(),
        provider: "lmstudio".to_owned(),
        base_url: "http://127.0.0.1:9999/v1".to_owned(),
        api: EngineApi::LoadApi,
        models: Vec::new(),
    }
}

#[test]
fn the_provider_and_api_are_the_ones_of_the_engine_that_answered() {
    let line = with(&["--base-url", "http://127.0.0.1:9999/v1"]);
    let got = plan(&line, Some(&lm_studio()));
    assert_eq!(
        (got.provider.as_str(), got.api),
        ("lmstudio", EngineApi::LoadApi)
    );
}

#[test]
fn without_an_engine_the_provider_is_the_one_usual_on_the_port() {
    let line = with(&["--base-url", "http://127.0.0.1:8080/v1"]);
    assert_eq!(plan(&line, None).provider, "llamacpp");
    let line = with(&["--base-url", "http://127.0.0.1:9999/v1"]);
    assert_eq!(plan(&line, None).provider, "local");
    assert_eq!(plan(&BASE, None).provider, "sushi");
}

#[test]
fn a_given_provider_and_engine_api_win_over_the_engine() {
    let line = with(&["--provider", "mine", "--engine", "generic"]);
    let got = plan(&line, Some(&lm_studio()));
    assert_eq!(
        (got.provider.as_str(), got.api),
        ("mine", EngineApi::Generic)
    );
}

#[test]
fn the_harness_is_fx_unless_given_and_keeps_only_its_own_binary() {
    const BINS: [&str; 12] = [
        "--fx-bin",
        "/opt/fx",
        "--pi-bin",
        "/opt/pi",
        "--opencode-bin",
        "/opt/opencode",
        "--qwen-bin",
        "/opt/qwen",
        "--dsh-bin",
        "/opt/dsh",
        "--acp-bin",
        "/opt/acp",
    ];
    let fx = plan(&with(&BINS), None);
    assert_eq!(
        (fx.harness, fx.harness_bin),
        (HarnessKind::Fx, Some(PathBuf::from("/opt/fx")))
    );
    for (name, kind) in [
        ("pi", HarnessKind::Pi),
        ("opencode", HarnessKind::OpenCode),
        ("qwen", HarnessKind::Qwen),
        ("dsh", HarnessKind::Dsh),
        ("acp", HarnessKind::Acp),
    ] {
        let line = with(&[&["--harness", name][..], &BINS].concat());
        let got = plan(&line, None);
        assert_eq!(
            (got.harness, got.harness_bin),
            (kind, Some(PathBuf::from(format!("/opt/{name}"))))
        );
    }
}

#[test]
fn the_generic_agent_needs_its_command() {
    let error = pin_harness(HarnessKind::Acp, None, "engine").unwrap_err();
    assert_eq!(error.to_string(), "--harness acp needs --acp-bin <command>");
}

#[test]
fn the_fake_harness_has_no_binary() {
    let line = with(&["--harness", "fake", "--fx-bin", "/opt/fx"]);
    let fake = plan(&line, None);
    assert_eq!((fake.harness, fake.harness_bin), (HarnessKind::Fake, None));
}

#[test]
fn a_plan_needs_a_model_and_a_project() {
    let error = |line: &[&str]| {
        InitPlan::from_args(init_args(line), None, None)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    };
    assert!(error(&["tenaz", "init", "--project", "p"]).contains("--model"));
    assert!(error(&["tenaz", "init", "--model", "m"]).contains("--project"));
}

#[test]
fn the_command_line_gives_the_role_models_back_after_the_context_window() {
    let args = init_args(&with(&[
        "--context-window",
        "65536",
        "--model-for",
        "reviewer=r",
        "--model-for",
        "split=s",
        "--context-window-for",
        "reviewer=32768",
        "--thinking",
        "high",
        "--thinking-for",
        "builder=low",
        "--thinking-for",
        "split=off",
    ]));
    assert_eq!(
        args.command_line(),
        "tenaz init --project p --model m --context-window 65536 \
         --model-for reviewer=r --model-for split=s --context-window-for reviewer=32768 \
         --thinking high --thinking-for builder=low --thinking-for split=off"
    );
}

/// The `--thinking-for` levels are kept per role, and a wrong one stops
/// `init` before it creates anything.
#[test]
fn a_plan_keeps_the_role_thinking_and_refuses_a_wrong_one() {
    let line = with(&[
        "--thinking-for",
        "reviewer=high",
        "--thinking-for",
        "builder=low",
    ]);
    assert_eq!(
        plan(&line, None).role_thinking,
        BTreeMap::from([
            (Role::Builder, "low".to_owned()),
            (Role::Reviewer, "high".to_owned()),
        ])
    );
    assert_eq!(
        plan_error(&["--thinking-for", "reviewer=hard"]),
        "--thinking-for reviewer: unknown level hard; levels: off, minimal, low, medium, high, xhigh, max"
    );
    assert!(
        plan_error(&["--thinking-for", "critic=high"])
            .starts_with("--thinking-for: unknown role critic"),
    );
}

fn plan_error(extra: &[&'static str]) -> String {
    InitPlan::from_args(init_args(&with(extra)), None, None)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default()
}

/// A bad `--mcp`, or one the harness would not see, stops `init`
/// before it creates anything.
#[test]
fn the_plan_refuses_a_bad_mcp_server_or_one_pi_and_dsh_would_not_see() {
    assert!(plan_error(&["--mcp", "blender"]).contains("name=url"));
    for harness in ["pi", "dsh"] {
        let why = plan_error(&["--harness", harness, "--mcp", "b=http://h/"]);
        assert!(
            why.ends_with("; drop --mcp or use --harness fx, opencode, qwen or acp"),
            "{why}"
        );
    }
    assert_eq!(plan_error(&["--mcp", "b=http://h/"]), "");
}

#[test]
fn a_plan_keeps_the_role_picks() {
    let line = with(&[
        "--model-for",
        "reviewer=r",
        "--context-window-for",
        "reviewer=32768",
    ]);
    assert_eq!(
        plan(&line, None).role_picks.into_iter().collect::<Vec<_>>(),
        vec![(
            Role::Reviewer,
            RolePick {
                id: "r".into(),
                context_window: Some(32768),
            }
        )]
    );
}

/// The user's Pi `models` file, with `critic` under the run's provider
/// and another window under another provider.
fn listed(dir: &Path) -> Listed {
    let path = dir.join("models.json");
    let file = r#"{"providers": {
            "other": {"models": [{"id": "critic", "contextWindow": 8192}]},
            "sushi": {"models": [{"id": "critic", "contextWindow": 32768, "input": ["text"]}]}
        }}"#;
    std::fs::write(&path, file).unwrap();
    Listed::read(Some(&path), "sushi").unwrap()
}

/// With Pi, a role's model takes the window and inputs the user's
/// `models.json` lists for it under the run's provider (ADR 0011).
#[test]
fn pi_s_models_file_says_a_role_s_window_and_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let known = listed(dir.path()).known("critic", false);
    let expected = Known {
        context_window: Some(32768),
        input: Some(vec!["text".to_owned()]),
    };
    assert_eq!(known, expected);
}

/// `--vision` keeps the run's inputs; a model the file does not list,
/// or no file, says nothing.
#[test]
fn pi_s_models_file_says_nothing_of_what_it_does_not_list() {
    let dir = tempfile::tempdir().unwrap();
    let listed = listed(dir.path());
    assert_eq!(listed.known("critic", true).input, None);
    assert_eq!(listed.known("unlisted", false), Known::default());
    let none = Listed::read(None, "sushi").unwrap();
    assert_eq!(none.known("critic", false), Known::default());
}

#[test]
fn swapping_is_refused_without_a_map_or_with_a_generic_engine() {
    assert!(plan_error(&["--swap-models"]).contains("needs a --model-for map"));
    let generic = [
        "--swap-models",
        "--model-for",
        "reviewer=r",
        "--engine",
        "generic",
    ];
    assert!(plan_error(&generic).contains("needs --engine load-api"));
}

/// The picks are checked against `--model` as given.
#[test]
fn a_role_pick_of_the_run_s_own_model_is_refused() {
    assert_eq!(
        plan_error(&["--model-for", "reviewer=m"]),
        "--model-for reviewer=m names the run's --model; leave it out"
    );
}

/// The reviewer on a cloud endpoint, with its own model and window. Its
/// key's variable is `PATH`, which `init` finds set in any test.
const CLOUD_REVIEWER: [&str; 10] = [
    "--model-for",
    "reviewer=frontier",
    "--context-window-for",
    "reviewer=200000",
    "--endpoint",
    "cloud=https://api.example.com/v1",
    "--endpoint-key",
    "cloud=PATH",
    "--endpoint-for",
    "reviewer=cloud",
];

#[test]
fn a_plan_keeps_the_endpoints() {
    let endpoints = plan(&with(&CLOUD_REVIEWER), None).endpoints;
    let (name, cloud) = endpoints.for_role(Role::Reviewer).unwrap();
    assert_eq!(
        (name, cloud.url.as_str(), cloud.key_env.as_str()),
        ("cloud", "https://api.example.com/v1", "PATH")
    );
}

/// A model on another endpoint is not the engine's to swap: with no
/// other role model, the engine has one model and nothing to swap.
#[test]
fn swapping_is_refused_when_every_role_model_is_on_an_endpoint() {
    let mut swapping = CLOUD_REVIEWER.to_vec();
    swapping.push("--swap-models");
    let error = plan_error(&swapping);
    assert!(error.contains("for a role the engine serves"), "{error}");
}

/// With a role model the engine serves too, there is a model to swap to.
#[test]
fn swapping_is_accepted_with_a_role_model_the_engine_serves() {
    let mut swapping = CLOUD_REVIEWER.to_vec();
    swapping.extend([
        "--model-for",
        "builder=b",
        "--context-window-for",
        "builder=65536",
        "--swap-models",
    ]);
    let planned = InitPlan::from_args(init_args(&with(&swapping)), None, None);
    assert!(planned.is_ok(), "{:?}", planned.err());
}

#[test]
fn the_command_line_gives_the_endpoints_back_after_the_role_models() {
    assert_eq!(
        init_args(&with(&CLOUD_REVIEWER)).command_line(),
        "tenaz init --project p --model m --model-for reviewer=frontier \
         --context-window-for reviewer=200000 --endpoint cloud=https://api.example.com/v1 \
         --endpoint-key cloud=PATH --endpoint-for reviewer=cloud"
    );
}

/// A wrong endpoint stops `init` before it creates anything.
#[test]
fn the_plan_refuses_a_wrong_endpoint() {
    assert_eq!(
        plan_error(&["--endpoint", "cloud=https://h/v1"]),
        "--endpoint cloud needs an --endpoint-key cloud=ENV"
    );
}

/// `init` refuses an endpoint the proxy would not send its key to, so
/// a run never finds out at its start, and the error does not repeat
/// the URL. Plain `http://` to this machine is kept.
#[test]
fn the_plan_refuses_an_endpoint_the_proxy_would_not_send_its_key_to() {
    let error = plan_error(&[
        "--model-for",
        "reviewer=frontier",
        "--context-window-for",
        "reviewer=200000",
        "--endpoint",
        "cloud=http://api.example.com/v1",
        "--endpoint-key",
        "cloud=PATH",
        "--endpoint-for",
        "reviewer=cloud",
    ]);
    assert!(
        error.starts_with("endpoint cloud is a plain http:// URL on another machine"),
        "{error}"
    );
    assert!(!error.contains("api.example.com"), "{error}");
    let local = with(&[
        "--model-for",
        "reviewer=frontier",
        "--context-window-for",
        "reviewer=200000",
        "--endpoint",
        "cloud=http://127.0.0.1:8080/v1",
        "--endpoint-key",
        "cloud=PATH",
        "--endpoint-for",
        "reviewer=cloud",
    ]);
    assert!(InitPlan::from_args(init_args(&local), None, None).is_ok());
}

#[test]
fn the_plan_refuses_an_endpoint_without_the_proxy() {
    let no_proxy: Vec<&'static str> = CLOUD_REVIEWER
        .iter()
        .copied()
        .chain(["--no-proxy"])
        .collect();
    assert!(
        plan_error(&no_proxy).ends_with("needs the engine proxy; leave out --no-proxy"),
        "{}",
        plan_error(&no_proxy)
    );
}

#[test]
fn final_cycles_is_given_back_between_set_and_skill() {
    let args = init_args(&[
        "tenaz",
        "init",
        "--skill",
        "s1",
        "--final-cycles",
        "4",
        "--set",
        "a=1",
    ]);
    assert_eq!(
        args.command_line(),
        "tenaz init --set a=1 --final-cycles 4 --skill s1"
    );
}

#[test]
fn final_cycles_pins_max_final_cycles_from_one_up() {
    for (flag, want) in [("1", 1), ("5", 5)] {
        let args = init_args(&["tenaz", "init", "--model", "m", "--final-cycles", flag]);
        let pinned = run_params(&args).unwrap().max_final_cycles;
        assert_eq!(pinned, want, "--final-cycles {flag}");
    }
}

#[test]
fn set_max_final_cycles_alone_still_sets_it() {
    let args = init_args(&["tenaz", "init", "--model", "m", "--set", "maxFinalCycles=3"]);
    assert_eq!(run_params(&args).unwrap().max_final_cycles, 3);
}

#[test]
fn final_cycles_with_set_max_final_cycles_is_refused() {
    let args = init_args(&[
        "tenaz",
        "init",
        "--model",
        "m",
        "--set",
        "maxFinalCycles=3",
        "--set",
        "maxAttempts=5",
        "--final-cycles",
        "5",
    ]);
    let error = run_params(&args).unwrap_err().to_string();
    assert!(
        error.contains("--final-cycles and --set maxFinalCycles"),
        "{error}"
    );
}

#[test]
fn final_cycles_refuses_zero() {
    let zero = ["tenaz", "init", "--model", "m", "--final-cycles", "0"];
    let error = crate::Cli::try_parse_from(zero).err().unwrap();
    assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
}

mod role_harnesses;

/// An agent's state folder in `home`.
fn agent_with_state(home: &Path) -> AgentHost {
    let state = home.join(".agent");
    std::fs::create_dir(&state).unwrap();
    AgentHost {
        state_dirs: vec![state],
        ..AgentHost::default()
    }
}

/// `init` refuses a `sandboxDenyRead` that holds an agent's state folder,
/// and keeps the default one (ADR 0054).
#[test]
fn init_refuses_a_deny_read_that_hides_an_agent_s_state() {
    let home = tempfile::tempdir().unwrap();
    let agents = agent_with_state(home.path());
    let params = RunParams {
        sandbox_deny_read: home.path().display().to_string(),
        ..RunParams::default()
    };
    let error = format!("{:#}", check_agent_state(&params, &agents).unwrap_err());
    assert!(
        error.starts_with(
            "give --set sandboxDenyRead=... without that folder: sandboxDenyRead covers "
        ),
        "{error}"
    );
    assert!(check_agent_state(&RunParams::default(), &agents).is_ok());
}

/// `init` names where the run's agents keep their own state, and says
/// nothing when they keep none (ADR 0054).
#[test]
fn init_names_where_the_agents_keep_their_state() {
    let home = tempfile::tempdir().unwrap();
    let agents = agent_with_state(home.path());
    let note = agent_state_note(&agents).unwrap();
    assert!(
        note.contains(&agents.state_dirs[0].display().to_string()),
        "{note}"
    );
    assert!(agent_state_note(&AgentHost::default()).is_none());
}
