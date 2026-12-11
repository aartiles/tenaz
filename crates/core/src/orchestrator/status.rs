//! `status`: where a run is, from files only, safe while the run works.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::endpoints::Endpoints;
use crate::ledger::{CacheCheck, JournalRecord, Ledger, Phase, ServedBy, SessionRecord};
use crate::memory::{MemorySample, memory_line};
use crate::metrics::{RequestRecord, engine_line, prompt_cache_percent};
use crate::project::{MEMORY_SAMPLES, Project, REQUESTS};
use crate::role::Role;

/// The status text, or a note when the project is not initialized.
pub fn status_text(project: &Project) -> String {
    if let Some(note) = project.legacy_layout_note() {
        return format!("{note}\n");
    }
    let Ok(ledger) = project.load_ledger() else {
        return "Not initialized.\n".to_owned();
    };
    let counts = task_counts(project);
    let active = project.active_run();
    let sessions = sessions(project);
    let requests = requests(project);
    let samples: Vec<MemorySample> = project
        .read_private_if(MEMORY_SAMPLES)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let current = ledger.current.as_ref().map_or_else(
        || "none".to_owned(),
        |c| format!("{} ({} failed attempts)", c.task, c.history.len()),
    );
    let inflight = ledger
        .inflight
        .as_ref()
        .map(|i| format!(", in flight {}", i.label))
        .unwrap_or_default();
    let mut lines = vec![
        format!(
            "Phase: {}{}{}",
            ledger.phase,
            if ledger.phase == Phase::Bootstrap {
                format!(", step {}", ledger.bootstrap_step)
            } else {
                String::new()
            },
            ledger
                .blocked_reason
                .as_ref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ),
        format!(
            "State: {}{}",
            run_state(&ledger, active.is_some()),
            active
                .filter(|p| *p > 0)
                .map(|p| format!(" (pid {p})"))
                .unwrap_or_default()
        ),
    ];
    lines.extend(model_lines(&ledger));
    lines.extend([
        super::preflight::line(ledger.preflight.as_ref()),
        format!(
            "Tasks: {}",
            if counts.is_empty() {
                "none".to_owned()
            } else {
                counts
                    .iter()
                    .map(|(k, n)| format!("{k} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ),
        format!("Current: {current}{inflight}"),
        context_budget_line(&ledger),
        format!(
            "Sessions: {} ({} stopped or failed), compactions {}",
            sessions.len(),
            sessions.iter().filter(|s| !s.ok).count(),
            sessions.iter().map(|s| s.compactions).sum::<u32>()
        ),
        engine_line(&requests, cache_percent(&ledger, &requests)),
        memory_line(&samples),
    ]);
    format!("{}{}\n", lines.join("\n"), files_lines(project))
}

/// The lines on the run's own files: the tool calls the proxy repaired,
/// when any, and where the private folder is.
fn files_lines(project: &Project) -> String {
    let mut text = String::new();
    let repairs = tool_repairs(project);
    if repairs > 0 {
        let _ = write!(
            text,
            "
Tool-call repairs: {repairs} (tool-call arguments the proxy fixed before the harness saw them; {TOOL_REPAIRS} in the private folder)"
        );
    }
    let _ = write!(
        text,
        "\nPrivate folder: {} (the run log, the sessions' prompts and logs)",
        project.private_dir().display()
    );
    text
}

/// The engine proxy's log of repaired tool-call arguments, in the private folder.
pub const TOOL_REPAIRS: &str = "tool-repairs.jsonl";

/// `Context budget: N tokens`, the builder's when roles have their own
/// models, and the cap after a memory failure when it holds the builder
/// back (a raise toward a larger model's budget can pass it).
fn context_budget_line(ledger: &Ledger) -> String {
    let whose = if ledger.config.role_models.is_empty() {
        ""
    } else {
        " for the builder"
    };
    let budget = ledger.builder_budget_tokens();
    let cap = ledger
        .cap_for(Role::Builder)
        .filter(|c| *c < budget)
        .map(|c| format!(", lowered to {c} after the engine ran out of memory"))
        .unwrap_or_default();
    format!("Context budget: {budget} tokens{whose}{cap}")
}

/// The `Model:` line and, when some roles have a model, a thinking level
/// or an endpoint of their own, the `Role models:`, `Role thinking:` and
/// `Role endpoints:` lines after it, and a `Role harnesses:` line when
/// some roles run in a harness of their own (ADR 0054).
fn model_lines(ledger: &Ledger) -> Vec<String> {
    let config = &ledger.config;
    let mut lines = vec![format!(
        "Model: {} (thinking {}), {} {}",
        config.model,
        config.thinking.as_deref().unwrap_or("default"),
        config.harness,
        config.harness_version
    )];
    if !config.role_models.is_empty() {
        // A role on another endpoint is named by that endpoint. The harness
        // still gets the run's provider for every role, and `--json` keeps
        // that name.
        let models: Vec<String> = config
            .role_models
            .iter()
            .map(|(role, m)| {
                let name = match config.served_by(*role) {
                    ServedBy::Endpoint(endpoint) => format!("{endpoint}/{}", m.id),
                    ServedBy::Agent(kind) => format!("{kind}/{}", m.id),
                    ServedBy::Engine => m.model.clone(),
                };
                format!("{role} {name} ({} tokens)", m.context_window)
            })
            .collect();
        let swapped = if ledger.launch.swap_models {
            "; one loaded at a time (--swap-models)"
        } else {
            ""
        };
        lines.push(format!("Role models: {}{swapped}", models.join(", ")));
    }
    if !config.role_thinking.is_empty() {
        let levels: Vec<String> = config
            .role_thinking
            .iter()
            .map(|(role, level)| format!("{role} {level}"))
            .collect();
        lines.push(format!("Role thinking: {}", levels.join(", ")));
    }
    if !config.endpoints.is_empty() {
        let served: Vec<String> = Role::ALL
            .into_iter()
            // A role a subscription agent serves is not its endpoint's.
            .filter(|role| !matches!(config.served_by(*role), ServedBy::Agent(_)))
            .filter_map(|role| {
                let (name, e) = config.endpoints.for_role(role)?;
                Some(format!(
                    "{role} {name} at {} (key in ${})",
                    e.url, e.key_env
                ))
            })
            .collect();
        lines.push(format!("Role endpoints: {}", served.join(", ")));
    }
    // The pins as `run.json` holds them, a hand-edited one on the run's
    // own kind included, which runs in the run's harness, metered; any
    // other role is metered unless its kind is a subscription's.
    if !config.role_harnesses.is_empty() {
        let harnesses: Vec<String> = config
            .role_harnesses
            .iter()
            .map(|(role, h)| role_harness_entry(*role, h, config.metered(*role)))
            .collect();
        lines.push(format!("Role harnesses: {}", harnesses.join(", ")));
    }
    lines
}

/// A role's harness on the `Role harnesses:` line: its kind and version,
/// and whether the run counts its tokens (ADR 0054).
fn role_harness_entry(
    role: Role,
    pinned: &crate::role_harnesses::RoleHarness,
    metered: bool,
) -> String {
    let unmetered = if metered { "" } else { " (unmetered)" };
    format!("{role} {} {}{unmetered}", pinned.kind, pinned.version)
}

/// How many tool calls the engine proxy repaired.
fn tool_repairs(project: &Project) -> usize {
    project.read_private_if(TOOL_REPAIRS).map_or(0, |text| {
        text.lines().filter(|l| !l.trim().is_empty()).count()
    })
}

/// Tasks per status, in the order the backlog first shows each status.
fn task_counts(project: &Project) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for card in project.load_backlog().backlog.cards() {
        let key = card.status.to_string();
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    counts
}

fn requests(project: &Project) -> Vec<RequestRecord> {
    project
        .read_private_if(REQUESTS)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Whether the engine reports cached tokens, as the preflight saw it.
fn cache_reported(ledger: &Ledger) -> Option<bool> {
    ledger.preflight.as_ref().and_then(|p| p.cache_reported)
}

/// The share of prompt tokens read from the cache; `None` without
/// requests, or when the engine does not report cached tokens.
fn cache_percent(ledger: &Ledger, requests: &[RequestRecord]) -> Option<f64> {
    let unreported = ledger
        .preflight
        .as_ref()
        .is_some_and(|p| p.cache_check() == CacheCheck::NotReported);
    prompt_cache_percent(requests).filter(|_| !unreported)
}

fn sessions(project: &Project) -> Vec<SessionRecord> {
    project
        .journal()
        .into_iter()
        .filter_map(|e| match e.record {
            JournalRecord::Session(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// Where the run stands, in one word: `running` while a `tenaz run` works
/// on it, else `complete`, `complete_with_gaps`, `blocked`, `paused`, or
/// `interrupted` (the last run ended without pausing, killed or failed;
/// `tenaz run` continues it).
pub fn run_state(ledger: &Ledger, active: bool) -> &'static str {
    match ledger.phase {
        _ if active => "running",
        Phase::Complete => "complete",
        Phase::CompleteWithGaps => "complete_with_gaps",
        Phase::Blocked => "blocked",
        _ if ledger.paused_at.is_some() => "paused",
        _ => "interrupted",
    }
}

/// The run's other endpoints by name, with the variable of each one's key
/// (`key_env`), for `status --json`.
fn endpoints_json(endpoints: &Endpoints) -> Value {
    endpoints
        .declared()
        .iter()
        .map(|(name, e)| (name.clone(), json!({"url": e.url, "key_env": e.key_env})))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The status as one JSON object, for scripts and agents. Its field names
/// stay stable across versions.
pub fn status_json(project: &Project) -> Value {
    if let Some(note) = project.legacy_layout_note() {
        return json!({"initialized": false, "note": note});
    }
    let Ok(ledger) = project.load_ledger() else {
        return json!({"initialized": false});
    };
    let tasks: serde_json::Map<String, Value> = task_counts(project)
        .into_iter()
        .map(|(k, n)| (k, json!(n)))
        .collect();
    let sessions = sessions(project);
    let pid = project.active_run();
    json!({
        "initialized": true,
        "phase": ledger.phase.as_str(),
        "state": run_state(&ledger, pid.is_some()),
        "pid": pid.filter(|p| *p > 0),
        "blocked_reason": ledger.blocked_reason,
        "last_error": ledger.last_error,
        "paused_at": ledger.paused_at,
        "ended_at": ledger.ended_at,
        "tasks": tasks,
        "current": ledger.current.as_ref().map(|c| json!({
            "task": c.task,
            "failed_attempts": c.history.len(),
        })),
        "inflight": ledger.inflight,
        "sessions": sessions.len(),
        "sessions_failed": sessions.iter().filter(|s| !s.ok).count(),
        "tool_repairs": tool_repairs(project),
        "prompt_cache_reported": cache_reported(&ledger),
        "prompt_cache_percent": cache_percent(&ledger, &requests(project)),
        "model": ledger.config.model,
        "role_models": ledger
            .config
            .role_models
            .iter()
            .map(|(role, m)| (role.as_str(), json!({
                "model": m.model,
                "context_window": m.context_window,
            })))
            .collect::<BTreeMap<_, _>>(),
        "thinking": ledger.config.thinking,
        "role_thinking": ledger
            .config
            .role_thinking
            .iter()
            .map(|(role, level)| (role.as_str(), level))
            .collect::<BTreeMap<_, _>>(),
        "endpoints": endpoints_json(&ledger.config.endpoints),
        "role_endpoints": ledger.config.endpoints.by_role(),
        "role_harnesses": ledger
            .config
            .role_harnesses
            .iter()
            .map(|(role, h)| (role.as_str(), json!({
                "kind": h.kind,
                "version": h.version,
                "metered": ledger.config.metered(*role),
            })))
            .collect::<BTreeMap<_, _>>(),
        "swap_models": ledger.launch.swap_models,
        "harness": ledger.config.harness,
        "origin": ledger.origin,
        "private_dir": project.private_dir(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{HarnessKind, ModelConfig};
    use crate::params::RunParams;
    use crate::role::Role;
    use crate::role_models::RoleModel;

    fn project_with(role_models: BTreeMap<Role, RoleModel>) -> (tempfile::TempDir, Project) {
        project_capped(role_models, None)
    }

    /// A text-only model named `provider/id`, as `init` pins it.
    fn role_model(model: &str, context_window: u64) -> RoleModel {
        let (_, id) = model.split_once('/').expect("model as provider/id");
        RoleModel {
            model: model.into(),
            id: id.into(),
            context_window,
            input: vec!["text".into()],
        }
    }

    /// Gives `roles` to the endpoint `cloud` in the project's `run.json`.
    fn serve_from_cloud(project: &Project, roles: &[Role]) {
        let mut ledger = project.load_ledger().unwrap();
        ledger.config.endpoints =
            Endpoints::one("cloud", "https://api.example.com/v1", "CLOUD_KEY", roles);
        project.save_ledger(&ledger).unwrap();
    }

    fn project_capped(
        role_models: BTreeMap<Role, RoleModel>,
        context_cap: Option<u64>,
    ) -> (tempfile::TempDir, Project) {
        let work = tempfile::tempdir().unwrap();
        let project = Project::new(work.path()).with_private_dir(work.path().join("git/tenaz"));
        let config = ModelConfig {
            harness: HarnessKind::Fx,
            harness_version: "0.0.14".into(),
            model: "sushi/A".into(),
            provider: Some("sushi".into()),
            id: "A".into(),
            base_url: None,
            context_window: 131_072,
            input: vec!["text".into()],
            thinking: None,
            role_models,
            role_thinking: BTreeMap::new(),
            endpoints: crate::endpoints::Endpoints::default(),
            role_harnesses: std::collections::BTreeMap::new(),
        };
        let mut ledger = Ledger::new(
            "t".into(),
            "b".into(),
            "s".into(),
            "0".into(),
            config,
            RunParams::default(),
            vec![],
        );
        ledger.context_cap = context_cap;
        project.save_ledger(&ledger).unwrap();
        (work, project)
    }

    #[test]
    fn status_names_the_roles_that_think_at_their_own_level() {
        let (_work, project) = project_with(BTreeMap::new());
        let mut ledger = project.load_ledger().unwrap();
        ledger.config.role_thinking = BTreeMap::from([
            (Role::Builder, "low".to_owned()),
            (Role::Reviewer, "high".to_owned()),
        ]);
        project.save_ledger(&ledger).unwrap();
        let text = status_text(&project);
        assert!(
            text.contains("\nRole thinking: builder low, reviewer high\n"),
            "{text}"
        );
        let json = status_json(&project);
        assert_eq!(
            json["role_thinking"],
            json!({"builder": "low", "reviewer": "high"})
        );
        assert_eq!(json["thinking"], json!(null));
    }

    #[test]
    fn status_names_the_roles_served_by_another_endpoint_and_its_key_s_variable() {
        let (_work, project) = project_with(BTreeMap::new());
        serve_from_cloud(&project, &[Role::Reviewer, Role::FinalReviewer]);
        let text = status_text(&project);
        assert!(
            text.contains(
                "\nRole endpoints: reviewer cloud at https://api.example.com/v1 (key in $CLOUD_KEY), \
                 final-reviewer cloud at https://api.example.com/v1 (key in $CLOUD_KEY)\n"
            ),
            "{text}"
        );
        let json = status_json(&project);
        assert_eq!(
            json["endpoints"],
            json!({"cloud": {"url": "https://api.example.com/v1", "key_env": "CLOUD_KEY"}})
        );
        assert_eq!(
            json["role_endpoints"],
            json!({"reviewer": "cloud", "final-reviewer": "cloud"})
        );
    }

    #[test]
    fn status_names_the_roles_that_run_in_a_harness_of_their_own() {
        let (_work, project) = project_with(BTreeMap::new());
        let mut ledger = project.load_ledger().unwrap();
        let pinned = |kind| crate::role_harnesses::RoleHarness {
            kind,
            version: "1.2.0".to_owned(),
        };
        ledger.config.role_harnesses = BTreeMap::from([
            (Role::Reviewer, pinned(crate::ledger::HarnessKind::OpenCode)),
            (Role::Replan, pinned(crate::ledger::HarnessKind::Codex)),
        ]);
        let frontier = role_model("openai/frontier", 200_000);
        ledger.config.role_models = BTreeMap::from([(Role::Replan, frontier)]);
        project.save_ledger(&ledger).unwrap();
        let text = status_text(&project);
        assert!(
            text.contains(
                "\nRole harnesses: reviewer opencode 1.2.0, replan codex 1.2.0 (unmetered)\n"
            ),
            "{text}"
        );
        // A subscription agent's model is named by the agent, not the engine.
        assert!(
            text.contains("replan codex/frontier (200000 tokens)"),
            "{text}"
        );
        let json = status_json(&project);
        assert_eq!(
            json["role_harnesses"],
            json!({
                "reviewer": {"kind": "opencode", "version": "1.2.0", "metered": true},
                "replan": {"kind": "codex", "version": "1.2.0", "metered": false},
            })
        );
    }

    #[test]
    fn a_role_model_on_another_endpoint_is_named_by_that_endpoint() {
        let (_work, project) = project_with(BTreeMap::from([
            (Role::Builder, role_model("sushi/B", 65536)),
            (Role::Reviewer, role_model("sushi/frontier", 60000)),
        ]));
        serve_from_cloud(&project, &[Role::Reviewer]);
        let text = status_text(&project);
        assert!(
            text.contains(
                "\nRole models: builder sushi/B (65536 tokens), reviewer cloud/frontier (60000 tokens)\n"
            ),
            "{text}"
        );
        // The harness's name, which scripts read.
        assert_eq!(
            status_json(&project)["role_models"]["reviewer"]["model"],
            "sushi/frontier"
        );
    }

    #[test]
    fn status_names_the_roles_played_by_another_model() {
        let reviewer = role_model("sushi/B", 65536);
        let (_work, project) = project_with(BTreeMap::from([(Role::Reviewer, reviewer)]));
        let text = status_text(&project);
        assert!(
            text.contains(
                "Model: sushi/A (thinking default), fx 0.0.14\nRole models: reviewer sushi/B (65536 tokens)\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "\nPrivate folder: {} ",
                project.root().join("git/tenaz").display()
            )),
            "{text}"
        );
        let json = status_json(&project);
        assert_eq!(json["private_dir"], json!(project.root().join("git/tenaz")));
        assert_eq!(json["model"], "sushi/A");
        assert_eq!(
            json["role_models"],
            json!({"reviewer": {"model": "sushi/B", "context_window": 65536}})
        );
    }

    #[test]
    fn status_says_when_the_role_models_are_swapped() {
        let reviewer = role_model("sushi/B", 65536);
        let (_work, project) = project_with(BTreeMap::from([(Role::Reviewer, reviewer)]));
        assert_eq!(status_json(&project)["swap_models"], false);
        let mut ledger = project.load_ledger().unwrap();
        ledger.launch.swap_models = true;
        project.save_ledger(&ledger).unwrap();
        let text = status_text(&project);
        assert!(
            text.contains(
                "Role models: reviewer sushi/B (65536 tokens); one loaded at a time (--swap-models)\n"
            ),
            "{text}"
        );
        assert_eq!(status_json(&project)["swap_models"], true);
    }

    #[test]
    fn the_context_budget_is_the_builder_s_model_s() {
        let builder = role_model("sushi/B", 65536);
        let (_work, project) = project_with(BTreeMap::from([(Role::Builder, builder)]));
        let text = status_text(&project);
        assert!(
            text.contains("Context budget: 42598 tokens for the builder\n"),
            "{text}"
        );
    }

    /// A cap raised toward a larger model's budget no longer holds the
    /// builder back.
    #[test]
    fn a_cap_is_shown_only_while_it_lowers_the_builder_s_budget() {
        let line = |cap| {
            let (_work, project) = project_capped(BTreeMap::new(), Some(cap));
            let text = status_text(&project);
            text.lines()
                .find(|l| l.starts_with("Context budget:"))
                .map(str::to_owned)
        };
        assert_eq!(
            line(49_190).as_deref(),
            Some(
                "Context budget: 85196 tokens, lowered to 49190 after the engine ran out of memory"
            )
        );
        assert_eq!(
            line(109_791).as_deref(),
            Some("Context budget: 85196 tokens")
        );
    }

    /// A builder on another endpoint is under no cap, so none is shown
    /// (ADR 0049).
    #[test]
    fn no_cap_is_shown_for_a_builder_on_another_endpoint() {
        let builder = role_model("cloud/B", 131_072);
        let (_work, project) =
            project_capped(BTreeMap::from([(Role::Builder, builder)]), Some(49_190));
        serve_from_cloud(&project, &[Role::Builder]);
        let text = status_text(&project);
        assert!(
            text.contains("\nContext budget: 85196 tokens for the builder\n"),
            "{text}"
        );
    }

    /// A `run.json` edited by hand so that a role names an endpoint it
    /// does not list does not load, and says which.
    #[test]
    fn a_run_json_with_a_role_on_a_missing_endpoint_does_not_load() {
        let (_work, project) = project_with(BTreeMap::new());
        let path = project.ledger_path();
        let mut json: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        json["config"]["roleEndpoints"] = json!({"reviewer": "cloud"});
        std::fs::write(&path, json.to_string()).unwrap();
        let error = project.load_ledger().unwrap_err();
        assert!(
            error.to_string().starts_with(
                "run.json: roleEndpoints.reviewer names cloud, which endpoints does not list"
            ),
            "{error}"
        );
    }

    #[test]
    fn without_role_models_status_has_no_line_and_an_empty_map() {
        let (_work, project) = project_with(BTreeMap::new());
        let text = status_text(&project);
        assert!(!text.contains("Role models"), "{text}");
        assert!(!text.contains("Role thinking"), "{text}");
        assert!(!text.contains("Role endpoints"), "{text}");
        assert!(!text.contains("Role harnesses"), "{text}");
        assert!(text.contains("Context budget: 85196 tokens\n"), "{text}");
        let json = status_json(&project);
        for map in [
            "role_models",
            "role_thinking",
            "endpoints",
            "role_endpoints",
            "role_harnesses",
        ] {
            assert_eq!(json[map], json!({}), "{map}");
        }
    }
}
