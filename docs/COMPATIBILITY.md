# Compatibility

What Tenaz has been run against, what is built but only tested against
fakes, and what is not there yet. `cargo test` needs none of the tools
below; this page is about the real ones.

## At a glance

| Piece | Works with | Status |
|---|---|---|
| Platform | macOS arm64 | Tested. |
| | Linux x86_64 | Builds and passes the test suite in CI. Not run against a real engine yet; no memory sampling (the probe is macOS only). |
| | Windows | Not supported. |
| Harness | [fx](https://github.com/vercel-labs/fx) 0.0.14 and 0.0.15 over ACP | Tested end to end: preflight, bootstrap, build, review, steering, pause and resume. |
| | [Pi](https://github.com/earendil-works/pi) 1.1.0 and 1.4.0 in RPC mode | Tested end to end to a COMPLETE run: 1.1.0 with the user's own `models.json`, 1.4.0 with the generated configuration through the proxy and two models (see Known gaps). No media tools (see below). |
| | [OpenCode](https://github.com/sst/opencode) 1.19.5 and 2.5.1 (`--harness opencode`) and [Qwen Code](https://github.com/QwenLM/qwen-code) 0.26.6 (`--harness qwen`), both over ACP | One real run each with Qwen3.8-27B on mlx-serve: OpenCode to COMPLETE, Qwen Code to BLOCKED by a replan the run rejected, not by the agent; Tenaz now accepts that replan (ADR 0018). OpenCode 2.5.1: three runs as the run's harness beside Codex roles, with Qwen3.8-Flash-Next on Sushi (see Codex under Known gaps). Less tried than fx and Pi (see Known gaps). |
| | [Codex CLI](https://github.com/openai/codex) through [codex-acp](https://github.com/agentclientprotocol/codex-acp) 2.13.0 (`--harness-for ROLE=codex`), on the user's ChatGPT subscription | A role's harness only, unmetered. Built from the adapter's documentation and tested against a fake adapter; three real runs, the last two in the mode it starts now (see Known gaps). |
| | Other ACP agents (`--harness acp`) | The command `--acp-bin` names, with `--acp-args`, told about each session in the file `TENAZ_AGENT_SESSION` names. Tested with unit tests only; no real agent run through it yet. |
| | [DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh) 0.2.2-rc.1 (`--harness dsh`) over ACP | Its patch checked with `dsh --profile acp --dump-config` in a fresh `DSH_HOME`, and its ACP behaviour by a probe through the fx path on 2026-11-07 (preflight with Qwen3.8-Flash-Next on Sushi 1.5.1). Two runs to COMPLETE with Qwen3.8-Flash-Next on Sushi 1.5.1: a small goal on 2026-11-07 (17 sessions) and the raycaster game brief on 2026-11-08 (19 h 20 min, 60 sessions, 19 tasks), preflight `tools=true` in both (see Known gaps). |
| Engine | Sushi 1.2.4 and 1.3.0, and mlx-serve 26.10.3 (`--engine load-api`) | Tested for inference. Sushi 1.3.0 unloaded and reloaded the LLM through its API for each of 10 images in one run (about 8 s per reload). mlx-serve 26.10.3 loaded and unloaded two models through its API in two runs that swapped them (see Known gaps). |
| | Any OpenAI-compatible server (`--engine generic` with `--engine-start` / `--engine-stop`): llama.cpp `llama-server`, LM Studio, Ollama's `/v1`, llama-swap, vLLM | Tested against a mock, and with TensorFold native 1.1.4 stopped and started by its own scripts around each of 8 images in one run, before the start was skipped for an engine that still serves the model (see Known gaps). The servers named here are untried. |
| | MLX's `mlx_lm.server`, TensorFold (`--engine generic`) | Untested. `tenaz init` does not look for either: `mlx_lm.server` listens on 8080 by default, where the wizard expects llama.cpp, so it may be found under that name; otherwise pass `--base-url`. TensorFold needs the proxy's argument repair (see below). |
| Model | Any model the engine serves, with tool calling | Tested with `Qwen3.8-Flash-Next-Sushi-2.6bpw`. |
| Media | ComfyUI images (`generate_image` over MCP) | Tested against a mock, and in real runs with FLUX models next to TensorFold and Sushi (8 and 10 images). Needs an API-format workflow with `{{prompt}}`, `{{negative}}`, `{{seed}}`, `{{width}}` and `{{height}}` placeholders. |
| | OpenAI Images API (`--images`, `POST /v1/images/generations`): mlx-serve, Rapid-MLX, mlx-omni-server, LocalAI, Atomic Chat and others | Tested against a mock, and by hand against mlx-serve 26.10.3 (see Known gaps). Sends `model`, `prompt`, `size`, `n` and `response_format: b64_json`, plus `seed` and `negative_prompt`, which servers that do not know them may ignore. Frees the image model after a job through `POST /v1/unload-model` where the server has it (mlx-serve), also on the LLM's own origin, where the LLM stays loaded. |
| | Image-to-3D API (`--meshes`, `POST /v1/3d/generations`): mlx-serve 26.11.1 | Tested against a mock, and by hand through the adapter against mlx-serve 26.11.1 with Idol and TRELLIS.2 at 512 (see Known gaps). Sends `model`, the picture as base64 `image`, and `resolution`, `seed`, `steps` and `mode` when given. Frees the 3D model after each job through `POST /v1/unload-model`. |
| | TTS, STT, video | Not built. |
| MCP | Your own servers over HTTP (`--mcp name=url`): Blender Lab's MCP server 1.0.3 | A full run with fx 0.0.16 and Qwen3.8-Flash-Next on Sushi, and a paused one before it (see Known gaps). Pi and dsh are refused. |

## What the model needs

The preflight runs before the first session and checks:

- **Tool calling** through the harness's own tools: the model must run
  `cat probe.txt` with the agent's shell tool and report the word in the
  file. A model that calls tools with malformed arguments fails here, not
  three bootstrap sessions later. Same flag.
- **Reasoning output.** A model that cannot think fails the preflight; pass
  `--allow-weak-engine` to record the failure and run anyway.
- **Prefix caching.** Without it every turn pays the whole prompt again.
  Same flag. An engine whose usage never names its cached tokens (LM
  Studio 0.4) cannot be checked: the preflight passes with a warning, and
  `tenaz status` shows its cache as "not reported" (ADR 0007). With
  `--no-proxy` Tenaz cannot see that, and such an engine fails.
- **Vision**, only when the project was initialised with `--vision`.

When the engine cannot take the preflight's requests (it runs out of
memory, answers 502, 503 or 504, or is not reached), the checks did not
measure the model: the run stops with the engine's error, whatever
`--allow-weak-engine` says (ADR 0016), and `run.json`'s `preflight` keeps
the errors in `engine_errors` (absent when there were none). Free what
the engine needs (out of memory: free memory or reload the model) and
run again. Other engine errors (a refused image, a 400 or 500 that is
not about memory) are left to the checks.

Some engines' tool-call parsers hand an object argument back as JSON
text when its schema has no `type` (a `oneOf` of objects, as fx declares
`shell.request`); TensorFold does (ashhart/TensorFold#1121), and fx then
rejects every shell call. The engine proxy repairs exactly that: an
argument whose schema accepts only objects and whose value is a string
holding a JSON object is parsed back, in streamed and whole responses;
anything else passes through untouched. It also adds the `action` that
models drop from fx's `shell` call: when a call sends a `command` without
an `action` and every variant of the argument that takes a `command` fixes
the same `action` (`run` in fx 0.0.14, whose two `run` variants differ in
the shell), the proxy sets it. Properties sent beside `request` instead of
inside it (`{"request": {...}, "timeout_ms": 5000}`) are moved in when the
variant its `action` selects takes them all and `request` does not already
hold them, and an integer outside the range the variant declares (a
`yield_time_ms` above 30000) is clamped to it. Each repair is logged in
`tool-repairs.jsonl` in the run's private folder and counted by `tenaz status`;
`--set repairToolArgs=false` turns it off. Pi's tools take flat
arguments, so nothing of theirs is repaired; with `--no-proxy` nothing
is.

Fresh sessions per task keep contexts short (6–35k tokens in the runs
above), so a 32k context is the practical floor (`contextFloor`).

## Ports and processes

- Tenaz binds no fixed port. The engine proxy and the media MCP server
  listen on `127.0.0.1` on ports the OS picks.
- The engine is wherever `--base-url` points. Without it the default is
  `http://127.0.0.1:12345/v1` (Sushi's default).
- ComfyUI is wherever `--comfyui` points, usually `http://127.0.0.1:8188`.
- `tenaz init`'s wizard and `tenaz doctor` look for engines on 12345
  (Sushi), 11234 (mlx-serve), 8080 (llama.cpp, llama-swap), 1234 (LM Studio), 11434 (Ollama)
  and 8000 (vLLM), and for image engines (an engine on those ports that
  lists an image model, a server on 1337 (Atomic Chat) that does, and
  ComfyUI on 8188), with an 800 ms timeout
  each. mlx-serve 26.10.3 lists its image models at `/v1/models` and
  serves `/v1/images/generations`. With
  `TENAZ_NO_PROBE` set, neither looks at these ports: only the addresses
  the flags give are used. An image model is
  recognised by its name (FLUX, SDXL, SD3, Z-Image, Qwen-Image and
  similar); one with another name is not offered. The context window
  comes from the engine where it reports one (Sushi, vLLM, llama.cpp's
  `/props`, LM Studio's `/api/v0/models`); Ollama does not, so the wizard
  asks. Detection is tested against recorded answers, not live engines.
- fx, OpenCode, Qwen Code and dsh get the user's Playwright and npm
  caches (`PLAYWRIGHT_BROWSERS_PATH`, `npm_config_cache`), since `verify`
  runs with the user's own `HOME`: the user's own settings when set, else
  `~/Library/Caches/ms-playwright` (or `$XDG_CACHE_HOME`, `~/.cache`) and
  `~/.npm`. In the Hardball 3D run (2026-11-11 and 12, fx 0.0.16), before
  fx got them, its Playwright checks failed for the agent while
  `verify` passed for Tenaz, and 42 of 46 sessions worked around it by
  running `verify` with `HOME` set by hand, often 10 to 25 turns in.
  Tested with unit tests and a fake agent that reports its environment;
  no run has used it with fx, OpenCode or Qwen Code yet.
- fx runs with an isolated `HOME`, `fx-home/` in the run's private
  folder (in the git directory, ADR 0040), so your own fx settings and
  MCP servers are not touched. Pi runs with its own agent directory,
  `pi-agent/` there (`PI_CODING_AGENT_DIR`),
  holding a `models.json` with the run's models, pointed at the proxy,
  and a `settings.json` with a 15-minute HTTP idle timeout and install
  telemetry off. A model your `~/.pi/agent/models.json` lists is copied
  from there with its provider settings; one it does not list is
  described as an OpenAI-compatible endpoint with `system` rather than
  `developer` messages, no `store` and `max_tokens`. Your own Pi
  settings, credentials (`auth.json`), extensions and context files are
  not used: a provider you signed in to with `/login` needs its `apiKey`
  in `models.json` instead.
- Each agent's own files in the private folder are written again
  before each session: fx's `settings.json` (for that session's model)
  and `mcp.json`, Pi's agent directory, OpenCode's, Qwen Code's and
  dsh's configuration, the generic agent's `acp-session.json`, and the
  links to the pinned skills. A shell command can remove them: in the
  Raycaster Shooter run of 2026-11-19 (Pi 1.4.0) one removed
  `.tenaz/private`, and every later Pi session exited at once with
  `Model "<provider>/<id>" not found` until `--resume` wrote them again.
  Tested with unit tests that remove the folder and open a session. The
  folder is out of the project now (ADR 0040).
- `verify` and heavy jobs run in a process group of their own, killed
  when they end. Afterwards Tenaz reads `ps` (up to three times) and
  stops what they left in a session of their own, using `lsof` (macOS)
  or `/proc` (Linux) for the working directories, for at most 10
  seconds (ADR 0031).
- Skills: by default Pi sees only the skills pinned with `init --skill`,
  and none without them: it gets `--no-skills` plus each pinned skill.
  fx's skill catalog gets a 0-byte budget, so its prompt lists no skills,
  but see the known gap below; pinned skills are linked into its isolated
  `HOME`, and with them fx lists the skills of the folders above the
  project again. `--set agentSkills=true` lets the agent load the skills
  it finds by itself.

## Known gaps

- **Reviews of later attempts** (ADR 0055). The earlier reviews in a
  later attempt's briefing are tested with the scripted harness. The
  rules in the reviewer's prompt ran in one real run: after Pocket
  Roads of 2026-12-12/15 got them, it had one review of a later attempt
  (Codex, accepted). Whether a strong reviewer keeps to them over many
  attempts, and whether they let a real bug through, is untried.
- **Cards ask for what the spec asks** (ADR 0056). The rules in the
  protocol, split, replan, reviewer and builder prompts are tested to
  reach the briefings with the scripted harness. One real run used them:
  Pocket Roads of 2026-12-12/15 ran six later replans (Codex) with them,
  which added five cards, each accepted at its first review by the local
  reviewer, and no task blocked after; no split ran with them, and its
  cards were not checked against the rule, so whether a strong planner
  (Codex) stops writing deliberate-change criteria, whether a reviewer
  judges an older card's such criterion by the spec, whether a builder
  skips such a criterion and meets the spec, and whether a real gap is
  left as a note, is untried.
- **A check's plumbing is MINOR** (ADR 0057). The rule in the protocol,
  reviewer, split and replan prompts is tested to reach those briefings
  with the scripted harness. In Pocket Roads of 2026-12-12/15, the local
  model's 29 reviews with it all accepted at the first attempt, which
  may be this rule, the ADR 0056 cards, the weaker reviewer, or a mix.
  Whether a reviewer keeps to it, and whether it lets through a leak or
  stale state that a review should have sent back, is untried.
- **A started run moves a role** (`tenaz run --harness-for`, ADR 0057).
  Tested with unit tests and one scripted run: the moves, the
  refusals, the save under the run lock, the `roles-changed` record,
  and a run that stops on a `run.json` changed before its lock. One
  real run moved a role: Pocket Roads of 2026-12-12/15 moved its
  reviewer from Codex to the run's harness (Pi) and model, and ran 29
  reviews there. A move away from the run's harness, or to a harness
  the run has not used, and its version read at `tenaz run`, are
  untried. `tenaz run` checks a move as `init` checks its pins, except
  that it does not refuse the run's own harness or model: those bring
  a role back. A moved role's model reads what Pi's `models.json` says
  it reads, as at `init` without `--vision`: `run.json` does not keep
  `--vision`, so a run started with it does not give a moved role the
  run's inputs.
- **A harness per role** (`--harness-for`, ADR 0054). Tested with the
  scripted harness and fakes: the routing harness, the pins in
  `run.json`, the journal's `harness`, the block when a role's harness
  cannot open a session, and the proxy refusing each harness's summary
  request. Three real runs put OpenCode (the run's harness) and Codex
  (reviewer and final reviewer) in one run (see Codex below). No real
  run has given a role another agent, such as OpenCode while Pi
  builds, so two agents with Tenaz-written homes in one run are
  untried. The preflight runs in the run's harness only: a role's
  harness is first tried by its first session, and blocks the run if
  it cannot open one. Its version is pinned at `init` and not checked
  again at `tenaz run`, as the run's harness's is not.
- **Codex's unmetered sessions** (ADR 0054). Tested with fakes (a fake
  ACP agent and the scripted harness), and in three real runs whose
  Codex sessions ran unmetered with no proxy request. The tokens a
  session records come from the `usage` codex-acp 2.13.0 answers each
  prompt with, read in its source and tested with a played-back
  adapter, and the Pocket Roads run recorded them for all eight of its
  Codex sessions (six replans, two final reviews) after it resumed at
  15:40 on 2026-12-14 with that change (ADR 0057). A prompt that
  fails or is never answered (an error answer such as the usage limit,
  or a session cut before the answer) records no tokens, though
  codex-acp counts them. Tenaz adds the counts up per prompt:
  the ACP schema calls them session totals, and 2.13.0 sends each
  prompt's own, so a newer adapter needs this checked again. No test
  shows that an update sent after the answer stays after it: that order
  is argued from the ACP library's source. Untried:
  `--swap-models` with a Codex role (no run swapped models), a cut
  reply's lowered effort beside Codex sessions (none was cut), and
  Tenaz's sandbox (`sandbox: false` in all three). Its
  requests go to OpenAI, not through the proxy: the effort dial is
  cleared for its sessions, no request of theirs is recorded, and its
  model is left out of the lease and of `--swap-models`. Whether Codex
  signs in and works under the sandbox with `~/.codex` writable is
  untried. The sandbox's guard keeps Codex's `config.toml` and
  `AGENTS.md` as they were when the run started: an edit the user makes
  to one during the run is put back after the next session, and logged
  as that session's.
- **Waiting out Codex's usage limit** (ADR 0054). Tested with fakes
  only: an in-process fake ACP agent that answers a prompt or
  `session/new` with an error, the fake adapter below, and the
  scripted harness on the virtual clock, for every role. The shape it
  reads was seen in a real run: on 2026-12-12 (`codex-acp` 2.13.0, Codex
  on every planning and review role, over 340 sessions) the limit came
  twice, mid-prompt, as an Internal error (-32603) raised from the
  adapter's `createErrorEvent`, its `data` holding Codex's message ("…
  or try again at 11:44 PM.") and `codexErrorInfo:
  "usageLimitExceeded"`, with no -32003 and no `resetsAt`. Tenaz then
  read neither, and retried it as a failed session (`engine-retry`,
  cause `agent`). It now reads that shape on any code, but no real run
  has waited or blocked on one yet, and a limit refusing `session/new`
  in that shape is untried. The reset in Codex's words is a local time
  with no date or zone: Tenaz takes it as today's in the machine's time
  zone, or none if it passed more than five minutes before the error.
  Codex adds the date for a reset on another day (seen only in its
  binary's format strings, not in a run), and Tenaz does not read that
  form; a Codex on another machine's clock or zone is read wrong or not
  at all, and Codex is assumed to inherit Tenaz's `TZ`. A time that
  comes twice, when summer time ends, is read as the second. A
  `codexErrorInfo` sent as an object, not the string seen, is not read
  as a limit, and the session counts as failed as before. Only an error
  the adapter answers a prompt or `session/new` with is read: a limit
  reported as a message, a stop reason or an error to `initialize` is
  not, and the last blocks the run as a failed harness. The reset is
  taken as the adapter gives it, and the user's own use of the same
  account shares the window with the run. A limit with no reset is tried
  again every 15 minutes, tested with the scripted harness only.
- **Codex CLI as a role's harness** (ADR 0054). Built from the
  documentation of `@agentclientprotocol/codex-acp` 2.13.0 (2026-12-02,
  which bundles Codex ^0.172.0) and Codex's source at rust-v0.176.0,
  read on 2026-12-10, and tested with a fake adapter: a shell script
  that plays back sessions from its documentation
  (`crates/acp/tests/transcripts/codex-acp-usage-limit.tsv`, and
  `codex-acp-usage-limit-at-open.tsv` for a refused `session/new`), not
  ones recorded from the real adapter. `codex-acp-usage-limit-exceeded.tsv`
  and its `-at-open` twin carry the limit's error as a real run saw it
  (see above). Codex itself has no ACP mode;
  Zed's `@zed-industries/codex-acp` is archived.

  One real run, on 2026-12-11 (`codex-acp` 2.13.0, Codex CLI 0.177.1
  signed in with ChatGPT, `gpt-6-luna` at `low` as reviewer and final
  reviewer, OpenCode 2.5.1 with Qwen3.8-Flash-Next on Sushi for the
  other roles, no MCP servers), started Codex in `read-only`. `init`
  pinned 2.13.0 from `codex-acp --version`; the adapter used the user's
  `codex login` with no ACP `authenticate`, and took its model from
  `CODEX_CONFIG`. Its 9 sessions ran unmetered with no proxy request,
  but 4 ended without the review file: Codex took the project as one
  it may not write and did not ask, and `verify` failed in its sandbox.
  Replayed alone, that review gave a verdict 0 times in 3 in
  `read-only` and 3 in 3 in `workspace-write`, the mode Tenaz now
  starts.

  A second run the same day, the same setup with Tenaz at 892d6b8,
  which starts Codex in `workspace-write` (the mode itself is not
  recorded), ended `COMPLETE` (exit 0) in 17 sessions: all 7 Codex
  sessions (6 reviews and the final review) ran unmetered and wrote
  their verdict, and `./verify --all` passed inside Codex's sandbox. No
  Codex session asked over ACP (the OpenCode sessions did): their
  commands (`sed`, `rg`, `python3`, `./verify`, writing
  `.tenaz/reviews/`) stayed in the project and used no network. A
  command's output became the call's result in the session's log, but
  3 of the 5 `./verify --all` results (a line per check, a few hundred
  bytes) kept only their last lines, with no cut note; in one, chained
  after other commands, their output was lost too. The 16 KiB cap was
  not the cause.

  A third run, at e430078, ended `COMPLETE` in 19 sessions, all 7 Codex
  sessions again with their verdict and no ACP request; 2 of its 6
  `./verify --all` results kept only their last check's line and the
  summary. Replaying its final review through a small ACP client, with
  `codex-acp`'s own log (`APP_SERVER_LOGS`), showed why: Codex's
  app-server sent `item/commandExecution/outputDelta` only after
  `item/started`, from the sixth check's line on (the first five were
  most likely printed before it; the user's Codex hooks ran just
  before), and those lines were only in `aggregatedOutput` at
  `item/completed`; `codex-acp` sends that only for a command that
  streamed nothing. So what is lost never reaches Tenaz over ACP.

  In the Pocket Roads run of 2026-12-12/13 (`codex-acp` 2.13.0, Codex
  `gpt-6.2-sol` for review and planning) the repeat rule stopped 3
  reviews, one 20 s in. Codex had started several different commands
  at once; `codex-acp` starts a command with its title (`Read file
  '…'`, `Search for '…'`, `git status --short`) and ends every one as
  `exec_command`, and the rule named a call by its end. It now names it
  by its start, tested with unit tests only. A read, search or list
  starts with its title and no input (`rawInput`); the command comes
  only in a permission request, if Codex asks, after the call started
  (as seen in that run), so Tenaz does not take it into the call. With
  no input, reads of one file at different lines, made in a row, look
  like the same call: the loop rule steers at 3 and stops the session
  at 5. The repeat rule tells them apart by their output.

  A replay's raw ACP showed how it sends a command: a `terminal`
  content block even to a client without terminals, the output in
  `_meta.terminal_output_delta`, and `_meta.terminal_exit` with the
  `completed` or `failed` status; Tenaz takes that output as the call's
  result (its last 16 KiB). A read, search or list command has no
  `terminal` block: `codex-acp` 2.13.0 sends its output the same way
  but ends it with `rawOutput` `{"exit_code":N}` and no
  `terminal_exit` (read in its source, and seen in the Pocket Roads
  run of 2026-12-12/13, where every such result was
  `{"exit_code":0}`). Its source sends no `rawOutput` at the end of a
  command with a terminal; no run has shown one. Tenaz now takes a
  `rawOutput` that holds only `exit_code` as no output: the result is
  the printed output, with `[exit code N]` after it when N is not 0.
  Tested with unit tests of that shape; not yet in a real run. Not
  checked against the real adapter:
  - whether a command without hooks before it, or one that prints
    later, also loses its start; a result that lost it reads as a
    shorter output, with no note;
  - whether the output holds ANSI codes or `\r`, kept as they come
    (none was seen in the second or third run), and how much of the
    output Codex shows its model: the result keeps the last 16 KiB
    whatever Codex shows;
  - that `CODEX_CONFIG` sets `model_reasoning_effort`, and that
    `INITIAL_AGENT_MODE=workspace-write` asks over ACP before a write
    outside the project or network access;
  - that Codex's own sandbox works inside Tenaz's (nested Seatbelt on
    macOS may fail): all three runs had Tenaz's sandbox off;
  - that its usage-limit error is ever -32003 with `data.resetsAt` in
    RFC 3339, as its `docs/account-quota.md` says: the real one was
    -32603 with Codex's words and `codexErrorInfo` (see above); whether
    `session/new` refuses with it in either shape; and whether it also
    sends the text as a message, which Tenaz does not read;
  - whether all of `~/.codex` must be writable: a sandboxed run lets
    every session write it, the sign-in and the user's other Codex
    sessions included;
  - that Codex takes `minimal` to `xhigh` as `model_reasoning_effort`
    (`max` is sent as `xhigh`; `off` sends none, not Codex's `none`);
  - whether it takes the run's MCP servers from `session/new`, and
    whether its MCP tool timeout (about 60 s by default) cuts a long
    media job, as it does for fx; and how
    large its own prompt and tools are next to the role's briefing
    (`harnessReserveTokens` is the run's for it too);
  - what of the user's own `~/.codex` (instructions, skills, plugins,
    MCP servers, hooks) it loads; Tenaz passes no flag to turn them off.

  The sign-in check runs `codex login status` (Codex CLI 0.170.0 answers
  `Logged in using ChatGPT` here, exit 0; `Not logged in`, exit 1, with
  an empty `CODEX_HOME`); three real runs passed it with Codex CLI
  0.177.1 signed in with ChatGPT. It needs `codex` on PATH beside the
  adapter, with no flag to name another path. When the run says Tenaz
  does not know the answer, run `codex login status` yourself: Tenaz
  does not repeat what it printed. Not checked: the exact words for an
  API key, which come from Codex's source, not a real key.

  To check it, with the user signed in (`codex login status` says
  `Logged in using ChatGPT`), in a scratch project:

  ```bash
  npm install -g @openai/codex @agentclientprotocol/codex-acp
  codex-acp --version
  tenaz init --project /tmp/codex-check --model <local model> \
    --harness-for reviewer=codex --model-for reviewer=gpt-5.5 \
    --context-window-for reviewer=400000
  tenaz run --project /tmp/codex-check
  ```

  then read the reviewer's session in the journal and its stderr log in
  the private folder.

- **`tenaz run --reopen`** (ADR 0052). One real run: the Pocket Roads
  run of 2026-12-09 (Inkling 2 Mini, Splash, Pi) was reopened twice by
  hand on 2026-12-10; the first reopen built T014 to T016 and its
  review added T017, the second built T017, and final review 4
  accepted. Not yet tried with another harness or model.
- **`tenaz run --reopen --final-cycles N`** (ADR 0053). Tested with the
  scripted harness only: a reopen granting three reviews, one whose two
  reviews ran out, and one stopped before its first session. The guard
  that ends a run whose final review followed no task done is tested
  the same way only. Not yet tried on a real run.
- **HTTPS** (ADR 0049). Tenaz's HTTP client speaks TLS. The endpoint
  check and a run's reviewer sessions reached Anthropic's API over
  `https://` on 2026-12-07, on macOS; no Linux system has been tried.
  Certificates are checked against the system's:
  the keychain on macOS, the CA bundle on Linux, where `SSL_CERT_FILE`
  and `SSL_CERT_DIR` take its place. On a Linux system with no CA bundle
  every `https://` server is refused. `HTTP_PROXY`, `HTTPS_PROXY`,
  `ALL_PROXY` and `NO_PROXY` are honoured; the system's proxy settings
  are not. A plain `http://` endpoint, which may only be on this
  machine, is reached directly, never through a proxy.
- **A role on another endpoint** (ADR 0049). One real run so far.
  On 2026-12-07 a slug tool (7 cards) ran with fx 0.0.18,
  Qwen3.8-Flash-Next on Sushi as builder and `claude-haiku-5-5` on
  Anthropic's OpenAI-compatible API (`https://api.anthropic.com/v1`)
  as reviewer, with a 60000-token window. It was paused once while the
  local engine was down and resumed on 7642fc1, which ran every
  reviewer session. It ended COMPLETE, final verdict ACCEPT.
  The 7 reviewer sessions sent 25 requests through the run's proxy to
  Anthropic, and every one was answered (`toolUse` or `stop`): fx's
  tool calls, streaming and the proxy's usage worked there. They carried
  `max_tokens` 16384 and `reasoning_effort` `medium`, which Anthropic
  accepted (it reports no reasoning tokens); the run pinned no
  temperature and fx sent none, so whether a pinned one is refused is
  not tried. Anthropic's docs say Claude 4.7 and later, Haiku 5.5
  included, answer 400 to a `temperature` below 1 there, so a run that
  pins one cannot give a role to them. Anthropic reported no cached
  tokens through that API: the 25 requests sent 570228 input tokens and
  got 13072 back, about $0.064 at Haiku 5.5's prices, $0.009 a review.
  Its docs say that API has no prompt caching, which only its own
  `/v1/messages` has, and Tenaz does not speak that API. With a cache,
  each review's later requests would have read the earlier prefix at a
  tenth of the price and written the rest at 1.25 times it: about $0.031
  for the run instead of $0.064, by a count over its `requests.jsonl`.
  Reviews 4 to 10 minutes apart, most over the 5-minute default
  lifetime, would gain little from each other. A review request took
  2.7 s (median). `requests.jsonl` marks them `endpoint: anthropic`
  with no engine match, and `tenaz status` counts only the 260 local
  requests in its engine line. `tenaz status` named the reviewer's model
  `sushi/claude-haiku-5-5`; it now names it
  `anthropic/claude-haiku-5-5`, checked on that run's `run.json`. No
  request was refused, so a cloud API's rate limit (429) or a context
  too long for the model has not been met: it is rerun with the engine's
  backoff and retries, as any engine error, and no run has shown whether
  that is right. The final review ran on the local model, as the run
  gave the endpoint only `reviewer`; a final review on a cloud API is
  not tried. The proxy's routing is also tested against a fake
  second upstream, and `tenaz run` end to end with the fake harness and
  a local stand-in for a cloud API. No process the run starts after
  reading `run.json` inherits the key's variable (no other command
  leaves it out); an ACP agent starts through `/usr/bin/env -u NAME`.
  That is tested with a shell-script agent; fx started and worked
  through it in the run above, but its environment was not inspected,
  and OpenCode, Qwen Code and dsh were not tried. The key stays in
  Tenaz's own environment, where a process of the same user may still
  read it. The check before the first session asks `GET <url>/models`
  with the key and wants the role's model id in the list. Anthropic's
  OpenAI-compatible API (`https://api.anthropic.com/v1`) answers that
  request 400 without an `anthropic-version` header, so the check sends
  one to every endpoint. On 2026-12-07 `curl` showed the 400 and, with
  the header, a list with `claude-haiku-5-5` in it, and a `POST
  /chat/completions` with the Bearer key and no such header answered
  200. `tenaz run` then passed the check against Anthropic, with that
  model as the reviewer's, and ran as above. No other cloud API has been
  tried, and whether every OpenAI-compatible server ignores the header
  is not checked. A cloud API that does not list models there, or lists
  them by another id than the one the role was given, stops the run. The
  engine check and the lease leave out such a role's model: the
  2026-12-07 run's checks on Sushi passed without it. Unloads around a
  job, and a swapping run leaving the engine's model loaded, are tested
  with fake engines only, not with Sushi or mlx-serve. A role on another
  endpoint cannot play the run's `--model` id (`init` refuses it as
  naming the run's model), and one that shares a model id with a local
  role must share its window. Upstreams that decode `%2f` or `;` in a
  path are not guarded against. An ACP agent that is found but cannot
  run fails through `env` with exit 127, its reason only in its stderr
  log, and an agent path containing `=` is read by `env` as an
  assignment. A key given as an `--endpoint` name is repeated in errors
  that name the endpoint.
- **Chrome's keychain dialog.** The protocol tells a check that starts
  Chrome or Chromium to pass it `--use-mock-keychain`. No run has used
  that line yet: whether models follow it, and whether fx's sandbox is
  what brings up the dialog, are not checked.
- **What a continued session is told the stopped one did** (ADR 0045)
  has not run live. It was replayed over the recorded events of the 43
  builder sessions that were continued in a Last Delivery run with fx
  and Qwen3.8-Flash-Next (2026-11-18), one stopped session at a time,
  not yet with Pi, OpenCode, Qwen Code or dsh; a chain of continuations
  is tested with the scripted metrics only. Whether it shortens the
  turns before the first edit is not measured. fx sends Tenaz the start
  of a long tool result with `... output truncated ...`, so with fx the
  "end of the result" of a long `verify` is its start; the other
  harnesses were not checked. fx's notices at the start of a session
  (`[context] ...`) are part of its first message, and show in the last
  words of a session that said nothing after it. Only files that write
  tools wrote without an error are listed: files changed through the
  shell (`sed -i`, a heredoc) are not, and do not mark the check as
  before its last edits; the note says `git status` shows them. Paths
  are listed as the tools named them: a harness whose tools pass
  absolute paths (Claude-style `file_path`, Qwen Code) lists them whole,
  and the same file named two ways is listed twice. A check is a shell
  command part whose program, after variable assignments and the
  launchers `npx`, `bunx`, `pnpx`, `env`, `time`, `exec`, `timeout`,
  `nice`, `uv`, `poetry` and `run` with their options and numbers, is
  `verify`, `pytest`, `jest` or `vitest`; or `npm`, `cargo`, `go` or
  another test runner followed by `test`; or `npm`, `pnpm`, `yarn`,
  `bun` or `deno` followed by `run test`; or `node --test`; or `python
  -m pytest`. Shell keywords before it (`if`, `do`, `!`) are skipped
  too. The command is read as the idle rule reads it: the body of a
  heredoc (a notes file), quoted text with its escapes (a commit
  message) and comments are left out. A check run some other way (a
  script that calls `verify`, `bash -c './verify'`) is not reported,
  nor is a test script with another name (`npm run test:unit`), a runner
  started through a package manager or a shell (`pnpm vitest`, `bash
  ./verify`), a runner not listed (`npx playwright test`), or a launcher
  option that takes a word (`timeout -s KILL 600 ./verify`). After a
  pause, the digest covers only the sessions since the run was resumed.

- **A builder or bootstrap session that still writes runs past its turn
  stop** (ADR 0044) has not run with a model. The rule was checked
  against the recorded `rpc.jsonl` of 125 builders stopped at 60 turns
  in four long fx runs of November (Hardball 3D, Hardball improvements,
  Pocket Roads, Last Delivery r2), read by a script, not by the
  watchdog; Pi, OpenCode, Qwen Code and dsh were not checked. Whether it
  lowers sessions and wall time per done task is not measured. A builder
  that writes only through its shell (`sed -i`, `cat >`) is stopped at
  the stop as before. In a sandboxed run, which has no write scope, only
  relative paths count. Only a write call whose arguments name the file
  as `path` or `file_path` counts: a tool that names it otherwise, or a
  patch tool that names no file, does not keep a session running. A
  session rewriting the same file without getting closer runs to 80
  turns, 20 more than before. Runs pinned before this change get the
  run-on when resumed.

- **A thinking level per role.** `--thinking-for` (ADR 0042) has one
  real run: Pi 1.6.0, Tenaz 97d9015 and Inkling 2 Mini on Splash 1.7.3,
  on 2026-11-25, with `--thinking low` and bootstrap, reviewer, replan
  and final reviewer at `high`; it ended COMPLETE after 4 h 26 min.
  Splash logged the effort of every request: builders at `low` in all
  283 of their requests, the other roles at `high`, and the two reviews
  after a reply cut at the output limit at `medium`. fx, OpenCode, Qwen
  Code, dsh and a generic agent are tested with the scripted harness,
  the fake agents and the proxy's unit tests only. With `--no-proxy`,
  fx, OpenCode and Qwen Code ask for no effort at all, so neither the
  run's level nor a role's reaches the engine; Pi, dsh and a generic
  agent still get each role's level. `minimal`, `xhigh` and `max` reach
  fx and the engine unmapped (only dsh maps them), as with `--thinking`;
  fx documents `low`, `medium` and `high`. With fx, OpenCode and Qwen
  Code, `off` asks for no effort, so an engine that thinks by default
  still thinks. The preflight runs at `--thinking` only, so
  `--thinking off` with thinking roles fails its reasoning check unless the engine
  reasons by default.
- **The word for no reasoning.** Splash 1.7.6 refuses
  `reasoning_effort: "off"` and takes `none`; Sushi offers `off`. Pi at
  `off` sends what its thinking map gives, so a map written for one
  engine was refused by the other. The proxy now sends a request refused
  for `off` or `none` once more with the other word and keeps that word
  for the run (ADR 0048). Tested with a fake engine that refuses as
  Splash does; not yet in a real run. Before it, the Raycaster run of
  2026-12-06 (Qwen4-35B-A3B on Splash 1.7.6, Pi 1.6.0, builders at
  `off`) needed `"off": "none"` in the user's map, and Splash logged
  `effort none · thinking off` for those requests. Sushi's refusal of
  `none` was not tried: the proxy only needs its message to name the
  effort. With `--no-proxy`, the refusal reaches the harness as before.
- **The private folder removed by the agent.** It was `.tenaz/private/`
  until ADR 0040, and agents removed it in runs of 2026-11-19 and
  2026-11-23 (Pi 1.6.0: Pi's sessions, the request records and memory
  samples of sessions 001 to 069 were lost). It is in the git directory
  now; `.tenaz/private/` is the agent's scratch folder. Tested with the
  scripted harness (a builder that removes the scratch folder loses
  nothing) and a real git repository, moving an old run's folder included;
  not yet in a real run, nor on Linux. An old run's folder on another file
  system than the git directory is not moved: the run keeps it in
  `.tenaz/private/` and says so in its log. A command that names the
  private folder can still remove it: Tenaz notices after the session
  (journal `private-removed`, a log line), writes its prompt and each
  harness's files again, and takes the run lock again (ADR 0038). Until
  the session ends, another `tenaz run` could take the lock; this run then
  stops. A harness that cannot start after the removal blocks as `harness
  failed:` (ADR 0037).
- **Harness homes outside the project.** fx's, OpenCode's, Qwen Code's
  and dsh's `HOME`, with the links to the pinned skills, are in the
  private folder, outside the project, since ADR 0040. A harness whose
  file tools are confined to the project (Qwen Code) may refuse to read
  a pinned skill's other files through those links. Not yet checked
  with any of them.
- **Bootstrap prepared by a frontier agent.** The skill now asks the agent
  driving Tenaz to write the brief, initialise the run, and write the spec,
  map, verify, notes and task cards in the run's worktree before `run`.
  Scenarios with the scripted harness, snapshot VCS and fake verify cover
  validation of a prepared bootstrap, building without `Role::Bootstrap`
  sessions, and repair of invalid files before building. On 2026-11-11, a
  frontier agent prepared a Tenaz Explainer variant for Tenaz 0.7.0
  (`ebf6daa`), fx 0.0.16 and Qwen3.8-27B 4-bit on mlx-serve 26.11.2,
  with a 65536-token window and a 42598-token builder budget. Preflight
  passed; all three bootstrap steps validated without bootstrap sessions,
  and two tasks were built and reviewed. The third was generating images
  when inspected. Two builder attempts reached the output limit before
  the second task passed. This checks the handoff to real tools, not the
  completed video. Invalid bootstrap repair is still tested with fakes
  only. Whether external cards make construction easier or faster is not
  measured; the model, runtime and image backend also differ from the
  historical run.

- **What verify or an agent session leaves in a session of its own is
  found by its age, group, parent and directory** (ADR 0031, ADR 0039,
  ADR 0051). A process `verify`, a heavy job or an agent session
  started is stopped afterwards only if it was born while the command
  or the session ran, leads a process group of its own or was left in
  a group whose leader is gone (not Tenaz's own), pid 1 or a `systemd`
  above Tenaz adopted it (or, for `verify` and heavy jobs, its parent
  is still in the command's group), it has no terminal, it runs as
  Tenaz's user, it is not `git`, and its working directory is inside
  the project, at any depth. Missed: one that changed directory to
  outside the project; on Linux one adopted by a subreaper with
  another name; everything when Tenaz runs as pid 1 (a container).
  Stopped with everything under it, though Tenaz did not start it: a
  daemon (`code .`, a new tmux server, `nohup setsid ...`, and build
  daemons such as watchman, Gradle's, sccache's or Bazel's server when
  they start detached) that the user, their editor or the agent driving
  Tenaz starts from inside the project, a nested worktree included,
  while a `verify`, a heavy job or an agent session runs. Sessions run
  back to back, so that is in effect the whole run. Spared: what was
  born while one of Tenaz's own engine commands (`--engine-start`,
  `--engine-stop`) ran or waited for the model, as the engine they start
  may detach while still in the project directory `tenaz run` was
  started from; so is what an agent leaves in that time. On Linux a
  clock step of more than 5 seconds during a session can move that span
  off the engine, and a step forward widens the window by the size of
  the step (a step back narrows it, and misses what was left early), as
  `ps` counts ages from boot there. Only Tenaz's stderr names the pids
  stopped (and the session), not the journal. Nothing is swept after the
  last session of a run killed by a signal Tenaz does not handle.
  Busybox `ps` (Alpine) does not take the columns Tenaz asks for; there
  nothing is stopped. Tested with a detached `sleep` (through `perl`'s
  `setsid`) on macOS and in CI on Ubuntu, also for an agent session
  with a test harness; not yet seen in a real run, nor
  with `npx vite preview` (the 2026-11-19 reviewer that left nine of
  them ran before this sweep), nor with a real engine restarted during a
  session, nor on a Linux desktop with a `systemd --user` subreaper.
  A group whose leader is gone is what Pi's bash tool leaves: it runs
  each command in a session of its own, and in the Pocket Roads run of
  2026-12-09 a check run there left 11 headless Chrome processes,
  without `--user-data-dir`, holding the user's default Chrome profile.
  On macOS with Chrome 158 (a temporary profile) the left main process
  had parent 1, the dead shell's group, no terminal and the project as
  its directory; its helpers were its children. Tested with a `sleep`
  left that way; not yet seen in a real run with Pi and Chrome, nor in
  CI on Linux. A browser left during a session holds the profile until
  the session ends. A leader `ps` does not list (another user's, on a
  Linux `/proc` mounted with `hidepid`), or on a line Tenaz cannot
  parse, counts as gone.
  Never stopped: Tenaz or a process above it. In the Hardball 3D run
  (2026-11-13) a supervisor started Tenaz detached, from the project,
  and Tenaz, resumed straight into a review, ran `verify` a moment
  later: the supervisor looked left behind, and stopping it and
  everything under it stopped Tenaz too, with no exit code. Tested with
  a process table modelled on that case; not yet seen in a real run
  since. Still stopped: another process a launcher starts from the
  project in a session of its own, beside Tenaz rather than above it, in
  the same second as Tenaz's first `verify`.

- **Shell reads count for the idle rule from text alone** (ADR 0029). The
  words of a command that look like paths are taken without a shell
  parse and without checking the disk, and a `cd` is not followed; the
  ADR lists what is missed (a quoted path, a dotfile, a name without an
  extension). Checked by replaying the four sessions the rule stopped in
  the 2026-11-08 raycaster run (dsh and Qwen3.8-Flash-Next on Sushi
  1.5.1) through the watchdog: at most 9 idle turns where they had 20. Not yet seen in a real run, and not
  measured on whether a looping model now runs longer.

- **The generic ACP agent is untried.** `--harness acp` is covered by
  unit tests only; no real agent has run through it. Its command must
  answer `--version`, and Tenaz isolates nothing: the agent keeps the
  user's `HOME`, settings, skills and memory, and gets the pinned skills
  only if the user's script gives them. In a sandboxed run it can write
  only where the sandbox allows, so an agent that keeps its settings or
  sessions under `~` needs that folder in `sandboxAllowWrite`.

- **DeepSeek Harness has finished two runs.** `--harness dsh` is built
  from a probe on 2026-11-07 (dsh 0.2.2-rc.1, ACP protocol 1, agent
  `deepseek-harness-acp`) and unit tests. With Qwen3.8-Flash-Next on
  Sushi 1.5.1 it ran a one-file shell goal to COMPLETE on 2026-11-07
  (17 sessions, six tasks, a replan) and the raycaster game brief on
  2026-11-08 (19 h 20 min, 60 sessions, 19 tasks, two final reviews).
  The second run changed builds and settings during pauses, so it is
  evidence that dsh works through a long run, not a clean measurement.
  It showed: dsh reads images with `read_image` only when the run has
  `--vision` (without it, it refused all 16 reads); dsh summarizes its
  own context in a separate request (71 times), and the request after a
  summary lost most of its cached prefix in 61 of 70 cases. Tenaz's
  patch now turns that compaction off and the proxy refuses a summary
  request that still comes (ADR 0030); the patch was checked with
  `dsh --profile acp --dump-config`, the refusal only against dsh's
  source, and no run has used either yet. dsh now gets the user's
  Playwright and npm caches: in a 0.6.0 raycaster run it installed a
  browser under its own `HOME`, where `verify` did not find it. A
  sandboxed run writes them only while `~/Library/Caches` (or
  `~/.cache`) and `~/.npm` stay in `sandboxAllowWrite`, or the user's
  own paths are added there. A `cache` set in `~/.npmrc` is not read:
  dsh gets `~/.npm` while `verify` uses that cache; the same holds for
  fx, OpenCode and Qwen Code. No run has used this yet. What the
  probe showed: dsh did not send permission requests, so its tools run
  without the runner's approval and the watchdog sees a call only once
  it runs; its `usage_update` has no cache counts; it sends its answer after the
  model request ends (kept since the late-text fix, which logged 51
  `late_text` events in the raycaster run); web search needs a DeepSeek
  key; its system prompt is about 5,700 tokens. The media MCP server
  and the pinned skills are not given to it, and whether a fresh
  `DSH_HOME` needs the network on first start is not checked. The wizard
  and `tenaz doctor` do not detect it: a `dsh` on PATH may be the
  distributed shell.

- **A refused request continues in a fresh session.** A 400, 413, 415
  or 422 from the engine, other than an image, a prompt too long or the
  engine's memory, is journaled as `refused-continuation` and a fresh
  session goes on with a note (ADR 0025). A refusal that the fresh
  session meets again, such as a template or tool-schema error, uses up
  the continuations and is then retried as an engine failure, as before.
  Tested with unit tests only, not yet in a run.
- **A video file sent as a note** (ADR 0024). Qwen Code 0.26.6 sends a
  video it read as a `data:video/mp4` part, which Sushi refuses; the
  proxy puts a note in its place. Seen once in the articulated-cabinet
  run with Qwen3.8-Flash-Next on Sushi (2026-11-06): the reviewer of
  T014 read `outputs/motion.mp4`, got no 400, and finished in 20 turns,
  where the seven before it had each got a 400 on that video. Other agents
  and engines are not checked.
- **Earlier reasoning dropped by default** (ADR 0023). Until ADR 0028
  the proxy sent only the newest assistant message's reasoning; it now
  removes the earlier reasoning in steps (next item). `--set
  keepPastReasoning=true` sends it all. In the articulated-cabinet run
  with Qwen Code 0.26.6 and Qwen3.8-Flash-Next on Sushi (2026-11-05),
  two builders of T027 peaked at 45k and 51k tokens after 32 and 24
  turns, where most builders before it reached the 98k stop after 16 to
  56 turns.
  That is one task, not a measurement: how much longer a session lasts,
  and whether the model redoes work it reasoned out before, is not
  measured.
- **Earlier reasoning removed in steps** (ADR 0028). Removing it every
  turn cut the engine's cached prefix on every request: in the raycaster
  run (2026-11-08, dsh and Qwen3.8-Flash-Next on Sushi 1.5.1, its first
  679 requests) 83.7% of prompt tokens were cached and the median time to
  first token was 3.48 s, against about 95.7% and 2.2 s in three Sushi
  runs before ADR 0023. The proxy now keeps up to `pastReasoningTokens`
  (8192) of it, then removes all of it except the newest message's, in
  one step. A
  replay of that run's first 713 requests puts the cache at 90.3%, against
  84.9% for ADR 0023 in the same model; the replay models the engine's
  cache. Seen in the same run after the change: sessions 035-041 and
  046-060 (644 requests, one prefix-cache entry) cached 88.2% and
  90.8%, with a 1.46 s median time to first token in both, against
  84.5% and 3.58 s before it; sessions 042-045 ran on a Sushi with two
  entries and cached 84.3%. The parts had different tasks, so this is
  not a controlled comparison; whether 8192 suits other models and
  engines is not checked.
- **Qwen Code's compaction refused** (ADR 0022). The proxy knows Qwen
  Code's summarizing request by the opening of its prompt in 0.26.6. In
  the articulated-cabinet run (2026-11-03 and 04) it compacted 25 times
  before this, each wasted. Seen in the same run from 2026-11-04: the
  proxy refused Qwen Code's request 60 times, and each builder went on
  in a fresh session. A new Qwen Code version must be checked for
  that prompt.
- **A blocked task reopened behind an amend** (ADR 0018). In a run with
  Qwen Code 0.26.6 and Qwen3.8-27B (2026-11-03) a replan set a blocked
  task back to `todo` behind the card that amends its conflict's check;
  Tenaz rejected it twice and the run ended BLOCKED. Tenaz now accepts
  that backlog. Tested with the scripted harness only, not yet in a run
  with a real model. In the articulated-cabinet run with Qwen3.8-Flash-Next
  (2026-11-05) a replan reopened a task with no amending card, Tenaz
  blocked it again in silence, and the run later blocked with no task
  ready. Tenaz now tells the replan before it ends. Seen once:
  after `tenaz run --resume`, the next replan was told, dropped the task
  and gave its work to a new card, which was built in one attempt. The
  replan itself ran out of turns; its cards were kept.
- **`verify` that writes the working tree** (ADR 0035). In the Hardball
  3D run the checks wrote screenshots into `artifacts/`, which git tracked
  and whose bytes changed on each run: `T001.smoke.png` was committed 18
  times, most sessions ended with "reverted out-of-role changes:
  artifacts/…", and each reviewer was told to look at 5 to 11 screenshots,
  most of other tasks. Tenaz now fails an attempt or a bootstrap whose
  `verify` changes such files. It sees a change only when the bytes
  differ, and only in its own `verify` runs, not the agent's. Tested with
  the scripted harness only, not yet in a run with a real model. The
  scripted scenarios recover by moving the output to an ignored folder;
  the fake repository has no index, so the `git rm --cached` path the
  error suggests is tested against git alone, in the git adapter.
- **A conflict left on a passing attempt** (ADR 0034). In the Hardball 3D
  run T003's builder found R23 needs `T002.state` changed, wrote the
  conflict, and made its own check pass without it. The reviewer accepted
  T003 believing the conflict stood; Tenaz removed it in silence when
  T003 was done, so no replan could amend `T002.state`, and four replans
  were rejected trying. The builder and the reviewer are now told it does
  not stand. Tested with the scripted harness only, not yet in a run with
  a real model.
- **A planner told why its cards are rejected.** In the Hardball 3D run
  (2026-11-11 and 12, fx 0.0.16, Qwen3.8-Flash-Next on Sushi 1.6.0) four
  replans in a row wrote a card that amends `T002.state`, which no
  conflict named, and each was rejected, the valid amend for the blocked
  task with it. None was told why: the journal summary named no errors,
  and later entries pushed it out. The run ended BLOCKED. A replan now
  gets the last rejected replan's errors in "Why the last replan was
  rejected". A split or replan is also told its cards' errors before it
  ends, and gets one more turn to fix them (ADR 0033). When the run was
  resumed with these (2026-11-12 and 13), the first replan, told why,
  was accepted, and five of six replans were. The one rejected was told
  before it ended, and tried to fix an `amends` of a check no conflict
  named by editing the conflict file, which a planner may not write;
  Tenaz reverted it. The error now says what to do instead: remove that
  `amends`; only a builder declares a conflict, and a later replan may
  then amend the check.
  That wording is not yet tried with a real model. Cards still wrong
  after that turn are all thrown away, the valid ones too. A split that
  leaves fewer than two tasks is not told before it ends.
- **`--resume` after no task was ready.** A run blocked with no task
  ready gets one more replan on `--resume`. Tested with a
  scripted-harness scenario, and seen once in that run (2026-11-05):
  the replan ran, hit its turn budget, and the run went on.
- **A model per role** (`--model-for`, ADR 0011). fx is launched with each
  session's model: its `settings.json` is rewritten before the session
  starts. Run once with fx 0.0.15 and mlx-serve 26.10.3 holding two
  models on a 64 GB Mac (2026-10-29, stopped blocked at T003): a Ternary
  Bonsai 2 27B (2-bit) builder with a 131072 window, and Qwen3.8-27B for
  the other roles with 65536. In 31 sessions the journal names each
  role's model, with a budget of 85196 tokens for the builder and 42598
  for the rest. An earlier try with Flint int4 as the builder did not fit
  beside Qwen3.8-27B and mlx-serve's prefix cache, and mlx-serve once
  unloaded Qwen to load Flint (seen by the operator, not journaled). Not
  checked whether fx writes `settings.json` itself. The check that every
  model is loaded passed against that mlx-serve; the lease freeing and
  reloading them around an image is tested with fake engines and a
  stand-in server for the generic engine's commands, not against Kapitsa,
  mlx-serve or a generic engine holding two models; so is a heavy job,
  which goes through the same unload and reload. TensorFold's scripts
  have not been run again since a generic engine that still serves its
  model after an image is no longer started. The preflight's probes
  (reasoning, cache, a tool call, an image) run on `--model` only, so a
  role's model is never probed; and every role's model takes the run's
  `--vision`, so a reviewer that cannot read images is still sent them
  when the run's model can. In that run one `diffLimitBytes` served every
  reviewer, whatever its window: the reviewer's first request was 30245
  tokens of its 42598 budget, and the diff was half of Tenaz's prompt
  (40.6k of 79.4k characters). The diff now takes `diffShare` of the
  reviewer's own budget (ADR 0012), tested with the scripted harness; no
  real run has used it yet. With Pi, each session's Pi process is
  launched with its role's model, and the run's `models.json` lists every
  model of the map; a role's window and inputs come from the user's
  `~/.pi/agent/models.json` when it lists the model. Run once with Pi
  1.4.0 and two models on mlx-serve 26.10.3, swapped (2026-11-02, see
  below): Pi's own session files name the builder's model for the
  builder's sessions and the run's model for the others, and mlx-serve's
  log shows no load Tenaz did not ask for. Not run with a role's model
  listed in the user's `models.json` under the run's provider.

- **Swapping the role models** (`--swap-models`, ADR 0015). Run twice on
  2026-11-02 with mlx-serve 26.10.3 on a 64 GB Mac, with Flint int4
  and Qwen3.8-27B 4-bit (21 GB and 17 GB resident, as mlx-serve reports
  them), on a one-page goal for a small Python package:
  - fx 0.0.15, Qwen3.8-27B for the run and Flint as the builder: 11
    sessions, paused by hand during the eleventh, a reviewer. The check
    at the start loaded each model in turn (Flint 3.5 s, Qwen 6.1 s) and
    left Qwen resident; four swaps went through, before the first
    builder, the split, the first builder after it and a reviewer. Flint
    failed its task three times, and the task was split; the first new
    task took three builder sessions too.
  - Pi 1.4.0, Flint for the run and Qwen3.8-27B as the builder: COMPLETE
    in 28 minutes and 8 sessions, both tasks done at the first try.
    Four swaps went through, one before each builder and reviewer; the
    final review needed none.

  An unload took 37 to 84 ms, a load of Flint 2.1 to 3.5 s and of Qwen
  3.7 to 6.1 s. No builder after a builder swapped, no run journaled
  `evicted`, memory pressure stayed normal, and mlx-serve refused no
  prompt for memory. Not run against Sushi, which served neither model
  here; whether Sushi loads a model by itself when a request names one
  that is not loaded is not known. Not run with a model that barely
  fits alone either: Qwen3.8-Flash loaded in mlx-serve only with
  `--skip-mem-preflight`, and mlx-serve then refused the preflight's
  three prompts for memory (see the next entry). A swap that fails,
  and a stop during a swap, are tested with fake engines only. Only the
  load-api engine swaps; a generic engine is refused, since its stop
  ends every model.

- **The preflight and an engine's refusal.** On 2026-11-02 mlx-serve
  26.10.3 refused the three preflight prompts for memory (HTTP 503) under
  Pi 1.4.0, with Qwen3.8-Flash loaded through `--skip-mem-preflight`.
  The run stopped saying there was no reasoning, no reused prefix and
  no tool call, advised another model, and pointed to
  `.tenaz/private/preflight.*`, which Pi never writes. The preflight now
  stops with the engine's error when the engine ran out of memory,
  answered 502, 503 or 504, or was not reached, and names only files the
  harness writes. Tested with the scripted harness and fakes only: not yet
  run against a refusing engine with fx or Pi. That Pi leads a 503 with
  `503: ` is assumed from its 400s; a Pi message without the status is
  still told by its memory wording, but a busy engine is not. With fx,
  an engine error that came with an error status now starts with it
  wherever a session records it; that too is tested against the proxy's
  fake engine only.

- **Heavy jobs** (ADR 0010). Tested with the scripted harness and a fake
  job runner; the lease cycle with fake engines, and whole runs with a
  lease over a fake LLM whose reload after the job fails or that cannot
  unload; the job runner itself with `sh`. No real model has declared a job yet, so whether a
  small model declares one at the right moment, rather than running the
  work in the background, is unknown. With an engine that cannot unload
  (`--engine generic` without stop/start scripts) the job runs next to the
  resident LLM, with only the request gate closed, and may still fail for
  memory. `verify` still runs with the LLM loaded, so checks that render
  can clash the same way. No job has yet run under the sandbox launcher
  (sandbox-exec, bwrap), with a GPU program, or around a real engine's
  unload and reload (Sushi). A crash of Tenaz during a job leaves the job
  running, in its own process group: stop it before resuming the run.

- **An engine error inside a stream** (Sushi's `GenerationOutOfMemory`),
  with fx; Pi reports engine errors itself. Its shape, `data: {"error":
  {"message":…},"choices":[{"finish_reason":"error"}]}`, was read from
  Sushi 1.4.0's binary, not captured from a real failure, and no real
  out-of-memory failure has gone through the proxy yet. If Sushi sends it
  otherwise, the session is rerun as before, as a harness exit. The proxy
  reports the error when the chunk arrives, before fx can exit on it,
  whether the engine ends its events with `\n\n` or `\r\n\r\n`.
  Only that shape, an `error` object or string in a `data:` chunk, is
  read; how llama.cpp, vLLM or Ollama send an error inside a stream has
  not been checked. The same chunk in the body of an error status gives
  that error's message after the status; no engine has been seen to send
  one. With Pi, an out-of-memory error is tested only with the scripted
  harness's own wording; no real one has been seen.
- **A prompt the engine cannot fit.** mlx-serve 26.10.3 refuses a request
  whose prefill does not fit in free GPU memory ("This prompt (30245
  tokens) does not fit in GPU memory even after freeing the prefix cache
  … It was refused before any work started."), which fx reports as
  `ProviderError`; fx refuses a prompt it cannot compact into the model's
  window with `ContextCapacityExceeded`. Tenaz reads the first as the
  engine running out of memory (ADR 0012), and still sends the same
  prompt again after each wait, up to `engineRetries`, then stops the run
  as engine unavailable, saying to free memory or reload the model. The
  matcher is tested with the recorded message, not yet against mlx-serve
  itself; the error body around it (`error.message`) is assumed, not
  captured, and so is whether it comes as an HTTP error or inside the
  stream. fx's refusal before any reply blocks the run at once (`prompt
  too large:`), since the same prompt would be refused again; this is
  tested with the scripted harness and the stderr fx left in that run,
  not yet against fx itself. Seen twice in the Digger 3D run of
  2026-10-29, seven sessions each time: reviewers on a 281k-character
  prompt that fx refused, then, with the lists of changed files clipped,
  reviewers that mlx-serve refused at 39468 tokens after three turns and
  then at 30245 tokens, before reading a file. The same refusal also came
  mid-session in two earlier reviews: one session finished anyway, and
  the other's rerun ran to the end. Before each session Tenaz now
  estimates the first request (3 bytes per token plus
  `harnessReserveTokens`) and blocks when it is over the role's budget.
  The 8192-token reserve is fx 0.0.15's measured 6750 rounded up; Pi's
  own prompt and tools were not measured, and a newer fx may add more.
  The check is tested with the scripted harness only, not yet in a run
  against fx or mlx-serve.
- **An output limit the engine cannot fit.** Sushi refuses a request
  whose prompt and output limit together do not fit its memory, with a
  400 that names what fits: "Context 103038 does not fit in GPU memory:
  … max_tokens 13186 fits (asked 16384); maximum context: 99840
  tokens." In the Last Delivery run of 2026-11-18 (fx 0.0.17; the
  Sushi version was not recorded) 7 such refusals ended 6 builder
  sessions. The engine proxy now sends such a request again, once, with
  the limit that fits, when it is at least a quarter of the one asked;
  the session's journal line then has an `output-limit-lowered` watchdog
  event (with Pi, which does not take the proxy's events, the resend is
  only logged). A second refusal, or less room, is passed on: Tenaz
  reads its `maximum context` less the output limit asked (here 83,456
  tokens) as the most prompt the engine can hold, as for a prompt too
  large, and lowers the context budget. Tested with the recorded
  message, a fake engine behind the proxy and the scripted harness, not
  yet against Sushi itself.
- **An engine that does not report cached tokens** (ADR 0007). Tested with
  recorded usage shapes, LM Studio's among them, and the fake harness; the
  preflight has not yet been run against LM Studio with this change.

- **A tool call over `toolMinutes`.** Tenaz aborts the turn and prompts
  the same session again (ADR 0004). Tested with the fake harness only:
  that Pi takes a prompt after `abort` with its context, and that fx stays
  usable after `session/cancel`, have not been run against the real tools.
  An ACP call announced as pending is timed from when it is about to run:
  its permission request or `in_progress`. An agent that sends neither
  for a call reports it only when it ends, so `toolMinutes` cannot stop
  it, and an agent that exits during such a call is taken for an engine
  failure rather than a crash in the call. Seen by hand with a minimal
  ACP client, not recorded: fx 0.0.16 (newer than 0.0.14 and 0.0.15,
  the versions in the table above) in the `ask` mode Tenaz sets asks
  permission for a shell call, and OpenCode 1.19.5 and Qwen Code 0.26.6
  send `in_progress` with the call's input. A call announced while the
  reply streams now usually starts after that reply's turn ends, so its
  time and its loop check fall in the next turn. An update or an end for
  a call the agent never announced with `tool_call` is not reported at
  all.
- **Streamed replies through the proxy.** The proxy decodes a streamed
  reply one whole event at a time, so a character the network splits
  between two chunks arrives intact; that is tested with unit tests, not
  seen against a real engine. An event ends at a blank line, its lines
  ending with `\n` or `\r\n`; a bare `\r` does not end a line. A stream
  passes as the engine sent it, unless the request offers a tool whose
  arguments the proxy repairs and the engine answers with a success
  status: then each event it sends ends with `\n\n`. An event the
  repair passes on keeps its own lines; one it rewrites becomes a single
  `data:` line. `\r\n` framing is tested with unit tests, and the error
  report also with the fake engine; no engine has been seen to send it.
- **The pause after a capacity error** (`capacityRetryWaitSec`), and a
  stop during it, are tested with the fake harness only, not against an
  engine that runs out of memory.
- **A paused session's continuation** is kept through reruns and blocks
  until a session that continues it is done; that is tested with the
  scripted harness only, for builder sessions, not with fx or Pi. The
  flag does not say which session it is owed to: the first session after
  the pause gets the note, whatever its role or task; only a paused task
  review is taken back without it. The note says the session ran out of
  context even when a pause stopped it.
- **A split child correcting its ancestors' notes** (ADR 0013) is tested
  as an ownership rule only. No run has had a builder keep such an edit
  yet; the Digger below the Mine run of 2026-10-30, whose T021dd asked for
  one, ran a binary from before the change.
- **fx and the skills above the project.** fx looks for skills from the
  project upward and stops only at `HOME`. Tenaz gives fx a `HOME` inside
  the project, so for a project under your home folder fx goes on past it
  and finds the skills you installed for other agents (`~/.claude/skills`,
  `~/.agents/skills`, `~/.codex/skills`, and a repository's `skills/` when
  the run is in a worktree beside it). The 0-byte catalog keeps them out
  of the prompt, but fx 0.0.14 still returns them from `capability_search`
  and loads any of them with its `skill` tool, without a permission
  request, so Tenaz cannot refuse it. Seen with a scripted model over
  `fx acp`: 354 skills under the home folder, none for a project in
  `/tmp`. In the image-landing run of 2026-10-25 one `capability_search`
  returned a cloud media skill, which the model did not load. With skills
  pinned, the catalog is on: in the explainer run of 2026-10-27 fx listed
  about 350 skills next to the 5 pinned ones, and the model loaded only
  pinned ones. A project
  outside your home folder avoids it; a fix needs fx
  ([vercel-labs/fx#1458](https://github.com/vercel-labs/fx/issues/1458)).

- **Pi and the proxy.** Pi's requests go through the proxy, so the engine
  hold covers them, but Pi gets no media tools (it runs with
  `--no-mcp`), and Pi's request records take their usage from Pi rather
  than the proxy, so they carry no server timings (draft acceptance).
  `--no-proxy` points Pi straight at the engine.
- **mlx-serve serving the LLM and the images.** When `--images` is the
  LLM's own server, Tenaz keeps the LLM loaded and leaves the memory to
  the server (`lease llm kept` in the journal). mlx-serve 26.10.3 does
  not make room by itself with its defaults: up to 3 models stay loaded,
  and its free-memory check refused to load Qwen-Image 2.1 8-bit next to
  Qwen3.8 27B 4-bit (`503 … InsufficientMemory`) in the image-landing run
  of 2026-10-26. Set "Max models loaded at once" to 1
  (`--max-resident-models 1`) and restart the server: an image request
  then unloads the LLM and loads the image model, and the next chat
  request swaps them back. Checked by hand: a 1536×864 image in 147 s,
  the LLM back in 2 to 4 s, the size and seed respected. The first chat
  request after each image computes its prompt again, since the prefix
  cache goes with the LLM.
- **mlx-serve and 3D** (ADR 0020). Checked by hand on 2026-11-03 against
  mlx-serve 26.11.1 on a spare port, with Tenaz's `MeshApi` adapter and a
  512×512 drawn cutout of a cabinet: Idol (seed 7, `mode: synthetic`)
  wrote a 27 MB GLB in 76 to 80 s; TRELLIS.2 at 512 (seed 7) wrote a
  10 MB GLB (300000 faces) in 50 s. Both files start with the `glTF`
  magic. mlx-serve keeps a 3D model loaded after its job: with Idol still
  resident (4 GB), TRELLIS.2 was refused with `503 … out_of_memory`,
  since its free-memory check asks for about 26 GB even at 512, and
  worked once Idol was unloaded (`POST /v1/unload-model`). In the first
  real run TRELLIS.2 stayed loaded for hours after its job, next to the
  LLM, so Tenaz now unloads the 3D model (and an `--images` model) after
  each job. Checked by hand on 2026-11-04 through the adapters against
  mlx-serve 26.11.1 on a spare port with no model loaded:
  `/v1/unload-model` answers 200 `state: unloaded` for a known model and
  404 `model_not_found` for an unknown one, which Tenaz journals as a
  failed unload. Freeing a loaded TRELLIS.2 through it was seen by the
  operator (HTTP 200), not through Tenaz: a run was using the memory.
  The unload is not checked against `--images` servers other than
  mlx-serve: one that answers an unknown route with something other than
  404, 405 or 501 gets a `failed unload` in the journal after each job
  (the job is kept).
  Not verified: a `generate_3d` call from an agent in a real run (the MCP
  tool is tested only against fakes), TRELLIS.2 at 1024 or 1536 (about
  6.7 minutes at 1024 measured outside Tenaz), Hunyuan3D and Pixal3D,
  and a run whose LLM is on the same mlx-serve. The tool refuses a picture
  that is not a PNG or JPEG, and paths that leave the project, also
  through a symbolic link, or go into `.git` or `.tenaz`; these checks run
  before the call waits for the lease, so a file or link swapped in
  between is not seen (the agent's own shell can reach as much).
- **A capacity ceiling tried again** (ADR 0014). Covered by unit tests of
  the ledger only. No run has yet held the ceiling for twice the wait and
  raised the budget past it, with an engine that held the raise or
  overflowed it.
- **A peak the engine held raises the cap** (ADR 0026), journaled as
  `context-cap-overrun`. Seen once, in the
  articulated-cabinet run resumed on 6 November: from 44942 the cap rose
  session by session to 82232 within a night, with no engine error. The
  first two replans after the resume were still cut. Only seen
  with Qwen Code on Sushi. Since ADR 0043 the cap rises to the peak
  itself, not 0.8 of it; that is covered by unit tests and a scripted
  scenario only, not yet seen in a run.
  A session with an `output-limit-lowered` event does not lift the cap
  nor count toward a raise (ADR 0047): covered by a scripted scenario
  only, not yet run against Sushi. With Pi, which does not take the
  proxy's events, such a session still lifts the cap.
- **Release attestations.** The release workflow attests each archive
  (`actions/attest`, generated by cargo-dist 0.32); `gh attestation
  verify` passed for both archives of v0.3.0. Only the archives for each
  platform and their `.sha256` files are attested; the installer script,
  the Homebrew formula, the source tarball and `sha256.sum` are not. The
  installer and the formula download attested archives.
- **Media through fx with long jobs.** Which route fx takes for a
  10-minute tool call has not been measured.
- **Linux and NVIDIA memory.** Memory pressure, swap and the engine's
  footprint are sampled on macOS only.
- **The sandbox** (`sandbox=true`) has been tested on macOS, with `verify`
  and a Pi session against a local model, and with fx in the Lotion Pump
  run (2026-10-28, Blender 5.2 on Metal). Before that run, with the
  default write roots, Blender could not write Metal's shader cache in the
  per-user cache (`getconf DARWIN_USER_CACHE_DIR`) and every `./blender`
  call took about 10 s longer (a 256-pixel, 16-sample render: 11 s against
  0.9 s); the run added the directory to `sandboxAllowWrite`, which brought
  it back to 0.9 s. That directory is now a default write root on macOS,
  but Blender has not run with the new default yet.
  The Landlock version for Linux compiles and its rules are unit-tested,
  but it has not run on a Linux kernel yet.
- **Writes outside the project** without the sandbox (ADR 0008). Only the
  write tools' own path argument is checked (`path`, `file_path`); a shell
  command that writes elsewhere is not seen. Symbolic links are not
  followed. Tested with the scripted harness; not yet seen against Pi or fx
  with a real model.
- **fx and output that is not UTF-8.** fx 0.0.14 exits with "stream did
  not contain valid UTF-8" when a shell command prints such bytes (`head -c`
  cutting a character in half, for example). In the runs where this
  crash was seen, every one came from `cat -e` or `cat -et` on macOS,
  which in a UTF-8 locale prints many non-ASCII characters (dashes, curly
  quotes, arrows) as invalid UTF-8. Tenaz charges the attempt and tells
  the next session to use `od -c` or `grep -n` after a `cat -v/-e/-t`,
  and not to cut output by bytes otherwise; the protocol says the same.
  A reviewer that crashes this way is retried once, told why; when the
  retry gives no verdict either, the task is accepted unreviewed and the
  final reviewer is told. The session's work in progress is lost. The
  fake harness reproduces the crash; it has not been rerun against fx
  itself.
- **Replies cut at the output limit.** fx is given a 16384-token output
  limit; a reply that reasons past it ends the session (fx 0.0.16 exits
  on `OutputTruncated`; 0.0.17 ends the turn as below).
  Tenaz charges the attempt, says why in the next briefing, and lowers the
  reasoning effort for the next session of the same role through the proxy,
  so without the proxy (`--no-proxy`) the effort stays as configured.
  Until 2026-11-16 the next session of any role took it: in the Hardball
  3D improvements run (fx 0.0.17, Qwen3.8-Flash-Next on Sushi 1.6.0) a
  cut builder's attempt passed `verify`, its review ran at the lower
  effort, and the builder after it ran at `medium` and was cut again.
  With fx the lowered effort is tested with the fake harness only; with
  Pi 1.6.0 it was seen in the real run of 2026-11-25 (see "A thinking
  level per role", above). TensorFold ended a reply cut inside a tool
  call's arguments with `finish_reason: tool_calls` at 16384 of 16384
  tokens, and fx reported `InvalidToolArguments`; the proxy now reports
  any reply that reaches the request's output limit (16384 when the
  request does not say) as `length`. With fx this is tested against a
  fake engine only; with Pi, both replies cut in that run were reported
  as `length`.
  Each fx session's reasoning text is kept in
  `<label>.thinking.md` in the private folder to show what such a reply was
  doing; fx 0.0.14 sends it as ACP thought chunks, seen in the
  image-landing runs of 2026-10-25.
- **fx 0.0.17 ends a cut turn with a stop reason ACP does not have.**
  Where fx 0.0.16 exited on a reply cut at the output limit, fx 0.0.17
  answers the prompt with `stopReason: max_output_tokens`; ACP's is
  `max_tokens`. Tenaz's ACP client fails to read it ("unknown variant
  `max_output_tokens`"), the connection ends and fx exits with code 1.
  The session ends as it did with fx 0.0.16, and Tenaz still reads the
  cut from the proxy, so it is charged and handled the same; only the
  harness exit in the session's record shows the parse error. Seen twice
  in the Hardball 3D improvements run (2026-11-16, Qwen3.8-Flash-Next on
  Sushi 1.6.0).
- `verify`'s time limit kills the process but not grandchildren it left; a
  tool call that forks without limit is not stopped by the runner.
- The bootstrap runs in three steps, one session each (ADR 0003): the
  spec and map, then a minimal `verify`, then the task cards. A
  model that writes more than its step has the later steps passed by
  their checks. Run once with fx and Qwen3.8 27B on TensorFold
  (image-landing, 2026-10-25): three sessions, 13 minutes, each step
  passed on its first attempt. On 2026-11-02, in the two runs that
  swapped role models (fx 0.0.15 with Qwen3.8-27B, Pi 1.4.0 with Flint
  int4, on mlx-serve 26.10.3; see Known gaps), it ran on an existing
  project, a small Python package: three sessions each, every step
  passed on its first attempt.
- `maxBootstrapAttempts` applies to each bootstrap step. A pause during a bootstrap session counts as one of its attempts. An
  attempt that leaves fewer problems than the one before does not count,
  up to `maxBootstrapAttempts` such attempts. `--resume` on a run blocked
  in bootstrap starts both counts again. Task cards a model wrapped in a
  code fence are unfenced before they are checked, and task ids listed
  under `requires` are read as dependencies. When cards a planner wrote
  later cannot be read, a replan session gets the problems to fix, twice
  in a row at most, before the run blocks.
- **Existing projects.** `init` refuses a project directory that holds
  files of a larger repository (a monorepo package, for example): point
  it at the repository root, or pass `--in-place` to make the directory a
  nested repository of its own. A directory inside a repository that
  tracks nothing in it (ignored, or not added yet) is a new project and
  becomes a nested repository without `--in-place`. `tenaz finish` authors the
  delivered commit as Tenaz rather than as you (amend it with
  `git commit --amend --reset-author` if needed), and with
  `--remove-worktree` it removes the run's worktree without asking for
  confirmation. The existing-project mode (`.tenaz/verify` and the
  bootstrap section) ran with fx 0.0.15 and Pi 1.4.0 on a small Python
  package (2026-11-02, see the bootstrap above); not yet on a large
  repository.
- Whether fx loads the project's `AGENTS.md` by itself has not been
  checked; Pi does. The Tenaz protocol is in every prompt either way.
- **OpenCode and Qwen Code: the runs** (`--harness opencode`,
  `--harness qwen`, ADR 0019). Each ran once on the same word-count brief
  with Qwen3.8-27B on mlx-serve. OpenCode 1.19.5 reached COMPLETE in 19
  sessions (six tasks); OpenCode 2.5.1 ran three more beside Codex
  roles (see Codex). Qwen Code 0.26.6 finished two of seven tasks in
  11 sessions, then stopped BLOCKED: its builder declared a conflict with
  a done check, and both replans wrote the amending card but set the
  blocked card back to `todo` instead of `dropped`, and Tenaz rejected
  that backlog. Tenaz now accepts it (ADR 0018); this run has not been
  repeated. Before these kinds existed, each agent reached COMPLETE
  through a script given as `--fx-bin`
  (OpenCode: 18 sessions, Qwen Code: 21). Most sessions that failed in
  these runs were mlx-serve running out of memory, which Tenaz ran
  again; Qwen Code's last replan reached the output limit. After the
  runs, Qwen Code's `HOME` held a process registry and undo copies of
  edited files, but no conversations or memories.
- **Qwen Code: reads and writes.** A run with Qwen3.8 Flash on Sushi
  (2026-11-03) stopped a session that had read 20 new files with
  `ReadFile` as idle, and journaled `writes: 0` for every session: the
  watchdog knew only Pi's and fx's tool names. It now takes the effect
  from ACP's `kind` and knows Qwen Code's names (ADR 0021). Checked
  against Qwen Code 0.26.6's sources (its tool names and that it sends
  `kind`) and unit tests; no run has used it yet. OpenCode's `kind` was
  not checked: no OpenCode session recorded it.
- **MCP servers of your own** (`--mcp`, ADR 0032). Two runs on
  2026-11-10 with fx 0.0.16, Qwen3.8-Flash-Next on Sushi 1.6.0 and Blender
  Lab's MCP server 1.0.3 (`blender-mcp --transport http`, its add-on in a
  background Blender 5.2.1), each building a scene in that Blender and
  saving it to a `.blend` that `verify` opened with a separate Blender.
  - A small animated scene, paused by hand after 15 sessions with 5 of 10
    tasks done: fx listed the server's tools, and four of five builders
    built with `execute_blender_code`.
  - An animated pagoda, which ran to the end in 13.4 hours: 16 tasks, 70
    sessions, a rendered film. Builders made 83 calls through the server
    and ran a Blender of their own about 300 times for checks and
    renders. When the run was paused and resumed, the server was gone; a
    builder started Blender and the server again itself, and reached it
    through a small HTTP client it wrote, not through fx's MCP tools.

  Not checked: OpenCode, Qwen Code and `--harness acp` with such a
  server; a server that stops mid-call; the time limit on a long call.
  With Sushi and Blender together memory ran short: in the pagoda run
  three sessions ended out of memory and 286 GiB were swapped in. A
  token in a server's URL is kept in `run.json` and shown in `init`'s
  command line.
- **OpenCode and Qwen Code: not checked.** Media tools over MCP and their
  time limit (OpenCode's MCP `timeout` may only bound listing the tools),
  pinned skills, `--model-for`, pause and resume, a run in the OS sandbox,
  and whether Qwen Code knows the model reads images (its settings do not
  say). Tenaz removes the context files Qwen Code reads from its `HOME`
  before each session; no run has written one. Neither agent takes a
  steering message: Tenaz steers only fx and Pi, so a watchdog stops their
  sessions without a warning. OpenCode installs its plugin package (about
  60 MB) into its `HOME` on the first run, from the user's npm cache (their
  own `npm_config_cache` when set, else `~/.npm`): in a sandboxed run, a
  cache outside `sandboxAllowWrite` should break it. Qwen Code starts
  with a system prompt of about 21k tokens (OpenCode about 7k), so a small
  window fills sooner.
- **Install script and Homebrew formula.** Both installed `tenaz` 0.1.0
  from the published v0.1.0 release on macOS (Apple silicon): the install
  script into a scratch folder, `brew install aartiles/tap/tenaz` into
  Homebrew. Neither has been tried on Linux. The install script skips the
  checksum check on macOS, where there is no `sha256sum`. The job that
  pushes the formula needs `HOMEBREW_TAP_TOKEN` to have write access to
  `aartiles/homebrew-tap` (Contents: read and write on that repository).
- **`tenaz doctor`'s advice** has been checked on macOS with Sushi running
  and with nothing on `PATH`. The install commands it gives for Pi, fx,
  OpenCode and Qwen Code come from their READMEs and were not run; the
  context settings it gives for LM Studio, Ollama, llama.cpp and vLLM were
  not tried against those engines.
- **An output limit other than 16,384** (`maxOutputTokens`, ADR 0041).
  What each harness is configured with, and the `max_tokens` the proxy
  puts into a request that names none, are tested with fakes only. No
  run has used a limit above 16,384 yet: it is not checked that fx,
  OpenCode, dsh, Pi or the generic agent send the configured limit, that
  Qwen Code sends no limit of its own (so that the proxy's applies), or
  that mlx-serve and the other engines honour 65,536 rather than cut the
  reply at a lower limit of their own. Nor what an engine does with a
  request whose prompt and limit together pass the window, which the run
  warns about: it is assumed to cut the reply or refuse the request.
- **Splash's engine timings.** Tenaz reads Splash 1.7.6's `/metrics`:
  `splash_requests_completed_total` for the request count,
  `splash_http_ttft_seconds_sum`, `splash_prefill_wall_milliseconds_total`,
  `splash_decode_wall_milliseconds_total`,
  `splash_decode_output_tokens_total` and the drafted and accepted
  tokens. Checked on 2026-12-04 against a live Qwen4 run (Pi 1.6.0):
  read a few milliseconds after each reply, as Tenaz reads them, all 11
  replies had one completed request, one first token
  (`splash_http_ttft_seconds_count`), exactly the harness's output
  tokens, and prefilled tokens (`splash_prefill_input_tokens_total`)
  exactly the harness's prompt less cached tokens; the match compares
  these. Splash's prompt and cache counters
  (`splash_cache_prompt_tokens_total`, `splash_cache_reused_tokens_total`)
  equal the harness's counts, but are counted when a request starts: in
  6 of those 11 replies Pi had already sent the next request, after a
  quick tool, and its prompt was in the reply's change. So they are not
  read. `splash_http_request_seconds_sum` is left out for the same
  reason (it is counted after the response is written). Splash counts
  prefilled tokens and prefill time as each 2,048-token chunk ends, so a
  next request with a chunk done before the read makes its reply
  unmatched, unless the read before it also caught one of this reply's
  chunks of the same size (two near misses in a row). Splash 1.8.0 ran
  with it in the Pocket Roads run of 2026-12-09 and its two reopens on
  2026-12-10, and all 1,673 of their lines in `requests.jsonl` have
  timings. Splash 1.7.3 and versions other than 1.7.6 and 1.8.0 are
  untried.

## Model and engine behaviour seen in testing

These are not runner bugs, but they decide whether a run gets far:

- **Reasoning-only answers.** With thinking at `medium` or `high`, the
  tested model often ended a bootstrap turn with reasoning only and no
  tool call. The runner retries the bootstrap, but a run can block there.
- **Drafting everything before writing.** Qwen3.8 27B on TensorFold, given
  the whole bootstrap in one session, drafted every file in its reasoning
  and hit the 16384-token output limit before writing any, even at low
  effort; the bootstrap in steps (ADR 0003) is the answer to that. It
  still reasons long in reviews: in the image-landing run the reviewers
  took about 88 minutes against 106 for the builders.
- **Steered reviewers and MINOR findings.** In the same run, reviewers
  steered for context wrote handoff notes they may not write, and one
  asked for changes over a MINOR finding. Steers now ask each role for
  the file it owns, and a `CHANGES` with MINOR findings only is accepted;
  neither has been run against a real model yet.
- **Lost tool arguments.** The engine sometimes streamed `{}` as a tool
  call's arguments; the harness rejects them and the watchdog stops the
  session.
- **The engine running out of memory part way through a reply.** In the
  Lotion Pump run (Sushi 1.4.0, fx 0.0.15, Blender rendering on the same
  GPU) seven sessions ended this way: Sushi logged `Command buffer
  execution failed: Insufficient Memory` and `streaming error:
  error.GenerationOutOfMemory`, and fx stopped at once (`ProviderError`,
  `saw_content=false`, no retry) and exited. The run log said `failed
  (toolUse)`. Each time the model had just started a render or a
  `verify` that renders, often left running in the background. The proxy
  now reads an error the engine sends inside a stream that started with
  status 200, and the session says `failed (engine out of memory)` and is
  rerun as an engine failure (journal `engine-retry` cause `engine`). See
  "Known gaps" for what is not verified.
- **Engines that report draft acceptance** in llama.cpp's
  `draft_n` / `draft_n_accepted` layout get it in `requests.jsonl` and
  `tenaz status`. Sushi 1.2.4 reports it only in its log.
