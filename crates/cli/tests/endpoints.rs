//! A run that gives its reviewer to another endpoint (ADR 0049), end to
//! end with the fake harness and a local stand-in for a cloud API.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use common::tenaz;

const KEY: &str = "sk-e2e-test";

/// A cloud API on a free local port that answers every request with
/// `status` and `body`, keeping each request's line and its
/// `authorization` header, the value as sent (with its leading space).
fn cloud(status: &'static str, body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let line = line.trim_end();
                // A header's name is matched in any case, its value as sent.
                let authorization = line
                    .split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"));
                if request.is_empty() {
                    request.push(line.to_owned());
                } else if let Some((_, value)) = authorization {
                    request.push(format!("authorization:{value}"));
                }
            }
            kept.lock().unwrap().push(request.join(" | "));
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), seen)
}

/// `tenaz init`, run by `tenaz`, of a project with the fake harness and
/// `endpoint_args`: the project and how `init` ended.
fn init(tenaz: &mut Command, work: &Path, endpoint_args: &[String]) -> (PathBuf, Output) {
    let brief = work.join("brief.md");
    std::fs::write(&brief, "# Fake brief\n\nBuild four trivial files.\n").unwrap();
    let project = work.join("project");
    let out = tenaz
        .args(["init", "--project"])
        .arg(&project)
        .arg("--brief")
        .arg(&brief)
        .args(["--harness", "fake", "--model", "fake", "--provider", "fake"])
        .args(endpoint_args)
        .args(common::FAST)
        .output()
        .unwrap();
    (project, out)
}

/// A project initialised with the fake harness and `endpoint_args`, and
/// what `init` printed.
fn init_project(work: &Path, endpoint_args: &[String]) -> (PathBuf, String) {
    let (project, out) = init(tenaz().env("CLOUD_KEY", KEY), work, endpoint_args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (project, String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The flags that give the reviewer, playing `frontier`, to the endpoint
/// `cloud` at `url`, its key in `CLOUD_KEY`.
fn cloud_reviewer(url: &str) -> [String; 5] {
    [
        "--model-for=reviewer=frontier".to_owned(),
        "--context-window-for=reviewer=200000".to_owned(),
        format!("--endpoint=cloud={url}"),
        "--endpoint-key=cloud=CLOUD_KEY".to_owned(),
        "--endpoint-for=reviewer=cloud".to_owned(),
    ]
}

/// A project whose reviewer plays `frontier` on the endpoint `cloud` at
/// `url`, its key in `CLOUD_KEY`, and what `init` printed.
fn init_with_cloud_reviewer(work: &Path, url: &str) -> (PathBuf, String) {
    init_project(work, &cloud_reviewer(url))
}

/// `tenaz run` refuses a key's variable that is set but empty, so `init`
/// refuses it too, rather than pin a run that cannot start.
#[test]
fn init_refuses_an_empty_key_variable() {
    let work = tempfile::tempdir().unwrap();
    let args = cloud_reviewer("http://127.0.0.1:9/v1");
    let (project, out) = init(tenaz().env("CLOUD_KEY", ""), work.path(), &args);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("--endpoint-key cloud: no variable of that name holds a key"),
        "{stderr}"
    );
    assert!(
        !project.join(".tenaz/run.json").exists(),
        "init pinned the run"
    );
}

/// `init` gives `tenaz run` as the next step and names the variable the
/// run reads the endpoint's key from; with no endpoint, it names none.
#[test]
fn init_gives_run_as_next_step_and_names_the_keys_variables() {
    let work = tempfile::tempdir().unwrap();
    let (_, said) = init_with_cloud_reviewer(work.path(), "http://127.0.0.1:9/v1");
    assert!(said.contains("Next: tenaz run --project"), "{said}");
    assert!(
        said.contains("reads the endpoints' keys from $CLOUD_KEY"),
        "{said}"
    );
    let plain = tempfile::tempdir().unwrap();
    let (_, said) = init_project(plain.path(), &[]);
    assert!(said.contains("Next: tenaz run --project"), "{said}");
    assert!(!said.contains("endpoints' keys"), "{said}");
}

/// Every file under `dir` that contains the test key.
fn files_with_key(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_with_key(&path));
        } else if std::fs::read(&path)
            .unwrap()
            .windows(KEY.len())
            .any(|w| w == KEY.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

fn run(project: &Path) -> Output {
    tenaz()
        .env("CLOUD_KEY", KEY)
        .args(["run", "--project"])
        .arg(project)
        .output()
        .unwrap()
}

/// `tenaz run` starts such a run: it asks the endpoint for its models
/// with its key once, and its reviewer sessions are journaled as served
/// by the endpoint. The fake harness sends no requests, so this shows no
/// session's traffic reaching the endpoint: the proxy's tests do that.
#[test]
fn a_run_with_a_reviewer_on_another_endpoint_completes() {
    let (url, seen) = cloud("200 OK", r#"{"object":"list","data":[{"id":"frontier"}]}"#);
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), &url);
    let ran = run(&project);
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{stderr}");
    assert!(stderr.contains("Run finished: COMPLETE"), "{stderr}");
    assert_eq!(
        *seen.lock().unwrap(),
        [format!(
            "GET /v1/models HTTP/1.1 | authorization: Bearer {KEY}"
        )]
    );
    // Each session is journaled as served by `cloud` exactly when it is
    // the reviewer's.
    let journal = std::fs::read_to_string(project.join(".tenaz/journal.jsonl")).unwrap();
    let sessions: Vec<serde_json::Value> = journal
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|entry: &serde_json::Value| entry.get("role").is_some())
        .collect();
    assert!(
        sessions.iter().any(|s| s["role"] == "reviewer"),
        "{journal}"
    );
    for session in &sessions {
        let on_cloud = session.get("endpoint") == Some(&serde_json::json!("cloud"));
        assert_eq!(on_cloud, session["role"] == "reviewer", "{session}");
    }
    // The key is in no file the run wrote, in the project or beside it
    // (run.json, the journal, the run's logs), nor in a commit.
    assert_eq!(files_with_key(work.path()), Vec::<PathBuf>::new());
    let history = Command::new("git")
        .args(["log", "-p", "--all"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(history.status.success(), "git log failed");
    assert!(
        !String::from_utf8_lossy(&history.stdout).contains(KEY),
        "a commit holds the key"
    );
}

/// The key goes in the clear to an endpoint on this machine, so the check
/// before the first session reaches it directly, never through the HTTP
/// proxy the environment names, which would see the key.
#[test]
fn a_plain_http_endpoint_is_checked_directly_not_through_http_proxy() {
    // It lists no model, so the run stops at the check.
    let (url, seen) = cloud("200 OK", r#"{"object":"list","data":[]}"#);
    // A forward proxy, as the environment names it: an origin. It
    // answers every request 502. reqwest reads these variables.
    let (proxy, proxied) = cloud("502 Bad Gateway", r#"{"error":"proxy"}"#);
    let proxy = proxy.trim_end_matches("/v1");
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), &url);
    let ran = tenaz()
        .env("CLOUD_KEY", KEY)
        .env("HTTP_PROXY", proxy)
        .env("http_proxy", proxy)
        .env("ALL_PROXY", proxy)
        .env("all_proxy", proxy)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .args(["run", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    let proxied = proxied.lock().unwrap();
    assert!(
        !proxied.iter().any(|request| request.contains(KEY)),
        "{proxied:?}\n{stderr}"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [format!(
            "GET /v1/models HTTP/1.1 | authorization: Bearer {KEY}"
        )],
        "{stderr}"
    );
}

/// The processes a run starts do not get the key's variable: here git,
/// whose hook writes out the environment it was given.
#[test]
fn a_run_starts_no_process_with_the_key_s_variable() {
    let (url, _) = cloud("200 OK", r#"{"object":"list","data":[{"id":"frontier"}]}"#);
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), &url);
    let hooks = work.path().join("hooks");
    std::fs::create_dir(&hooks).unwrap();
    let seen = work.path().join("hook-env");
    let hook = hooks.join("post-commit");
    std::fs::write(&hook, format!("#!/bin/sh\nenv >> '{}'\n", seen.display())).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let ran = tenaz()
        .env("CLOUD_KEY", KEY)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", &hooks)
        .args(["run", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{stderr}");
    // The hook runs only if git is given the run's GIT_CONFIG_* variables.
    let env = std::fs::read_to_string(&seen).expect("git ran the hook");
    assert!(env.lines().any(|l| l == "GIT_CONFIG_COUNT=1"));
    let leaked: Vec<&str> = env
        .lines()
        .filter(|l| l.starts_with("CLOUD_KEY=") || l.contains(KEY))
        .collect();
    assert_eq!(leaked, Vec::<&str>::new());
}

/// A key's variable emptied after `init` stops `tenaz run` before it
/// asks the endpoint anything, naming the variable.
#[test]
fn a_run_whose_key_variable_is_empty_stops_before_any_session() {
    let (url, seen) = cloud("200 OK", r#"{"object":"list","data":[{"id":"frontier"}]}"#);
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), &url);
    let ran = tenaz()
        .env("CLOUD_KEY", "")
        .args(["run", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("export CLOUD_KEY"), "{stderr}");
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
    let journal = std::fs::read_to_string(project.join(".tenaz/journal.jsonl")).unwrap_or_default();
    assert!(!journal.contains(r#""role":"#), "{journal}");
}

/// An endpoint that refuses its key stops the run before its first
/// session, naming the key's variable, never the key or the URL.
#[test]
fn a_run_whose_endpoint_refuses_its_key_stops_before_any_session() {
    let (url, _) = cloud("401 Unauthorized", r#"{"error":"bad key"}"#);
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), &url);
    let ran = run(&project);
    let stderr = String::from_utf8_lossy(&ran.stderr);
    // An error, 1, not a run that stopped short (3, 4 or 5 in
    // `run_exit_code`).
    assert_eq!(ran.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("the endpoint cloud refused its key (401)")
            && stderr.contains("the key in CLOUD_KEY"),
        "{stderr}"
    );
    let port = url.trim_end_matches("/v1").rsplit(':').next().unwrap();
    assert!(
        !stderr.contains(KEY) && !stderr.contains(&format!(":{port}")),
        "{stderr}"
    );
    assert_eq!(files_with_key(work.path()), Vec::<PathBuf>::new());
    // No journal at all, or one with no session in it.
    let journal = std::fs::read_to_string(project.join(".tenaz/journal.jsonl")).unwrap_or_default();
    assert!(!journal.contains(r#""role":"#), "{journal}");
}

/// `tenaz run --no-proxy` is refused for such a run, and `run.json` is
/// left as it was: no later run has to undo it.
#[test]
fn no_proxy_is_refused_and_not_saved() {
    let work = tempfile::tempdir().unwrap();
    let (project, _) = init_with_cloud_reviewer(work.path(), "http://127.0.0.1:9/v1");
    let pinned = project.join(".tenaz/run.json");
    let before = std::fs::read(&pinned).unwrap();
    let ran = tenaz()
        .env("CLOUD_KEY", KEY)
        .args(["run", "--no-proxy", "--project"])
        .arg(&project)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("needs the engine proxy"), "{stderr}");
    assert_eq!(std::fs::read(&pinned).unwrap(), before);
}
