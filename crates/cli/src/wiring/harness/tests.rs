use tenaz_adapters::testing::within;

use super::*;
use crate::wiring::role_harnesses::build_harnesses;
use tenaz_core::role_harnesses::RoleHarness;

fn pin(name: &str) -> SkillPin {
    SkillPin {
        name: name.to_owned(),
        source: String::new(),
        sha256: String::new(),
        files: 1,
    }
}

/// Builds the harness `kind` names for a project in `dir`, with the
/// skills `skills`.
fn build(dir: &Path, kind: HarnessKind, skills: &[SkillPin]) -> anyhow::Result<()> {
    let extras = Extras {
        skills,
        ..Extras::default()
    };
    build_with(dir, kind, &extras).map(|_| ())
}

/// What a test gives the harness besides its kind: skills, MCP
/// servers, the sandbox launcher (`wrapper`) and the user's caches.
#[derive(Default)]
struct Extras<'a> {
    skills: &'a [SkillPin],
    mcp_endpoints: &'a [McpEndpoint],
    wrapper: &'a [String],
    caches: &'a [(String, String)],
    max_output_tokens: Option<NonZeroU64>,
    role_harnesses: &'a [(Role, HarnessKind)],
    /// What each kind's agent needs of the machine; none by default.
    agent_host: Option<fn(HarnessKind) -> AgentHost>,
}

/// The same, with `extras`.
fn build_with(
    dir: &Path,
    kind: HarnessKind,
    extras: &Extras<'_>,
) -> anyhow::Result<Arc<dyn Harness>> {
    let config = ModelConfig {
        harness: kind,
        harness_version: "1".into(),
        model: "engine/m".into(),
        provider: Some("engine".into()),
        id: "m".into(),
        base_url: None,
        context_window: 65_536,
        input: vec!["text".into()],
        thinking: None,
        role_models: std::collections::BTreeMap::new(),
        role_thinking: std::collections::BTreeMap::new(),
        endpoints: tenaz_core::endpoints::Endpoints::default(),
        role_harnesses: extras
            .role_harnesses
            .iter()
            .map(|(role, kind)| {
                let pinned = RoleHarness {
                    kind: *kind,
                    version: "2".into(),
                };
                (*role, pinned)
            })
            .collect(),
    };
    let options = HarnessOptions {
        // A path that cannot exist, so no test starts a real program.
        bin: dir.join("no-such-agent"),
        fx_args: Vec::new(),
        acp_args: Vec::new(),
        role_bins: std::collections::BTreeMap::new(),
    };
    let (feed, _) = tokio::sync::broadcast::channel(1);
    let params = RunParams {
        existing_project: Some(true),
        max_output_tokens: extras.max_output_tokens,
        ..RunParams::default()
    };
    build_harnesses(&HarnessInputs {
        project: &Project::new(dir),
        config: &config,
        options: &options,
        media_timeout: Duration::from_secs(60),
        base_url: "http://127.0.0.1:4001/v1".into(),
        mcp_endpoints: extras.mcp_endpoints,
        skills: extras.skills,
        params: &params,
        feed: &feed,
        wrapper: extras.wrapper,
        caches: extras.caches,
        agent_host: &|kind| match extras.agent_host {
            Some(of) => of(kind),
            None => AgentHost::of(kind, &tenaz_core::agent_host::UserHome::default()),
        },
    })
}

/// A role on another harness opens its sessions in that harness,
/// started from that kind's executable and configured in the project
/// beside the run's; the other roles open in the run's (ADR 0054).
#[cfg(unix)]
#[tokio::test]
async fn a_role_s_sessions_open_in_its_own_harness() {
    let dir = tempfile::tempdir().unwrap();
    let argv = dir.path().join("argv");
    let recorder = dir.path().join("recorder");
    tenaz_adapters::testing::write_executable(
        &recorder,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            argv.display()
        ),
    );
    let wrapper = [recorder.display().to_string()];
    let extras = Extras {
        wrapper: &wrapper,
        role_harnesses: &[
            (Role::Reviewer, HarnessKind::OpenCode),
            (Role::Replan, HarnessKind::OpenCode),
            // Only a hand-edited run.json pins a role to the run's kind.
            (Role::Split, HarnessKind::Qwen),
        ],
        ..Extras::default()
    };
    let harness = build_with(dir.path(), HarnessKind::Qwen, &extras).unwrap();
    let private = Project::new(dir.path()).private_dir();
    assert!(private.join("opencode-home/opencode.json").is_file());
    assert!(private.join("qwen-home/.qwen/settings.json").is_file());
    let program = |role| {
        let spec = tenaz_core::ports::SessionSpec {
            role,
            ..session_spec(dir.path())
        };
        let harness = harness.clone();
        let argv = argv.clone();
        async move {
            // A launch that never reaches the recorder leaves no file.
            let _ = std::fs::remove_file(&argv);
            let opened = within(Duration::from_secs(10), harness.open(spec))
                .await
                .expect("the launch ends");
            assert!(opened.is_err(), "the recorder is not an ACP agent");
            let args = std::fs::read_to_string(&argv).unwrap();
            args.lines().next().unwrap_or_default().to_owned()
        }
    };
    // No `--opencode-bin` was given: the kind's own name, on PATH.
    assert_eq!(program(Some(Role::Reviewer)).await, "opencode");
    assert_eq!(program(Some(Role::Replan)).await, "opencode");
    let run_s = dir.path().join("no-such-agent").display().to_string();
    assert_eq!(program(Some(Role::Builder)).await, run_s);
    assert_eq!(program(Some(Role::Split)).await, run_s);
    assert_eq!(program(None).await, run_s);
}

/// A variable inherited from the user, standing for a vendor's API
/// key. Cargo sets it for the test; no test keeps it out process-wide.
const VENDOR_KEY: &str = "CARGO_PKG_NAME";

/// `OpenCode`'s agent, standing for a vendor's, starts without its
/// vendor's key variables; the run's own agent keeps them (ADR 0054).
#[cfg(unix)]
#[tokio::test]
async fn a_role_s_agent_starts_without_its_vendor_s_keys() {
    fn vendor(kind: HarnessKind) -> AgentHost {
        AgentHost {
            key_vars: (kind == HarnessKind::OpenCode)
                .then(|| VENDOR_KEY.to_owned())
                .into_iter()
                .collect(),
            ..AgentHost::default()
        }
    }
    assert!(std::env::var_os(VENDOR_KEY).is_some());
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("key");
    let recorder = dir.path().join("recorder");
    tenaz_adapters::testing::write_executable(
        &recorder,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"${{{VENDOR_KEY}-unset}}\" > '{}'\nexit 1\n",
            seen.display()
        ),
    );
    let wrapper = [recorder.display().to_string()];
    let extras = Extras {
        wrapper: &wrapper,
        role_harnesses: &[(Role::Reviewer, HarnessKind::OpenCode)],
        agent_host: Some(vendor),
        ..Extras::default()
    };
    let harness = build_with(dir.path(), HarnessKind::Qwen, &extras).unwrap();
    let key_seen = |role| {
        let spec = tenaz_core::ports::SessionSpec {
            role,
            ..session_spec(dir.path())
        };
        let harness = harness.clone();
        let seen = seen.clone();
        async move {
            let _ = std::fs::remove_file(&seen);
            let opened = within(Duration::from_secs(10), harness.open(spec))
                .await
                .expect("the launch ends");
            assert!(opened.is_err(), "the recorder is not an ACP agent");
            std::fs::read_to_string(&seen).unwrap().trim().to_owned()
        }
    };
    assert_eq!(key_seen(Some(Role::Reviewer)).await, "unset");
    let inherited = std::env::var(VENDOR_KEY).unwrap();
    assert_eq!(key_seen(Some(Role::Builder)).await, inherited);
}

/// Pi's `models.json` marks a model as reasoning when the run's level
/// or that of a role that plays it asks for an effort (ADR 0042).
#[test]
fn pi_s_models_reason_when_a_role_that_plays_them_thinks() {
    // (the run's level, the roles' levels, what is expected)
    type Case<'a> = (&'a str, &'a [(Role, &'a str)], (bool, bool));
    let critic = tenaz_core::role_models::RoleModel {
        model: "engine/critic".into(),
        id: "critic".into(),
        context_window: 32_768,
        input: vec!["text".into()],
    };
    let reasoning = |run: &str, roles: &[(Role, &str)]| {
        let config = ModelConfig {
            harness: HarnessKind::Pi,
            harness_version: "1".into(),
            model: "engine/m".into(),
            provider: Some("engine".into()),
            id: "m".into(),
            base_url: None,
            context_window: 65_536,
            input: vec!["text".into()],
            thinking: Some(run.into()),
            role_models: std::collections::BTreeMap::from([(Role::Reviewer, critic.clone())]),
            role_thinking: roles
                .iter()
                .map(|(role, level)| (*role, (*level).to_owned()))
                .collect(),
            endpoints: tenaz_core::endpoints::Endpoints::default(),
            role_harnesses: std::collections::BTreeMap::new(),
        };
        let models = pi_models(&config, "http://127.0.0.1:4001/v1", None);
        (models.run.reasoning, models.others[0].reasoning)
    };
    // (the run's level, the roles' levels) -> (the run's model reasons,
    // the critic, which only the reviewer plays, reasons)
    let cases: [Case; 3] = [
        ("off", &[(Role::Reviewer, "high")], (false, true)),
        (
            "off",
            &[(Role::Reviewer, "high"), (Role::Builder, "low")],
            (true, true),
        ),
        ("high", &[(Role::Reviewer, "off")], (true, false)),
    ];
    for (run, roles, expected) in cases {
        assert_eq!(
            reasoning(run, roles),
            expected,
            "run {run}, roles {roles:?}"
        );
    }
}

/// A builder session's spec for a project in `dir`.
fn session_spec(dir: &Path) -> tenaz_core::ports::SessionSpec {
    tenaz_core::ports::SessionSpec {
        label: "001-builder-T001".into(),
        role: None,
        cwd: dir.to_path_buf(),
        persist_dir: None,
        raw_log: None,
        thinking_log: None,
        stderr_log: None,
        model: tenaz_core::ports::SessionModel {
            name: "engine/m".into(),
            id: "m".into(),
            context_window: 65_536,
            supports_images: false,
            thinking: None,
        },
    }
}

/// The program the wrapper starts for `kind` in a project in `dir`, or
/// `None` for a harness that is not an ACP agent. A new harness kind
/// must answer here.
fn acp_program(kind: HarnessKind, dir: &Path) -> Option<String> {
    match kind {
        // fx starts through Tenaz's own shim.
        HarnessKind::Fx => Some(std::env::current_exe().unwrap().display().to_string()),
        HarnessKind::OpenCode | HarnessKind::Qwen | HarnessKind::Dsh | HarnessKind::Acp => {
            Some(dir.join("no-such-agent").display().to_string())
        }
        // A role's harness only, with no `--codex-bin`: its name on PATH.
        HarnessKind::Codex => Some("codex-acp".to_owned()),
        HarnessKind::Pi | HarnessKind::Fake => None,
    }
}

/// Every ACP agent the wiring builds starts through the run's wrapper,
/// so a sandboxed run never starts one outside the sandbox.
#[cfg(unix)]
#[tokio::test]
async fn every_acp_agent_starts_through_the_wrapper() {
    for kind in HarnessKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let program = acp_program(kind, dir.path());
        // A subscription agent runs unmetered as an ACP agent alone.
        assert!(
            program.is_some() || !kind.is_subscription(),
            "{kind}: a subscription agent that is not an ACP agent"
        );
        let Some(program) = program else {
            continue;
        };
        let argv = dir.path().join("argv");
        let recorder = dir.path().join("record");
        tenaz_adapters::testing::write_executable(
            &recorder,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
                argv.display()
            ),
        );
        let wrapper = [recorder.display().to_string(), "--sandboxed".into()];
        // A subscription agent runs a role, beside the run's Qwen.
        let (run, role) = if kind.is_subscription() {
            (HarnessKind::Qwen, Some(Role::Reviewer))
        } else {
            (kind, None)
        };
        let roles: Vec<(Role, HarnessKind)> = role.map(|r| (r, kind)).into_iter().collect();
        let extras = Extras {
            wrapper: &wrapper,
            role_harnesses: &roles,
            ..Extras::default()
        };
        let harness = build_with(dir.path(), run, &extras).unwrap();
        let spec = tenaz_core::ports::SessionSpec {
            role,
            ..session_spec(dir.path())
        };
        let opened = within(Duration::from_secs(10), harness.open(spec))
            .await
            .expect("the launch ends");
        assert!(opened.is_err(), "{kind}: the recorder is not an ACP agent");
        let args = std::fs::read_to_string(&argv)
            .unwrap_or_else(|e| panic!("{kind}: the wrapper did not run: {e}"));
        let args: Vec<&str> = args.lines().take(2).collect();
        assert_eq!(args, ["--sandboxed", program.as_str()], "{kind}");
    }
}

/// Each agent with a `HOME` of its own starts with the user's caches
/// it is given, so what it installs there is where `verify`, with the
/// user's own `HOME`, finds it.
#[cfg(unix)]
#[tokio::test]
async fn an_agent_with_its_own_home_starts_with_the_user_s_caches() {
    let caches = [
        (
            "PLAYWRIGHT_BROWSERS_PATH".to_owned(),
            "/u/browsers".to_owned(),
        ),
        ("npm_config_cache".to_owned(), "/u/npm".to_owned()),
    ];
    for kind in [
        HarnessKind::Fx,
        HarnessKind::OpenCode,
        HarnessKind::Qwen,
        HarnessKind::Dsh,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let seen = dir.path().join("env");
        let recorder = dir.path().join("record");
        tenaz_adapters::testing::write_executable(
            &recorder,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$PLAYWRIGHT_BROWSERS_PATH\" \"$npm_config_cache\" > '{}'\nexit 1\n",
                seen.display()
            ),
        );
        let wrapper = [recorder.display().to_string()];
        let extras = Extras {
            wrapper: &wrapper,
            caches: &caches,
            ..Extras::default()
        };
        let harness = build_with(dir.path(), kind, &extras).unwrap();
        let spec = session_spec(dir.path());
        let opened = within(Duration::from_secs(10), harness.open(spec))
            .await
            .expect("the launch ends");
        assert!(opened.is_err(), "{kind}: the recorder is not an ACP agent");
        let env = std::fs::read_to_string(&seen)
            .unwrap_or_else(|e| panic!("{kind}: the wrapper did not run: {e}"));
        assert_eq!(
            env.lines().collect::<Vec<_>>(),
            ["/u/browsers", "/u/npm"],
            "{kind}"
        );
    }
}

fn json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn opencode_is_set_up_in_its_home_before_its_first_session() {
    let dir = tempfile::tempdir().unwrap();
    build(dir.path(), HarnessKind::OpenCode, &[pin("rust")]).unwrap();
    let home = Project::new(dir.path()).private_dir().join("opencode-home");
    assert_eq!(json(&home.join("opencode.json"))["model"], "engine/m");
    assert!(home.join(".agents/skills/rust").is_symlink());
}

#[test]
fn fx_is_set_up_in_its_home_before_its_first_session() {
    let dir = tempfile::tempdir().unwrap();
    build(dir.path(), HarnessKind::Fx, &[pin("rust")]).unwrap();
    let home = Project::new(dir.path()).private_dir().join("fx-home");
    assert_eq!(
        json(&home.join(".fx/settings.json"))["models"]["engine"],
        "m"
    );
    assert!(home.join(".fx/mcp.json").exists());
    assert!(home.join(".agents/skills/rust").is_symlink());
}

#[test]
fn qwen_code_is_set_up_in_its_home_before_its_first_session() {
    let dir = tempfile::tempdir().unwrap();
    build(dir.path(), HarnessKind::Qwen, &[pin("rust")]).unwrap();
    let home = Project::new(dir.path()).private_dir().join("qwen-home");
    let settings = json(&home.join(".qwen/settings.json"));
    assert_eq!(
        settings["model"]["generationConfig"]["contextWindowSize"],
        65_536
    );
    assert!(home.join(".qwen/skills/rust").is_symlink());
}

#[test]
fn dsh_is_set_up_in_its_home_before_its_first_session() {
    let dir = tempfile::tempdir().unwrap();
    build(dir.path(), HarnessKind::Dsh, &[]).unwrap();
    let home = Project::new(dir.path()).private_dir().join("dsh-home");
    let patch = json(&home.join(".dsh/tenaz-patch.yml"));
    let entry = |id: &str| {
        patch
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(entry("acp")["config"]["model"], "m");
    assert_eq!(
        entry("llm-pi-ai")["config"]["providers"]["tenaz"]["baseURL"],
        "http://127.0.0.1:4001/v1"
    );
}

#[test]
fn the_generic_agent_is_told_its_first_session_before_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    build(dir.path(), HarnessKind::Acp, &[]).unwrap();
    let file = Project::new(dir.path())
        .private_dir()
        .join("acp-session.json");
    let session = json(&file);
    assert_eq!(session["model"], "m");
    assert_eq!(session["baseUrl"], "http://127.0.0.1:4001/v1");
}

/// A server of the user's own reaches each agent's configuration with
/// the media time limit, as the media server does (ADR 0032).
#[test]
fn the_run_s_mcp_servers_reach_each_agent_s_configuration() {
    let endpoints = [McpEndpoint {
        name: "blender".into(),
        url: "http://127.0.0.1:9191/".into(),
    }];
    let extras = Extras {
        mcp_endpoints: &endpoints,
        ..Extras::default()
    };
    let configured = |kind, file: &str| {
        let dir = tempfile::tempdir().unwrap();
        build_with(dir.path(), kind, &extras).unwrap();
        json(&Project::new(dir.path()).private_dir().join(file))
    };
    let fx = configured(HarnessKind::Fx, "fx-home/.fx/mcp.json");
    assert_eq!(fx["mcp"]["blender"]["url"], "http://127.0.0.1:9191/");
    assert_eq!(fx["mcp"]["blender"]["operation_timeout_ms"], 60_000);
    let opencode = configured(HarnessKind::OpenCode, "opencode-home/opencode.json");
    assert_eq!(opencode["mcp"]["blender"]["url"], "http://127.0.0.1:9191/");
    let qwen = configured(HarnessKind::Qwen, "qwen-home/.qwen/settings.json");
    assert_eq!(
        qwen["mcpServers"]["blender"]["httpUrl"],
        "http://127.0.0.1:9191/"
    );
    let acp = configured(HarnessKind::Acp, "acp-session.json");
    assert_eq!(
        acp["mcpServers"],
        serde_json::json!([{ "name": "blender", "url": "http://127.0.0.1:9191/" }])
    );
}

/// The output limit each agent's configuration gives the run's model:
/// the run's `maxOutputTokens`, else 16,384 (ADR 0041).
#[test]
fn each_agent_is_given_the_run_s_output_limit() {
    type Find = fn(&serde_json::Value) -> Option<&serde_json::Value>;
    let limit = |kind, max_output_tokens, file: &str, find: Find| {
        let dir = tempfile::tempdir().unwrap();
        let extras = Extras {
            max_output_tokens,
            ..Extras::default()
        };
        build_with(dir.path(), kind, &extras).unwrap();
        let written = json(&Project::new(dir.path()).private_dir().join(file));
        find(&written).cloned()
    };
    let places: [(HarnessKind, &str, Find); 4] = [
        (HarnessKind::Fx, "fx-home/.fx/settings.json", |j| {
            j.pointer("/providers/engine/model_metadata/m/max_output_tokens")
        }),
        (HarnessKind::OpenCode, "opencode-home/opencode.json", |j| {
            j.pointer("/provider/engine/models/m/limit/output")
        }),
        (HarnessKind::Dsh, "dsh-home/.dsh/tenaz-patch.yml", |j| {
            j.as_array()?
                .iter()
                .find(|e| e["id"] == "llm-pi-ai")?
                .pointer("/config/providers/tenaz/models/0/maxTokens")
        }),
        (HarnessKind::Acp, "acp-session.json", |j| {
            j.get("maxOutputTokens")
        }),
    ];
    for (kind, file, find) in places {
        assert_eq!(limit(kind, None, file, find), Some(16_384.into()), "{kind}");
        assert_eq!(
            limit(kind, NonZeroU64::new(65_536), file, find),
            Some(65_536.into()),
            "{kind}"
        );
    }
    // Pi only with a limit set: unset, its value comes from this
    // machine's ~/.pi/agent/models.json, which a test does not control;
    // tenaz_pi::models covers that case.
    let pi = limit(
        HarnessKind::Pi,
        NonZeroU64::new(65_536),
        "pi-agent/models.json",
        |j| j.pointer("/providers/engine/models/0/maxTokens"),
    );
    assert_eq!(pi, Some(65_536.into()));
}

/// Each agent's own files are written again when a session opens, as
/// after a shell command of the agent's removed `.tenaz/private` in the
/// Raycaster Shooter run of 2026-11-19.
#[tokio::test]
async fn each_session_writes_the_agent_s_files_again() {
    for (kind, files) in [
        (
            HarnessKind::Pi,
            &["pi-agent/models.json", "pi-agent/settings.json"][..],
        ),
        (
            HarnessKind::Fx,
            &[
                "fx-home/.fx/settings.json",
                "fx-home/.fx/mcp.json",
                "fx-home/.agents/skills/rust",
            ],
        ),
        (
            HarnessKind::OpenCode,
            &[
                "opencode-home/opencode.json",
                "opencode-home/.agents/skills/rust",
            ],
        ),
        (
            HarnessKind::Qwen,
            &[
                "qwen-home/.qwen/settings.json",
                "qwen-home/.qwen/skills/rust",
            ],
        ),
        (HarnessKind::Dsh, &["dsh-home/.dsh/tenaz-patch.yml"]),
        (HarnessKind::Acp, &["acp-session.json"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let skills = [pin("rust")];
        let extras = Extras {
            skills: &skills,
            ..Extras::default()
        };
        let harness = build_with(dir.path(), kind, &extras).unwrap();
        let private = Project::new(dir.path()).private_dir();
        std::fs::remove_dir_all(&private).unwrap();
        let opened = within(
            Duration::from_secs(10),
            harness.open(session_spec(dir.path())),
        )
        .await
        .expect("the launch ends");
        assert!(opened.is_err(), "{kind}: there is no agent to start");
        for file in files {
            assert!(
                std::fs::symlink_metadata(private.join(file)).is_ok(),
                "{kind}: {file} was not written again"
            );
        }
    }
}

#[test]
fn a_configuration_that_cannot_be_written_stops_the_run_before_it_starts() {
    // A folder where the agent's configuration file goes: only that
    // write fails, and the skills are not linked after it.
    for (kind, file, skills, what) in [
        (
            HarnessKind::Fx,
            "fx-home/.fx/settings.json",
            "fx-home/.agents/skills",
            "the fx profile",
        ),
        (
            HarnessKind::OpenCode,
            "opencode-home/opencode.json",
            "opencode-home/.agents/skills",
            "the OpenCode configuration",
        ),
        (
            HarnessKind::Qwen,
            "qwen-home/.qwen/settings.json",
            "qwen-home/.qwen/skills",
            "the Qwen Code settings",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let private = Project::new(dir.path()).private_dir();
        std::fs::create_dir_all(private.join(file)).unwrap();
        let error = build(dir.path(), kind, &[pin("rust")]).unwrap_err();
        let prefix = format!("cannot write {what}: ");
        assert!(error.to_string().starts_with(&prefix), "{error}");
        assert!(!private.join(skills).exists(), "{kind:?} linked its skills");
    }
}

#[test]
fn opencode_may_load_only_the_pinned_skills_unless_every_skill() {
    let pinned = [pin("rust")];
    assert_eq!(
        allowed_skills(&pinned, false),
        Some(vec!["rust".to_owned()])
    );
    assert_eq!(allowed_skills(&[], false), Some(Vec::new()));
    assert_eq!(allowed_skills(&pinned, true), None);
}
