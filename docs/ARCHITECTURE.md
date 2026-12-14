# Architecture

The runner is a Cargo workspace. Dependencies point inwards: adapters depend
on the core, the core depends on nothing of theirs.

```text
crates/
  core/      tenaz-core      domain + ports + orchestration. No process, network or git code.
  adapters/  tenaz-adapters  git, verify and heavy-job runners, macOS memory probe, notifier, engine adapters
                           (generic commands, a load API as Sushi's), media adapters (ComfyUI, OpenAI Images, a 3D API),
                           Prometheus metrics, the check of another endpoint's models (ADR 0049),
                           the sign-in check that asks a subscription agent's own CLI
                           (`sign_in::VendorCli`, ADR 0054),
                           the HTTP clients (`http`: the system's certificates, a direct one for a
                           key sent in the clear).
  proxy/     tenaz-proxy     OpenAI-compatible reverse proxy: per-request usage, hold while swapping,
                           engine error messages, tool-argument repair, the session's
                           role's reasoning effort (ADR 0042), lowered after a cut reply,
                           the run's output limit on requests without one
                           (ADR 0041), replies at the output limit reported as cut,
                           a request Sushi refuses for its output limit sent again once
                           with the limit that fits (ADR 0046), one refused for its word
                           for no reasoning sent again with the other (ADR 0048), a
                           session's requests sent to its role's endpoint with that
                           endpoint's key (ADR 0049), and
                           a harness's own compaction request refused when set (Qwen Code and
                           dsh, ADRs 0022, 0030), for each of the run's harnesses (ADR 0054),
                           earlier reasoning removed in steps over a budget (ADRs 0023, 0028), and
                           a note in place of a video file (ADR 0024).
  acp/       tenaz-acp       HarnessAdapter over ACP (fx, OpenCode, Qwen Code, dsh, Codex's adapter, any ACP agent), harness as a subprocess.
  pi/        tenaz-pi        HarnessAdapter over Pi's `--mode rpc` JSON lines, one Pi process per session.
  mcp/       tenaz-mcp       MCP server (streamable HTTP) exposing media tools that take the lease.
  cli/       tenaz           the `tenaz` binary: init (flags or the setup wizard), run, status,
                           finish, guide (prints the agent skill in skills/tenaz/SKILL.md).
```

## Core (`tenaz-core`)

Pure modules, each unit-tested without I/O:

| Module | Responsibility |
|---|---|
| `params` | Run parameters, defaults and `key=value` overrides pinned in `run.json`. |
| `task` | Task IDs (`T007`, `T007a`), statuses, card frontmatter parse and field updates. |
| `spec` | Requirement lines (`- R1: ...`, `manual:`) and coverage. |
| `backlog` | Card validation, dependency DAG, resolved and ready tasks. |
| `conflict` | A builder's declared conflict with checks of done tasks, and which checks a card's `amends` may name (ADR 0009, 0018). |
| `job` | A heavy job a builder declares, and the report of how it ran (ADR 0010). |
| `verify` | The `verify` contract: last-line JSON, exit code, clipping; whether a builder attempt passed. |
| `leftover` | Which processes `verify`, a heavy job or an agent session left running in a session of their own or in a group whose leader is gone, from `ps` and `lsof` output, and the sweep that stops them, sparing what the engine's own commands started (ADR 0031, ADR 0039, ADR 0051). |
| `watchdog` | Loop, repeat, idle, big-output, context, turn, compaction, tool-time, provider-error and outside-write rules; emits steer, abort or interrupt (stop the turn, prompt again). |
| `novelty` | Whether a tool call reads something new for the idle rule: a read tool's new arguments, or a path a shell command or another tool's `path` names for the first time (ADR 0029). |
| `mcp_servers` | The user's own MCP servers (`--mcp name=url`): parsing them, and which harnesses are given them (ADR 0032). |
| `mesh` | The `generate_3d` tool's paths, which must stay inside the project, what counts as a GLB, and 3D model names (ADR 0020). |
| `write_scope` | Where a session may write without the sandbox, and whether a write tool's target is outside it (ADR 0008). |
| `session` | Harness-neutral session events, usage, metrics, outcome classification (engine failure, capacity limit, image refusal, refused request). |
| `briefing` | Prompt packing: role prompt (for the bootstrap, its step's part), spec, map, card, notes, continuation notes. |
| `trail` | What a session did, from its events, for the session that continues it: files its write tools wrote, the last check and the end of its result, the last words; the trails of one work's sessions add up, and `briefing` puts them into words (ADR 0045). |
| `role` | The session roles, their prompt paths and what a steered session is asked to write before it stops. |
| `role_models` | The `--model-for ROLE=ID` and `--thinking-for ROLE=LEVEL` maps: their checks at `init` and the models and levels pinned in `run.json` (ADRs 0011, 0042). |
| `role_repin` | `tenaz run --harness-for/--model-for/--context-window-for` on a started run: the roles they name, each moved with `init`'s checks (`check_subscriptions`, `check_pins`, one window per model, a model and window for a role on an endpoint), and the `roles-changed` record of what changed; the CLI saves it with the record under the run lock, and a run checks, once it takes the lock, that `run.json` is still what it read (ADR 0057). |
| `role_harnesses` | The `--harness-for ROLE=HARNESS` map: its checks at `init` (a subscription agent's model, window and no endpoint, `check_subscriptions`), and at `tenaz run`, before anything starts, the same rules on the pins `run.json` holds, so a hand-edited one cannot put a role on `fake` or the run's own kind, a subscription role without a model of its own or on an endpoint, every role on a subscription or the run itself on one (`check_pins`), and the harness kind and version of each role pinned in `run.json` (ADR 0054). A role on a subscription kind (`HarnessKind::is_subscription`) is `ServedBy::Agent` and unmetered: its failures are its own, as an endpoint's are. |
| `agent_host` | What each harness kind's agent needs of the machine when it keeps the user's `HOME`: its state folders, which the sandbox lets every session write, its configuration files, which it protects, and its vendor's key variables, which the agent starts without; and whether a `sandboxDenyRead` folder hides a state folder (ADR 0054). Only Codex needs any: `~/.codex` or an absolute `CODEX_HOME` (`UserHome`); a relative one is dropped. |
| `sign_in` | How the user is signed in to a subscription agent, read from what its CLI says (`read_codex_status`), and why the roles on it cannot start unless it is to their subscription (`refusal`; ADR 0054). |
| `quota` | Whether the run waits for a subscription agent's usage limit to reset and how long, or blocks: the reset plus a margin, or a try again every 15 minutes with no reset, within `quotaWaitMaxSec` for a session's waits in all (ADR 0054). |
| `rfc3339` | Times as RFC 3339 text in UTC, written and read. |
| `endpoints` | The `--endpoint NAME=URL`, `--endpoint-key NAME=ENV` and `--endpoint-for ROLE=NAME` flags: their checks at `init` and the endpoints, key variables and roles pinned in `run.json`, and the dial that names the endpoint of the session whose harness runs (ADR 0049). |
| `cache_report` | Whether the engine's usage names its cached tokens, noted by the engine proxy for the preflight. |
| `effort` | A thinking level's reasoning effort, one step lower after a reply cut at the output limit, and the dial that carries each session's to the engine proxy (ADR 0042). |
| `output_limit` | Whether a pinned `maxOutputTokens` fits each role's window: refused at `init` and `run` when it leaves no room for a prompt, warned about past the context budget (ADR 0041). |
| `ownership` | Which paths each role may write; the rest is reverted. A split task's builder may also correct its ancestors' notes (ADR 0013). |
| `ledger` | `run.json` and the `journal.jsonl` record types, and which roles' next session runs at a lower effort. |
| `metrics` | Engine Prometheus counters, per-request deltas, engine summary. |
| `memory` | Memory samples and per-session windows. |
| `lease` | One resident engine: the lease manager state machine over the engine and media ports, the heavy jobs builders declare (ADR 0010), and the swap between the run's models when one is loaded at a time (`residency.rs`, ADR 0015). |

`ports` declares the traits the orchestration needs: `Harness` and
`Session`, `Vcs`, `VerifyRunner`, `JobRunner`, `Clock`, `Notifier`,
`MemoryProbe`, `EngineAdapter`, `MediaAdapter`, `EngineMetricsSource`,
`EndpointCheck` (another endpoint's models, asked with its key; ADR
0049), `SignInCheck` (how the user is signed in to a subscription
agent, asked of its own CLI; ADR 0054), and `ProcessTable`, which the
orchestration does not use: the adapters' `process` module reads the
machine's processes through it, so that `leftover`'s sweep is tested on
a fake. `lease::Gate` is
what the proxy awaits while the LLM is away. `testing` (feature `testing`)
holds the scripted harness, which plays the happy path of a small goal
with each recovery opt-in (`every_recovery` is what `tenaz demo` plays),
`VirtualClock`, which runs on tokio's paused time (ADR 0006), `Replay`,
which answers for the memory probe and the engine counters with readings
a test gives it, `ScriptedVerify`, which judges the scripted harness's
checks without a shell, `ScriptedJobs`, which runs heavy jobs without a
shell (ADR 0010), `ScriptedProcesses`, a process table read from
listings a test gives it (ADR 0031), `SignedIn`, a `SignInCheck` that
answers as a test says and notes what it was asked (ADR 0054), and
`SnapshotVcs`, a repository kept as snapshots in memory;
`vcs_contract_tests!` holds it and `GitRepo` to the same checks (ADR
0005). They serve the core's own tests
and the crates above it. `tenaz-adapters` has a `testing` feature too:
`write_executable`, for a test that writes a script and then runs it,
`gone_within`, which checks that a process is gone, zombies included, and
`within`, which waits for a future up to a limit, of which a stall of the
test process uses at most a twentieth.
`tenaz-acp`'s tests use it too. `tenaz-adapters`' private `process`
module starts and stops the process groups that `verify` and heavy jobs
run in, and what they left in a session of their own or in a group
whose leader is gone (ADR 0031, ADR 0051). Its
`routed` module opens each session in the harness of the role it plays
(`SessionSpec::role`), and the preflight in the run's (ADR 0054). Its
`swept` module wraps the run's harness so that the same search runs when
each agent session is closed, and `engine::spans` notes when the generic
engine's own commands ran, so what they started is spared (ADR 0039).
`orchestrator` is the application service: phases (bootstrap in three
steps, see ADR 0003; loop; final). Each bootstrap step validates its files
before opening a session. A complete bootstrap written by the delegating
agent after `init` uses this path without local bootstrap sessions; invalid
files still need local repair. The orchestrator also owns
the session wrapper with engine retries, capacity caps, continuations
and waits for an agent's usage limit (which one comes next is decided
by the pure `orchestrator::recovery`, and how long a wait is by
`quota`),
and the check that a prompt fits its role's budget before the session
opens (ADR 0012),
what a failed bootstrap attempt tells the next one and whether it counts
(the pure `orchestrator::bootstrap`),
the task attempt loop with review, split and block, and pause and resume.
Each phase has a module under `orchestrator/phases/` (`bootstrap`, `task`,
`job` for the heavy jobs between a builder's sessions, `review`, `planner`
for split and replan, with the pure `planner/judge` that judges their
cards, `task_loop`, `final_review`); `orchestrator/reopen.rs` sends a
run that ended with gaps back to the loop with the final reviews it
allows (ADR 0052, ADR 0053);
`phases.rs` keeps what they share, the `verify` call and the briefing.
`orchestrator/session.rs` is the wrapper; one session, start to journal
record, is `session/record.rs`, the harness run `session/harness.rs`,
its requests `session/requests.rs`, and what the run says when it reruns
or stops a session, a prompt over its budget included, `session/reasons.rs`.

State lives on disk under `.tenaz/` in the project, so a run survives the
process and the user's existing tooling (`jq` over the journal, `git log`)
keeps working. What the run keeps out of git and out of reach of the
commands that clean the project (the run log, the sessions' prompts and logs, the run lock, each harness's
own files) is in the private folder, `tenaz/` in the git directory: a CLI
command finds it with `git rev-parse --absolute-git-dir` and sets it on the
`Project` (`core::project::private_place`, ADR 0040). `.tenaz/private/` is
the agent's scratch folder.

## Harness adapters

Both adapters follow one shape: the harness process runs behind a background
task, commands go in, `SessionEvent`s come out, and a pure `translate`
module with unit tests turns the harness's own records into those events.

| | `tenaz-acp` (fx, OpenCode, Qwen Code, dsh, Codex's adapter, any ACP agent) | `tenaz-pi` (Pi) |
|---|---|---|
| Transport | ACP over the agent's stdio, via `agent-client-protocol` | Pi's RPC: one JSON object per LF-terminated line on stdin and stdout |
| Per session | the agent's configuration written for the session's model in its own `HOME` (ADR 0019; Qwen Code also gets the model on its command line; Codex's adapter keeps the user's `HOME` and gets its model in `CODEX_CONFIG`, a variable set for that session's process only, ADR 0054), then `initialize`, `session/new`. Each agent is one `AgentProfile` (`crates/acp/src/agent.rs`, ADR 0027), in its own file (`fx.rs`, `opencode.rs`, `qwen.rs`, `dsh.rs`, `codex.rs`, `generic.rs`): its configuration, command line and environment; the launch, the wrapper and the configuration step are shared | `pi --mode rpc --session-dir DIR|--no-session --model P/ID (the session role's model) --thinking L (the session role's level) --tools read,bash,write,edit,grep,find,ls --no-mcp --no-extensions --no-skills [--skill DIR...] --approve --offline` |
| Prompt | `session/prompt`, sent by Tenaz itself, not through `ActiveSession::send_prompt`, so its answer is kept whole (ADR 0057) | `{"id":"prompt-N","type":"prompt","message":...}`; a `response` that is not `success` or whose disposition is `handled` becomes `PromptRejected` |
| Steer | fx's extension: a `session/prompt` with `_meta.fx.steer: true` while a prompt runs; otherwise dropped | `{"type":"steer"}`: Pi delivers it after the current turn's tool calls |
| Abort | `session/cancel` | `clear_queue` then `abort`; `agent_settled {aborted:true}` follows |
| Usage per request | from the engine proxy's observation feed; an unmetered agent's per prompt, from the `usage` of its answer to each `session/prompt`, as `AgentSpent`, apart from the turn and from its context (ADR 0057) | from Pi's `message_end.message.usage` (input, output, cacheRead, cacheWrite) |
| Permissions | `request_permission`, answered by the runner | none: Pi's built-in tools run unasked in RPC mode |
| Raw log | the translated events, one JSON line each; the reasoning text goes to `<label>.thinking.md` | Pi's own stdout lines, verbatim |
| Usage limit | an error the agent answered with that its profile's `usage_limit` reads as one becomes `QuotaExhausted` when it ends a prompt, and `HarnessError::UsageLimit` when it refuses `session/new` (ADR 0054); Codex's adapter answered an Internal error with `codexErrorInfo: usageLimitExceeded` and the reset as a local time in its words (its documentation: -32003 with `resetsAt`) | none: Pi is never unmetered |
| Close | end the connection, wait, kill after the grace | end stdin (Pi's orderly shutdown), wait, kill after the grace |
| Engine path | through the proxy (usage, hold while swapping) | the `baseUrl` of the run's own agent directory (`pi-agent/models.json` in the private folder), which points at the proxy, or at the engine with `--no-proxy` |

`tenaz init --harness pi` pins `pi --version` and, when `~/.pi/agent/models.json`
lists the provider, takes the base URL, context window and inputs from the
model's entry, and each role's model's window and inputs from its own (a
model it does not list takes the flags' values). The `fake-pi` binary in
`tenaz-pi` is a scripted Pi that speaks the protocol without a model: the
adapter's integration tests spawn it.

## Testing

- Unit tests next to each core module.
- Adapter conformance tests against fakes or a temporary git repository.
- Whole runs in `orchestrator/scenarios.rs` and `orchestrator/scenarios/`
  drive the loop with the scripted harness, `SnapshotVcs`,
  `ScriptedVerify` and `ScriptedJobs`: no git or shell (ADR 0005).
  They run with tokio's time paused (`start_paused = true`) on
  `VirtualClock`, so waits take no real time and timers fire in the order
  of their deadlines (ADR 0006).
- `crates/adapters/tests/existing_project.rs` is the one whole run kept on
  a real git repository and the real `verify` (ADR 0005), so the adapters
  are exercised together. It runs in real time on `SystemClock`, with no
  engine or capacity wait; its other recoveries end on events, not
  timers.
- The `tenaz` binary runs the fake harness end to end through the real
  wiring (proxy, git, verify) in `crates/cli/tests/cli.rs`. Such a run,
  without media engines, reaches nothing at the engine's base URL and
  samples no engine memory (`crates/cli/tests/fake_run_engine.rs`), so an
  engine running on the machine cannot change a test.
- The Pi adapter runs against the scripted `fake-pi` binary: a tool turn,
  several prompts in one session, a loop that is aborted, a steer, an engine
  error with a capacity message, a refused prompt, the stderr log, a close
  that has to kill. `pi --version` is checked when Pi is installed.
- Nothing in `cargo test` needs fx, Pi, Sushi or ComfyUI; checks against the
  real ones are listed in `COMPATIBILITY.md`.

## Conventions

- Edition 2024, `unsafe_code = "forbid"`, clippy `pedantic` warnings clean.
- Errors: `thiserror` enums per boundary; `anyhow` only in the binary.
- Async: tokio. Ports that wrap blocking tools (git, verify) are synchronous
  and short; the orchestrator calls them directly.
- Processes: every command is built by `tenaz_core::child_env::command`,
  which, from the moment `tenaz run` reads `run.json`, leaves out the
  variables that hold the run's endpoint keys (ADR 0049);
  `scripts/check-architecture.sh` refuses `Command::new` anywhere else
  in `crates/*/src` but `child_env.rs` itself and the adapters'
  `testing.rs`. An ACP agent, whose launcher can only add variables,
  starts through `child_env::env_wrapper_without`
  (`/usr/bin/env -u NAME --`), which also leaves out the vendor keys an
  agent inherits, for that agent alone (ADR 0054).
  It is the one piece of core that touches processes, with process-wide
  state: it builds commands and starts none, and every crate that
  starts one depends on core.
- Field names in `run.json` and the journal are kept stable across
  versions, so scripts that read them keep working.
