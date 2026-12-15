# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.11.0] - 2026-12-15

### Added

- `tenaz run --harness-for ROLE=HARNESS --model-for ROLE=ID
  --context-window-for ROLE=N` moves a role of a started run to another
  harness or model, with `init`'s checks (ADR 0057). `--model-for` alone
  keeps a role's harness; `--harness-for` alone gives it the run's
  model; the run's own harness or model brings it back; a role on an
  endpoint keeps a model and window of its own. `tenaz run` prints each
  move once saved, and refuses one while another run works on the
  project. The move is saved in `run.json`, whose role pins can now
  change during a run, and `journal.jsonl` gains a `roles-changed`
  record (`roles`, each with `role`, `from` and `to`; `harness`, `model`
  and `window` in those, left out for the run's own). A run stops when
  `run.json` changed between reading it and taking the run lock, as when
  another `tenaz run` moved a role in between. Tested with unit tests
  and one scripted run, and in the Pocket Roads run of 2026-12-12/15,
  which moved its reviewer from Codex to the run's local model with
  `--harness-for reviewer=pi`.
- `tenaz init --harness-for ROLE=HARNESS` runs one role in another agent
  than `--harness`, for example a reviewer in OpenCode while Pi builds
  (ADR 0054). Each agent's version is recorded in `run.json`, its
  executable comes from its own `--*-bin` flag, and `tenaz run`
  replaces it the same way. `tenaz run` refuses a `run.json` whose
  pins `init` would refuse.
  `run.json` gains `roleHarnesses` in its config and `harnessBins` in
  its launch, `tenaz status` a `Role harnesses:` line and
  `role_harnesses` in `--json` (each role's `kind`, `version` and
  `metered`), and a session record in `journal.jsonl` gains `harness`
  when it ran in another agent than the run's. Such an agent that
  cannot open a session blocks the run; one at its usage limit is
  handled as in a session. Tested with the scripted harness, and in
  three real runs with Codex roles; other agents only with the
  scripted harness.
- `tenaz init --harness-for ROLE=codex` runs a role in OpenAI's Codex
  CLI on the user's own ChatGPT subscription (ADR 0054), through its ACP
  adapter `codex-acp` (`@agentclientprotocol/codex-acp`; `--codex-bin`
  when it is not on PATH). The role needs `--model-for` with Codex's
  model id and `--context-window-for`; `init` refuses an
  `--endpoint-for` on it, `--harness codex`, and a run with every role
  on Codex, and warns when the builder is on it. Each session starts the
  adapter in its `workspace-write` mode: Codex writes and runs commands
  in the project as any agent does; before it writes outside the
  project or uses the network it should ask over ACP (not yet seen:
  the two runs in this mode made no such request), and Tenaz allows it.
  Its model and the role's thinking level, as Codex's reasoning effort,
  go in `CODEX_CONFIG`; the run's MCP servers are offered in
  `session/new`.
  - Its sessions run unmetered: they talk to OpenAI, not through the
    proxy, so the run's own counts leave them out. A session record in
    `journal.jsonl` says `metered: false`, with the tokens codex-acp's
    answer to each prompt names as its `usage` (zero when an agent names
    none; ADR 0057) and the agent's own context as `context_peak`; its
    failures are rerun as an `engine-retry` with the cause `agent`, and
    lower no context cap.
    `tenaz status` marks the role `(unmetered)`.
  - Codex keeps the user's `HOME` and sign-in in `~/.codex` (or an
    absolute `CODEX_HOME`), which a sandboxed run lets every session
    write, with `config.toml` and `AGENTS.md` there protected. `init`
    names the folder, and `init` and `tenaz run` refuse a
    `sandboxDenyRead` that would hide it. Codex starts without
    `CODEX_API_KEY` and `OPENAI_API_KEY` (and a relative `CODEX_HOME`,
    which Codex would read from the project).
  - A run waits out Codex's usage limit. When the adapter answers that
    the limit is reached (`codexErrorInfo: "usageLimitExceeded"` on any
    code, as the real adapter sent it, or -32003), the run waits until
    the reset plus a minute and reruns the session, counting no failure
    or attempt, and `journal.jsonl` gains a `quota-wait` record
    (`label`, `role`, `harness`, `resets_at`, `wait_s`). The reset is
    `resetsAt`, or else the time in Codex's words ("try again at
    11:44 PM"), today's in the machine's time zone; a dated reset, or
    one more than five minutes past, counts as none. With no reset,
    the run tries the session again every 15 minutes, the last try at
    the bound, and notifies only a session's first try; those records
    leave out `resets_at`. Once one session's waits would pass
    `quotaWaitMaxSec` (a new parameter, 21600 s by default), the run
    blocks as `quota exhausted: <role> on codex`; `tenaz run --resume`
    starts it again. `tenaz watch` shows the limit.
  - A command's output, which `codex-acp` sends in `_meta` rather than
    as the call's content, is its result (its last 16 KiB) in the
    session's transcript, the loop checks and what the next session is
    told of the last check. That holds too for a read, search or list,
    which `codex-acp` ends with only `{"exit_code":N}` as its
    `rawOutput`; a code other than 0 follows the output as
    `[exit code N]`, on a line of its own (tested with unit tests of
    that shape only; not yet in a real run). Codex may not stream a
    command's first lines, and `codex-acp` does not resend them, so
    they are missing (see Known gaps).

  Tested with fakes and a fake adapter, and in three real runs with
  `codex-acp` 2.13.0, the last two in `workspace-write` (see Known
  gaps in `docs/COMPATIBILITY.md`).
- `tenaz run` asks `codex login status` how you are signed in before
  the first session of a run with a role on Codex (ADR 0054),
  with Codex's API key variables dropped as its agent drops them. A
  ChatGPT sign-in lets the run go on; no sign-in, an API key (billed per
  token), or no answer (`codex` not on PATH, say) stops it before any
  session, naming the roles and `codex login`. Tenaz never signs in and
  keeps none of what the command prints. Tested with a fake `codex`;
  the real Codex CLI 0.170.0 gave the ChatGPT and not-signed-in answers
  by hand, and three real runs passed it with Codex CLI 0.177.1 signed
  in with ChatGPT; the API key answer is from Codex's source only.

### Changed

- A run started with 0.10.0 or earlier gets the new protocol and prompts
  (the reviewer's rules for later attempts, cards that ask for what the
  spec asks, a check's plumbing as MINOR) when `--refresh-templates` is
  added to the `tenaz run` that continues it (with `--resume` for a
  blocked run, `--reopen` for one that ended with gaps). Without it, its
  protocol and prompts keep the old rules.
- A prompt too large for its role's window now says to give the role a
  larger model with `tenaz run --resume --model-for` and
  `--context-window-for`, instead of in a new run. The skill says the
  model must be another id than the run's, whose window stays the
  run's.
- The reviewer of a task's later attempts is given the reviews that sent
  the earlier attempts back (ADR 0055). It checks those findings first,
  and raises a new MAJOR only when a card criterion is not met, the
  change broke something or weakened a check, or the fix for an earlier
  finding is wrong; any other new problem is MINOR. On every attempt, a
  hole in a task's own check that only a deliberate change opens, or a
  failure that needs a caller or environment the project does not have,
  is MINOR unless the spec asks for it (ADR 0056). In the Pocket Roads
  run of 2026-12-12/13 a Codex reviewer raised a new MAJOR on every
  attempt of the 7 tasks it blocked. Tested with the scripted harness;
  resumed with these prompts, that run had one review of a later
  attempt, which accepted it. The note to the retry of a review with
  no verdict is now the `Previous try of this review` section, not
  `Earlier review`.
- The agent skill and the README recommend Codex for bootstrap, split,
  replan and the final reviewer, with the per-task reviewer on the
  local model, and say what that saves and costs (ADR 0057). In the
  Pocket Roads run of 2026-12-12/14, 173 of the 208 Codex sessions were
  per-task reviews.
- A check's plumbing is MINOR in a review and no criterion of a card
  (ADR 0057): a process or browser a check leaves running that the
  next run reuses, replaces or kills, a temporary profile it keeps, a
  timeout missing on a rare path or a diagnostic it loses, unless the
  spec asks for it, it made `verify` hang or flake,
  it piles up with each run, or it leaves state that breaks or fools a
  later run (a stale server answering the next check, a new process
  left on every run). A check that can pass when the code is wrong, or
  a wait that can race, is not plumbing. The reviewer says in one
  paragraph how a card criterion asking only for a MINOR case is
  judged. The protocol's
  "Task cards", the reviewer, split and replan prompts say so. In the
  Pocket Roads run of 2026-12-12/14, the class this covers held up to
  67 of the 178 MAJOR findings (cleanup, timeouts, leaks, waits);
  racing waits and per-run pile-ups stay MAJOR. Only that it reaches
  those briefings is tested (with the scripted harness). Resumed with
  it, and with its reviewer on the local model, that run had 29
  reviews, all accepted at the first attempt; which change did that is
  not known.
- A task card asks for what the spec asks (ADR 0056). A split no longer
  turns a review finding that only a deliberate change exposes, or that
  needs a caller or environment the project does not have, into a
  child's acceptance criterion, and a replan writes no such criterion,
  unless the spec asks for it: when it helps, it goes in the card's
  Context, marked "not required". The protocol's "Task cards" states the
  rule for every card and `SKILL.md` for an agent's own bootstrap files.
  A replan may take such a criterion out of a `todo` card, a builder
  meets the spec instead of it, and a reviewer judges it by the spec,
  not the card: unmet, it is a MINOR finding that the card asks for more
  than the spec; the notes for a conflict file left on a passing attempt
  (ADR 0034) say the same. In the Pocket Roads run of 2026-12-12/14, a
  split wrote "transparent label text fails" into T002cc, and before the
  run got ADR 0055's prompts each review still raised a new CSS trick as
  MAJOR until the task blocked. Only that the protocol, split, replan,
  reviewer and builder rules reach those briefings is tested (with the
  scripted harness). Resumed with them, that run's six later replans
  (Codex) added five cards, each accepted at its first review by the
  local reviewer; no task blocked after it resumed, no split ran, and
  whether the replans kept to the rule was not checked.

### Fixed

- `tenaz run` with launch flags no longer saves them into `run.json`
  while another run works on the project, nor over a `run.json` that
  changed since it was read: it saved first and failed at the run lock
  after, so the run that was working could lose its settings, or a
  role move, at its next save.
- The repeat rule names a tool call by the name its start gave, and no
  longer by the one its end gives. `codex-acp` starts each command with
  its own title and ends every one as `exec_command`; in the Pocket
  Roads run of 2026-12-12/13 Codex reviewers that ran several different
  reads at once were stopped as "same exec_command call with the same
  result 6 times", in 3 of its sessions. The loop, repeat and
  big-output messages and a failed call's first error now show that
  title cut to 200 characters; a cut name, and a cut error text in
  `first_tool_error`, now end in `…`. Tested with unit tests of that
  order of events; not yet in a real run.
- A run with the fake harness (`tenaz demo`, the tests) no longer reads
  the engine's counters or samples its memory. The fake harness sends
  the engine nothing, so these were another program's, such as a real
  run's on the same Sushi. Reading the counters slowed every response
  down: an end-to-end test took 25 s with Sushi answering, and 82 s
  when something held the engine's port without answering, instead of
  8 s.

## [0.10.0] - 2026-12-10

### Added

- `tenaz run --reopen` continues a run that ended `COMPLETE_WITH_GAPS`
  (ADR 0052): the loop builds the tasks still `todo` (usually those the
  last final review added), then one more final review decides. It
  journals `run-reopened` with the tasks; `run.json` keeps its pinned
  values. A complete run, one with no `todo` task, or one that has not
  ended is refused with a message that says why. A plain `tenaz run` on
  such a run now says that `--reopen` can build its tasks. Tested with
  the scripted harness, and on the Pocket Roads run of 2026-12-09,
  reopened twice by hand on 2026-12-10 until its fourth final review
  accepted.
- `tenaz run --reopen --final-cycles N` grants a run that ended with
  gaps up to N more final reviews instead of one (ADR 0053): the loop
  builds what each but the last adds, without another reopen by hand.
  `run.json` gains `final_cycle_limit`, and the `run-reopened` record
  names N as `granted`. `--reopen` alone still grants one. A reopen
  never lowers the limit: a run that ended with reviews left keeps them.
  Tested with the scripted harness; not yet on a real run.
- `tenaz init --final-cycles N` (ADR 0053) sets how many final reviews
  the run may take before it ends with gaps: the `maxFinalCycles`
  parameter (2 by default), pinned in `run.json` like the others. It
  cannot be given together with `--set maxFinalCycles`.
- `tenaz run` starts a run that gives roles to other endpoints (ADR
  0049), which it used to refuse: the proxy sends each such role's
  sessions to its endpoint with its key. `tenaz run --no-proxy` is
  refused for such a run before it is saved. Tested end to end with the
  fake harness, which sends no requests, and a local stand-in for a
  cloud API: the run checked the endpoint and journaled its sessions,
  and a session's routing is tested in the proxy's own tests against a
  fake upstream. A real run on 2026-12-07 reviewed with Haiku 5.5 on
  Anthropic's API while Qwen3.8-Flash-Next built on Sushi with fx: 7
  reviews, 25 requests, none refused, about $0.064 (see
  `docs/COMPATIBILITY.md`). No rate limit was met.
- Before its first session a run asks each of its other endpoints
  (ADR 0049) for its models, `GET <url>/models` with its key and the
  `anthropic-version` header Anthropic's API needs there, and stops
  when one is not reached, refuses its key, answers with an error or no
  list, or does not list the model of a role it serves. The error names
  the endpoint and the variable that holds its key, never the key or
  the URL. A plain `http://` endpoint on this machine is asked
  directly, never through the environment's HTTP proxy, which would
  see the key. When a session on an endpoint and the one before it end
  before their harness sends a request, the run asks that endpoint, not
  the local engine, whether to blame the harness. Tested with
  the scripted harness and against a local fake endpoint; the model
  check passed against Anthropic's API on 2026-12-07 (see
  `docs/COMPATIBILITY.md`).
- The engine check, the lease and model swapping cover only the models
  the run's engine serves (ADR 0049): a role on another endpoint plays
  a model the engine neither has to list nor load. The check before the
  first session and after an engine error leave it out, a media or
  heavy job does not unload or reload it, and a swapping run leaves
  the engine's model as it is for that role's session. `tenaz init
  --swap-models` now refuses a run whose role models are all on
  endpoints, as one with a single model on its engine. Tested with the
  scripted harness and fake engines; on 2026-12-07 the checks on
  Sushi, at the start and after an engine error, passed without the
  cloud reviewer's model. A job's unloads and swapping with a role on
  an endpoint are untried on a real engine.
- An error from another endpoint (ADR 0049) reads to recovery as that
  endpoint's, not the engine's. Any error (one not reached, a 5xx, a
  429, out of memory) is rerun with the engine's backoff and retries,
  without waiting for or checking the local engine, and asks no builder
  to move work into a job; one that says the context is too long lowers
  no cap and is rerun as it is, until its retries run out. The log line
  and notice of the rerun name the endpoint, as does the session's own
  line when the endpoint ran out of memory; `engine_retry` records it
  with `cause` `endpoint`; and when its session's retries run out the
  run blocks as `endpoint unavailable: NAME: ...`. Tested with the
  scripted harness only.
- A session whose role is served by another endpoint (ADR 0049) is not
  held back by the run's context cap, does not count toward raising it
  and does not lift it: the cap is what the run's engine holds. The
  largest budget a raised cap aims at counts only the engine's models,
  and `tenaz status` shows no cap for a builder on another endpoint.
  Tested with the scripted harness only.
- No process a run starts after it reads `run.json` inherits an
  endpoint key's variable (ADR 0049): every command Tenaz builds leaves
  the variables out, and an ACP agent, whose launcher can only add
  variables, starts through `/usr/bin/env -u NAME`. The key stays
  in Tenaz's own environment, where a process of the same user may
  still read it. Checked with the fake Pi and a shell-script ACP agent.
  fx started this way in a real run on 2026-12-07, its environment not
  inspected; OpenCode, Qwen Code, dsh and Pi have not been tried.
- Tenaz's HTTP client speaks TLS (rustls), so the engine proxy, the
  engine and media adapters, and the engine probe of `tenaz init`,
  `tenaz doctor` and the setup wizard reach an `https://` URL, the first
  step of reaching a cloud API (ADR 0049). The binary grows by about
  3.4 MB (20.8 to 24.2 MB on macOS arm64). Certificates are checked
  against the system's (the keychain on macOS, the CA bundle on Linux);
  on a Linux system with no CA bundle Tenaz still runs, and refuses
  every `https://` server unless `SSL_CERT_FILE` or `SSL_CERT_DIR` names
  certificates. `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` are honoured as
  before, and now `HTTPS_PROXY` for `https://` URLs; the system's proxy
  settings are not. Tried against Anthropic's API on macOS on
  2026-12-07 (see `docs/COMPATIBILITY.md`); not on Linux.
- `tenaz init --endpoint NAME=URL --endpoint-key NAME=ENV --endpoint-for
  ROLE=NAME` pins a role to an endpoint other than the engine, such as a
  cloud API, and `tenaz status` (`endpoints`, `role_endpoints` in
  `--json`) shows it. Its text output names the role's model by its
  endpoint (`cloud/frontier`). `run.json` keeps the name of the key's
  environment variable, never the key; the variable must hold a key when
  `init` runs, and no error repeats a URL or a malformed flag, either of
  which may carry a key. The role needs its own `--model-for` and
  `--context-window-for`, and `init` refuses the flags with
  `--no-proxy`. `init` also refuses a URL the proxy would not send the
  key to: plain `http://` to another machine, or one with user info, a
  query or a fragment. A key with characters an HTTP header cannot carry
  is found only by `tenaz run`. `init` then gives `tenaz run` as the
  next step and names the variables it reads the keys from. See ADR
  0049.
- The engine proxy sends a session's requests to its role's endpoint
  (ADR 0049): the `/v1` the harness was given becomes the endpoint's own
  path, and an `Authorization` header with the endpoint's key as a
  bearer token replaces what the harness sent, the key read from its
  variable as the run starts. A request sent while no session runs, or
  while one closes, goes to the engine without the key, and no request
  is sent to an endpoint the run was not given. The run refuses to send
  a key over plain `http://` to another machine, or to a URL with user
  info, a query or a fragment; a key sent over plain `http://` to this
  machine never goes through an HTTP proxy. A request whose target is
  not a path (`OPTIONS *`), or climbs out of the endpoint's path with
  `..`, is answered with a 400 and sent nowhere. A request refused for
  its output limit is sent again to the same endpoint, and the word an
  endpoint takes for no reasoning is learned for that endpoint alone.
  Whether the engine reports its cached tokens is read from the engine's
  responses alone. A session's record in `journal.jsonl`, and each of
  its lines in `requests.jsonl`, gain `endpoint` for a role served by
  another endpoint. Such lines carry no engine counters, since the
  engine never saw those requests. `tenaz status`'s engine line and
  prompt cache share, and a session's `engine` summary in
  `journal.jsonl`, count the engine's requests alone. Tested against a
  fake second upstream only.
- The engine proxy sends a request again, once, with the output limit
  the engine says fits, when Sushi refuses it because the prompt and
  the output limit together do not fit its memory ("max_tokens 13186
  fits (asked 16384)") and that limit is at least a quarter of the one
  asked (4,096 tokens at the default 16,384). The session goes on
  instead of ending on the error. Each time is logged and, with fx or
  another ACP agent, journaled as an `output-limit-lowered` watchdog
  event of the session. In the Last Delivery run of 2026-11-18, 6 of
  the 7 such refusals named a limit this large, and replies there are
  seldom long (p99 5,678 tokens, p99.9 9,378). A reply longer than the
  lowered limit is cut there, as at any output limit, and the request's
  journaled `max_tokens` is the lowered one. Such a session, with fx or
  another ACP agent, does not raise the context budget to its peak or
  count toward a raise, and starts that count again: the engine said the
  full limit did not fit there. See ADRs 0046 and 0047.
- A task accepted on `verify` alone because neither review gave a
  verdict says so: its `task` record in `journal.jsonl` gets an
  `unreviewed` field with how each review ended, `run.json` keeps it
  under `unreviewed` for the rest of the run, and the final
  reviewer's briefing lists these tasks in a `Tasks accepted unreviewed`
  section, to judge them as a task reviewer would. The log line names
  the task as accepted unreviewed, with why. Tested with the scripted
  harness.
- Engine timings for Splash, read from its own `splash_*` counters on
  `/metrics`: the `Engine:` line of `tenaz status` has its TTFT median
  and decode rate, as with Sushi and mlx-serve, and `requests.jsonl` its
  TTFT, prefill and decode time and drafted and accepted tokens. Before,
  every Splash request had `"engine":null`. A Splash reply's counters
  match it when one request ended, with one first token, the harness's
  output tokens and its prompt tokens less the cached ones; Splash's own
  prompt count is not compared, as Splash counts a request's prompt when
  it starts, so the next request's prompt can land in a reply's change
  before its counters are read. The `engine` object of Splash's lines in
  `requests.jsonl` gains `ttft_requests` and `uncached_tokens`. Used
  on Splash 1.8.0 in the Pocket Roads run of 2026-12-09 and its two
  reopens: all 1,673 of its lines in `requests.jsonl` have timings.

### Changed

- A final review that does not complete the run, and follows no task
  done since the final review before, ends it `COMPLETE_WITH_GAPS` even
  with cycles left (ADR 0053), so extra cycles cannot run on a gap
  nothing closes. The log names the tasks it added, still `todo` for
  `--reopen`; the journal's `final-review` record says `stalled: true`,
  and `run.json` gains `done_at_final_review`. This changes runs with
  `maxFinalCycles` 3 or more: a review that asks for changes and adds
  no task, or accepts a product that fails `verify --all` or leaves a
  requirement uncovered and adds no task, used to be retried until the
  cycles ran out, and is now retried once; a review after such a retry
  that adds tasks now ends the run with them `todo` instead of sending
  them to the loop. With the default two cycles nothing changes. A
  review that leaves no verdict is retried as before. Tested with the
  scripted harness; not yet on a real run.
- A plain `&` job started without a terminal from inside the project
  during an agent session or `verify`, by a shell that has since
  exited, is now stopped afterwards (ADR 0051), as a `nohup setsid ...`
  daemon already was. A job of a shell that still runs, or one with a
  terminal, is still left alone. Tested with a real orphaned `sleep` on
  macOS (see Fixed).
- A session the engine held well past (over 1.25 times) a lowered
  context budget, with no engine error, now raises the budget to its
  peak, not to 0.8 of it. Before, each session stopped at 1.3 times the
  budget raised the budget only a few per cent: in the Last Delivery r2
  run it took 16 stopped sessions to climb from 28,665 to 59,276 tokens
  while the engine held 79,086. Now each raises it by 30 %, and that
  climb takes three. If the engine then overflows, that counts as a
  failed raise. See ADR 0043.
- A builder or bootstrap session that still writes files at its turn
  stop (60 turns by default) runs on: it is told so once (a
  `steer:turns-past-stop` event), stopped once `turnWriteWindow` (5)
  turns pass without a write, and stopped at `turnCeiling` times its
  budget (2.0, so 80 turns) whatever it does. A write is a write tool
  call that succeeds on a project file outside `.tenaz/`. Reviewers and
  planners keep the plain stop, and the stop reason is unchanged. In
  four long fx runs 102 of the 125 builders stopped at 60 turns had
  written a file in their last 5 turns; the 82 next sessions that ended
  on their own took a median 39.5 turns. `--set turnWriteWindow=0`
  restores the plain stop. See ADR 0044.
- The bootstrap, replan and split planners are told the builder's turn
  budget next to its context budget, and size cards to fit both: the
  briefing section is now "Builder budget". In four runs 216 builder
  sessions were stopped at their turn budget, the most common stop,
  while the planners sized cards by context alone.
- A session that continues stopped work (after a context or turn stop,
  or a refused request or image) is told what the sessions before it on
  the same work did, under "What the earlier sessions on this work did":
  the files their write tools wrote without an error, the last `verify`
  or test command with the last lines of its result (marked when files
  were written after it), and the last words. The command is read as the
  idle rule reads it: quoted text, comments and heredoc bodies do not
  count. It is built from the sessions' events, so it is the same for
  every harness, and clipped to at most 2 KB. A session resumed after a
  pause gets the note alone, as before. See ADR 0045. Replayed over the
  43 builder continuations of a Last Delivery run (fx, 2026-11-18), one
  stopped session at a time, it came to 0.4 to 1.3 KB, with a last check
  in 36; one stopped session had done nothing and gave none. Not yet
  run live.
- The protocol tells sessions that a check starting Chrome or Chromium
  passes it `--use-mock-keychain`. Without it, each headless Chrome a
  check started could open a macOS keychain dialog: in the Hy4 Pocket
  Roads run of 2026-11-26 (fx 0.0.18, sandbox on), `verify` started
  Chrome for every browser check and the user saw "No se encuentra un
  llavero para guardar Chrome" (no keychain found) many times, as in
  earlier sandboxed fx runs. Not yet used in a run.
- A run started with 0.9.0 or earlier gets the new protocol and prompts
  (cards sized to the builder's turns as well as its context, Chrome
  started with `--use-mock-keychain`, the run's own `verify` time
  limit, `od -c` instead of `cat -v`) when `--refresh-templates` is
  added to the `tenaz run` that continues it (with `--resume` for a
  blocked run, `--reopen` for one that ended with gaps). Without it,
  what Tenaz enforces still applies, but the run's prompts do not state
  it, its checks are not told about `--use-mock-keychain`, and its
  protocol still gives `verify` 120 seconds.

### Fixed

- After `verify`, a heavy job or an agent session, Tenaz also stops what
  was left running in a process group whose leader is gone, not only
  what leads a group of its own (ADR 0051). Pi's bash tool runs each
  command in a session of its own; in the Pocket Roads run of
  2026-12-09 checks run there left 11 headless Chrome processes, which
  held the user's default Chrome profile until killed by hand. Rules
  otherwise as before (born in the window, adopted, no terminal, from
  the project), and never in Tenaz's own group. Tested with a real
  orphaned `sleep` from `verify` and from a test harness's session on
  macOS; not yet in CI on Linux nor in a real run with Pi and Chrome.
- A role at `off` works on an engine that names "no reasoning"
  differently from the harness. Pi sends what its thinking map gives
  for `off`, and a map written for Sushi says `off`, which Splash 1.7.6
  refuses ("invalid reasoning_effort"); Splash wants `none`. The engine
  proxy now sends such a refused request once more with the other word
  (`off` for `none`, `none` for `off`), and uses the word the engine
  took for the rest of the run, so the harness never sees the refusal.
  See ADR 0048. Tested with a fake engine; not yet on a real run.
- The working protocol names the run's own `verify` time limit
  (`verifyTimeoutSec`) instead of a fixed 120 seconds, so a run pinned
  with `--set verifyTimeoutSec=240` no longer tells the model to keep
  its checks under 120 seconds. The protocol now says a brief can only
  shorten the limit, as Tenaz always stopped `verify` at it.
- After the harness crashes on output that is not valid UTF-8 from
  `cat -v`, `cat -e` or `cat -t` (alone or combined, as in `cat -et`),
  the next briefing says to use `od -c` or `grep -n` instead of those
  flags, where it used to say only not to cut output by bytes. The
  protocol says it too. On macOS, in a UTF-8 locale, these flags print
  dashes, curly quotes and arrows as invalid UTF-8. Tested with the
  fake harness only.
- A review retried after one that left no verdict is told why that one
  ended (for example the tool call its harness crashed on), in a new
  `Earlier review` section of its briefing. The retry used to get the
  same briefing, and could repeat the call that ended the first.
  Tested with the scripted harness.
- Sushi's refusal of a request whose prompt and output limit do not fit
  its memory ("max_tokens 13186 fits (asked 16384); maximum context:
  99840 tokens"), when it is passed on to the harness (see Added), now
  lowers the context budget, as its refusal of a prompt too large does,
  to the most it can hold less the output limit asked (83,456 tokens
  here). Before, its lower-case `maximum context` was missed and the
  refusal taken for memory run out: the same session was rerun after a
  wait at the same budget, and, with jobs on, a builder rerun was told
  to declare heavy work as a job. In the Last Delivery run of 2026-11-18
  none of 7 such refusals, in 6 builder sessions, was read.

### Security

- serde_json goes from 1.0.154 to 1.0.157 for RUSTSEC-2026-0649:
  deserializing a `RawValue` from a map skipped JSON validation. Tenaz's
  own code does not use `RawValue`; the ACP schema crate does, for
  extension methods and notifications an agent sends.

## [0.9.0] - 2026-11-25

### Added

- `tenaz init --thinking-for ROLE=LEVEL` (repeatable, one role each)
  gives a role its own thinking level, for example `high` for the
  reviewers and `low` for the builders; `--thinking` stays the level of
  every other role. An unknown role or level is refused. The levels are
  pinned in `run.json` as `config.roleThinking`; each session's agent
  (Pi, fx, dsh, a generic ACP agent) is configured with its role's
  level, and the engine proxy asks for that level's effort when the
  agent sends none. After a reply cut at the output limit, the next
  session of that role steps down from the role's own level (`low` and
  below have no lower step). `tenaz status` adds a `Role thinking:`
  line, and `status --json` adds `thinking` and `role_thinking`. See
  ADR 0042. In a run of 2026-11-25 (Inkling 2 Mini on Splash 1.7.3,
  Pi 1.6.0) with builders at `low` and bootstrap, reviewer, replan and
  final reviewer at `high`, the reviewers sent tasks back five times for
  real faults (an enemy whose position became NaN, a HUD check that
  passed with no HUD drawn), and the run ended COMPLETE after
  4 h 26 min, 46 sessions and 13 of 13 tasks, its final review accepted
  at the first pass. Two runs of the same setup on an earlier build,
  with every role at `low`, sent tasks back 0 and 2 times and ended
  COMPLETE_WITH_GAPS after 46 and 53 minutes. The build changed too,
  and the two runs at `low` varied widely, so one run does not show that
  the levels made the difference.
- `--set maxOutputTokens=N` sets the most tokens one reply may have,
  reasoning included, for every role and harness: fx, OpenCode, dsh, Pi
  (every model of the run) and the generic agent are configured with it,
  and the engine proxy puts it into requests that name no limit, which is
  how Qwen Code gets it. Unset, a run is configured as before: 16,384, and
  Pi keeps a `maxTokens` of your own `models.json`. A reasoning model
  whose design reasoning ran past 16,384 tokens, cut and thrown away, can
  now finish it. See ADR 0041.
- A pinned `maxOutputTokens` must leave room for a prompt in each role's
  window. `init` and `run` refuse one that, with `harnessReserveTokens`,
  fills a role's window, and warn when a session at its context budget
  would leave less than the limit for a reply, giving the
  `contextBudget` or the limit that keeps the room (only the
  `contextBudget` when it fills the window by itself). Before each session
  the prompt must also fit what the limit leaves of the window, or the
  run blocks with `prompt too large:` and says to lower the limit when
  that is enough. See ADR 0041.
- When an agent session ends (any role, any harness, settled, aborted or
  failed), Tenaz stops what it left running detached (`setsid`) from
  inside the project, with the rules it already used after `verify`. A
  reviewer in a run of 2026-11-19 left nine `vite preview` servers on
  ports 4173 and up, alive hours later. What Tenaz's own engine commands
  started is kept. A daemon you start from inside the project while a
  run goes (`code .`, a new tmux server, `nohup setsid ...`) is stopped
  too: start it from elsewhere. See ADR 0039.
- A session that removes the run's private folder is named in the
  journal (`private-removed`, with its label) and in `orchestrator.log`,
  and Tenaz writes its prompt file there again. A run whose lock file
  was removed takes the lock again when the session ends, or stops when
  another `tenaz run` took it before then. Before, nothing said so, and
  a second run could start at any time after. See ADR 0038.

### Changed

- A run keeps its private folder (the run log, the sessions' prompts and
  logs, Pi's sessions, the engine requests, the memory samples, the run
  lock and each harness's `HOME`) in the git directory, `.git/tenaz/` or
  the worktree's `.git/worktrees/<name>/tenaz/`, out of reach of the
  commands that clean the project. It was `.tenaz/private/`: in a run of
  2026-11-23 two sessions removed it, and the records of half the run were
  lost. `.tenaz/private/` stays as the agent's scratch folder (temporary
  files, media outputs, job logs). `tenaz status` names the folder and
  `tenaz status --json` adds `private_dir`; read the run log from there.
  `tenaz run` moves the folder of a run started by an earlier version out
  of `.tenaz/private/` before it resumes it, leaving `jobs/` and `media/`
  there; on another file system it is left where it is. `init` in a
  checkout that held a run sets the earlier run's folder aside as
  `tenaz-before-<seconds>-<pid>`. See ADR 0040.
- A harness that exits before it sends the engine anything, in a session
  and in its rerun, while the engine serves, now blocks the run at once
  with `harness failed:` and the harness's stderr. Before, it was counted
  as an engine error: the run waited through `engineRetries` (45 minutes
  by default) and blocked with `engine unavailable`. See ADR 0037.

### Fixed

- Each harness's own files in the run's private folder (Pi's agent
  directory, fx's `mcp.json`, and the links to the pinned skills of fx,
  OpenCode and Qwen Code, besides the settings already written per
  session) are written again before every session. A shell command that
  removed `.tenaz/private` left every later Pi session exiting at once
  with `Model "<provider>/<id>" not found`.
- With dsh, the thinking level `max` asks for dsh's `xhigh`, as `high`
  and `xhigh` do. It asked for `medium`, below `high`.

### Security

- url goes from 2.5.8 to 2.5.9 for RUSTSEC-2026-0592: `Url::origin()`
  overflows the stack on nested `blob:` URLs. Tenaz, reqwest and
  tower-http do not call it; rmcp's HTTP client does on redirects, but
  only Tenaz's tests use that client.

## [0.8.0] - 2026-11-19

### Added

- `turnAbort` (1.5 by default) sets where a session is stopped, as a
  multiple of its turn budget, like `contextAbort` does for the context
  budget. It was fixed at 1.5. `turnBudget` (40), a card's
  `budget: {turns: N}` and the fixed budgets of reviewers (25) and the
  final review (60) are now documented. See ADR 0036.

### Changed

- The Tenaz skill now has the delegating agent prepare the brief and full
  bootstrap, sized to the local builder model's context budget. The runner
  validates those files before building, using its existing path that skips
  valid bootstrap steps. Local bootstrap remains available.
- A `verify` record in `journal.jsonl` now says whether the attempt passed
  (`attempt_ok`) and, when it failed, why (`failure`), as its next builder
  is told. Before, an attempt that failed on what `verify` does not report
  (the working tree, fewer checks of other tasks) showed `all_ok` and
  `task_ok` true and no reason. The existing fields are unchanged.
- The error for a card that amends a check no conflict that stands names
  now says what to do: remove that `amends`, since only a builder
  declares a conflict and a later replan may then amend the check. The
  replan prompt says so too. Before, a replan that was told this error
  tried to write the conflict file itself, and Tenaz reverted it.
- `verify` must leave the working tree as it found it: an attempt, or a
  bootstrap, after which Tenaz's own `verify` run changed files that git
  tracks or does not ignore fails, naming them (ADR 0035). Before, a check
  that rewrote a tracked screenshot dirtied every session, was committed
  again and again, and put other tasks' screenshots in each reviewer's
  images. A run already started with such checks fails its next attempt
  until a builder moves their output under a folder `.gitignore` lists
  and untracks what was committed (`git rm --cached`).
- A builder that leaves `.tenaz/conflicts/<TASK>.md` on an attempt that
  passes `verify` is told before its session ends that the file does not
  stand, and the reviewer is told too; its removal when the task is done
  is logged (ADR 0034). Before, it was removed in silence, and in a run
  the reviewer accepted a task believing its conflict stood. A conflict
  is read only when the attempt's checks fail, not when it fails only
  because `verify` changed the working tree.
- fx, OpenCode and Qwen Code now get the user's Playwright and npm caches,
  as dsh does, since `verify` runs with the user's own `HOME`. Before, a
  Playwright check failed for the agent and passed for Tenaz, and in a
  run with fx, 42 of 46 sessions ran `verify` with `HOME` set by hand.
  OpenCode now follows a user's own `npm_config_cache`, not always
  `~/.npm`.
- A split or replan that leaves cards Tenaz would throw away is told the
  errors before it ends, and gets one more turn to fix them (ADR 0033).
  Cards still wrong after that are thrown away, as before.
- A replan is now told why the last replan was rejected: its briefing
  lists the errors under "Why the last replan was rejected", until a
  replan is accepted. Before, it saw at most a bare `replan-rejected`
  line. In a run with Qwen3.8-Flash-Next, replans wrote the same rejected
  card four times and the run ended BLOCKED.
- A run started with 0.7.0 or earlier gets the new protocol and prompts
  with `tenaz run --resume --refresh-templates` (or `--refresh-templates`
  for a run that is not blocked); without it, the new checks still apply
  but the run's prompts do not explain them.

### Fixed

- After a reply cut at the output limit, the lower reasoning effort goes
  to the next session of the same role (for a builder, the next builder,
  even on another task), not to whatever session runs next. When the cut
  builder's attempt passed `verify`, its review took the lower effort and
  the next builder ran at the configured one: in the Hardball 3D
  improvements run that builder was cut again, and the task ran out of
  attempts. `lower_effort` in `run.json` now means that some role's next
  session is lowered; `lower_effort_roles` names the roles.
- After `verify`, Tenaz no longer stops a process above itself as if
  `verify` had left it behind. A supervisor that started Tenaz detached,
  from the project, just before Tenaz ran its first `verify` was
  stopped, and Tenaz with it, with no exit code: in a run resumed
  straight into a review, both vanished.

## [0.7.0] - 2026-11-11

### Added

- `--mcp name=url`, at `init` and `run`, offers the agent an MCP server of
  your own over HTTP, such as Blender Lab's server for a running Blender
  (ADR 0032). It is pinned in `run.json` as `launch.mcpServers`; `run
  --no-mcp` drops the pinned ones. fx, OpenCode, Qwen Code and `--harness
  acp` get them; `init` and `run` refuse them with Pi or dsh.

### Changed

- After `verify` or a heavy job ends, Tenaz also stops the processes it
  left running in a session of their own (Node's `detached: true`,
  `setsid`), which killing its process group missed. Such a process was
  born while it ran, leads a process group of its own, has no terminal,
  runs as the same user, is not `git`, works inside the project, and was
  adopted by `launchd`, `init` or `systemd --user` or has a parent still
  in the command's group (ADR 0031; see its known gap in
  `docs/COMPATIBILITY.md`). In a raycaster run, a check's detached `npx
  vite preview` built up 175 servers, about 2.5 GB, until the engine ran
  out of memory.
- `--harness dsh` turns off dsh's own automatic compaction, so a session
  ends at Tenaz's context budget instead of summarizing its history once
  dsh's count reaches about 49k tokens of a 131k window. That count
  includes reasoning the proxy does not send (ADR 0030). In a 7-hour
  raycaster run with 0.6.0, 18 summaries and the requests after them
  took about 51 minutes.
- If dsh still asks to summarize its conversation (the setting above did
  not apply), the engine proxy refuses the request, as it does Qwen
  Code's, and the session ends there as one out of context instead of
  the summary counting as a turn. In the 0.6.0 raycaster run seven
  summaries counted toward one session's 40-turn limit, which stopped it
  at "60/40" with 53 real turns and its checks passing.
- `--harness dsh` gives dsh the user's Playwright and npm caches
  (`PLAYWRIGHT_BROWSERS_PATH`, `npm_config_cache`), so browsers and
  packages it installs are where `verify`, which runs with the user's
  own `HOME`, finds them. The protocol now says that `verify` runs with
  that `HOME`. In the 0.6.0 raycaster run a browser installed into
  dsh's `HOME` failed the first task's first `verify`, and `npm install`
  ran from an empty cache (354 s).
- The protocol no longer tells sessions to use `timeout 120 <command>`,
  which macOS does not have: most sessions of a macOS run lost a turn to
  "command not found". It now says to set the shell tool's own time limit,
  and to time out a program a check starts in the check's own language.
- The orchestrator's message after it stops a long tool call no longer
  suggests `timeout 60 <command>`; it says to run the call again with
  the shell tool's own time limit.
- A check tests its requirement in the state the spec describes: one
  about the first screen is checked before any user action. The
  protocol, which every role reads, now says so. A check that changes
  such a state first is MAJOR for the reviewer; when a card asks for
  one, the builder follows the spec. In two runs a check of a game's
  first frame opened a door first, and only the final review caught it.

### Security

- rmcp, the MCP library behind the media server, goes from 3.5.1 to 3.9.0
  for RUSTSEC-2026-0461: an unbounded tool cache in its HTTP server, which
  only this machine can reach (the server listens on 127.0.0.1). The
  upgrade also clears RUSTSEC-2026-0457 (the OAuth client) and
  RUSTSEC-2026-0462 (the HTTP client), which Tenaz does not ship; only its
  tests use the client.

## [0.6.0] - 2026-11-08

### Added

- `--harness acp` drives any other ACP agent: `--acp-bin` names the
  command and `tenaz run --acp-args` its arguments. Before each session
  Tenaz writes `.tenaz/private/acp-session.json` (the proxy's URL, the
  session's model and limits, the reasoning effort, the media MCP
  servers) and names it in `TENAZ_AGENT_SESSION`, so a script can
  configure the agent. Use it instead of pointing `--fx-bin` at such a
  script. The agent keeps the user's `HOME`.

- `--harness dsh` drives DeepSeek Harness over ACP (`dsh --profile acp`,
  `--dsh-bin` names it), with `HOME` and `DSH_HOME` of its own under
  `.tenaz/private/dsh-home` and a patch Tenaz writes for each session's
  model that points it at the engine proxy. Two runs finished with
  Qwen3.8-Flash-Next on Sushi, the longer one a 19-hour game brief. It
  does not ask before tool calls (see
  [Known gaps](docs/COMPATIBILITY.md#known-gaps)).

### Changed

- The engine proxy now keeps the reasoning of earlier assistant messages
  until it passes `pastReasoningTokens` (8192), then removes all but the
  newest one's in one step, instead of removing it every turn. Removing
  it every turn broke the engine's prefix cache on each request: in a
  replay of the 2026-11-08 raycaster run the cache rises from 85% to 90%
  and the extra prefill falls from 31 to 10 minutes, for up to 8k more
  tokens in the window. `--set pastReasoningTokens=0` brings back the
  old behaviour. See ADR 0028.
- The idle rule counts a shell command that names a file not read or
  named before as a read, as it counts a read tool's, and so a tool such
  as Pi's `grep` or `ls` whose `path` is new. A builder that
  read the checks with `sed -n` and `grep` and ran probe scripts was
  stopped as idle four times in the 2026-11-08 raycaster run, two of
  them T019's attempts. Reading the same files again through the shell,
  or running the same probe again, still counts as idle. See ADR 0029.

### Fixed

- An ACP agent's message text that arrives after its model request has
  ended is kept (a `late_text` event in the journal) instead of dropped.
  DeepSeek Harness sends its answer so: the preflight's tool probe failed
  with `tools=false` though the model ran the tool and answered, and a
  review answer would have been lost the same way.

## [0.5.0] - 2026-11-07

### Added

- `--harness opencode` and `--harness qwen` drive OpenCode and Qwen Code
  over ACP, as fx is (`--opencode-bin` and `--qwen-bin` name their
  executables). Each runs in a `HOME` of its own under `.tenaz/private/`
  with a configuration Tenaz writes for each session's model: the engine
  proxy, the model's window, asking before every edit and command, and
  the media MCP server; the pinned skills are linked into that `HOME`.
  Qwen Code's memory and chat recording are off, and the context files
  it reads from its `HOME` are removed before each session. Neither
  agent takes a steering message.
  `tenaz doctor` and the setup wizard find both on `PATH`. See ADR 0019.
- A `generate_3d` media tool: `--meshes <base URL> --mesh-model <model>`
  (at `init` or `run`, pinned in `run.json` as `launch.meshesUrl` and
  `launch.meshModel`) let the agent turn a PNG or JPEG inside the project
  into a GLB inside the project through mlx-serve's
  `POST /v1/3d/generations` (Idol, TRELLIS.2). Each call takes the lease
  like an image and is limited by `--media-timeout`. `tenaz doctor` has an
  optional `3d` line that offers a 3D model an engine lists. See ADR 0020.

### Changed

- The engine proxy now forwards only the last assistant message's
  reasoning: a harness that sends all of it back filled the window with
  the model's earlier reasoning. `--set
  keepPastReasoning=true` sends it all. See ADR 0023.
- When an ACP agent reports an edit as a diff, Tenaz records the edited
  file's path as the call's result, not the agent's raw output. Qwen Code
  sends the whole file before and after each edit in the diff, so every edit to
  a large file raised a false big-output steer.
- With `--harness qwen`, the engine proxy refuses Qwen Code's own request
  to summarize its conversation, and Tenaz ends the session there as one
  out of context; a fresh session continues. Before, each summary took
  minutes, showed as an empty reply, and the session was stopped right
  after it anyway. See ADR 0022.
- A reviewer stopped (for example at its turn budget) after writing its
  review now says so in the log, as in
  `turn budget exceeded (38/25) after writing its review; its verdict (CHANGES) is used`.
  Before, it read only as a failed session, though its verdict was taken.

### Fixed

- A session the engine held past a lowered context budget, with no
  engine error, now raises the budget at once to the headroom share of its
  peak (0.8 by default, the share a lowering uses), and
  lifts a ceiling under that. Before, sessions that needed more than the
  cap were cut one after another while Tenaz waited for a raise, and a
  run could block. See ADR 0026.
- A request the engine refuses for what is in it (400, 413, 415 or 422,
  other than an image, a prompt too long or the engine's memory) is no
  longer retried as it was. A fresh session continues the work with a
  note that quotes the refusal and says to read that input another way;
  the journal records it as `refused-continuation`. Before, Tenaz
  retried the same session six times with growing waits and then
  blocked the run as "engine unavailable"; it still does once the
  session's continuations are spent (ADR 0025).
- A video file an agent reads reaches the engine as a note saying to
  read it as frames. Before, Qwen Code sent the whole file, Sushi
  refused each request, and the run blocked as "engine unavailable"
  (ADR 0024).
- `tenaz run --resume` on a run blocked with no task ready gets one
  more replan. Before, the run had already used its one replan for
  that, so it blocked again at once, and only an edit of
  `.tenaz/run.json` let it go on.
- A replan that sets a blocked task back to `todo` while no card still to
  build amends a check of its conflict gets one more prompt before it
  ends, once per session, saying that Tenaz will block the task again.
  It may then add the `amends` or route around the task. Before, Tenaz set
  the task back to `blocked` when the replan ended and said nothing, and
  the run found no task ready and started another replan, or blocked.
  The log says when Tenaz asks and when it blocks the task again (ADR
  0018).
- The watchdog sees Qwen Code's reads and writes (`ReadFile`,
  `WriteFile`, `Edit`), so it no longer stops a Qwen Code session that is
  reading new files as idle, and the journal counts its writes. For an
  ACP agent (fx, OpenCode, Qwen Code) it now goes by the tool call's
  `kind` first (`read` or `edit`) and by the name only when the kind says
  nothing about files. See ADR 0021.
- After a `generate_3d` or `--images` job, Tenaz frees the media model
  through the server's `POST /v1/unload-model`, as for ComfyUI. mlx-serve
  keeps a 3D or image model loaded after its job; in the first real 3D run
  TRELLIS.2 stayed resident for hours next to the LLM and the Mac swapped.
  This is done also when the server is the LLM's own. A server without
  that route is left as it is. A failed media unload is journaled
  (`media:<engine> failed unload: …`) and no longer fails the job, which has
  already written its file.
- An ACP agent's tool call is reported with the input it runs with.
  OpenCode and Qwen Code announce a call before its input is complete
  (`bash` with only its folder, a read with no file) and send the input
  once it runs; Tenaz took the first version, so different calls looked
  the same and the loop check stopped sessions that were working. A
  pending call is now reported when it is about to run: at its permission
  request, when it starts, or when it ends. `toolMinutes` counts from
  then, so a call the agent sends neither a permission request nor
  `in_progress` for is not timed. A context stop held for a reply's tool
  calls now also waits for a call that starts after another one ended.
  A permission request names the call as its start does, not by the
  title the agent shows people.
- A replan that routes a blocked task's work through a card that amends
  its conflict's checks may set the blocked task back to `todo`, depending
  on that card, instead of dropping it. Tenaz used to reject that backlog
  ("amends `T001.runs`, which no file in .tenaz/conflicts/ names") and end
  the run BLOCKED. The reopened task starts with no attempts and is not
  built while a card that amends its checks is still to build. A status a
  planner may not set is now put right before its cards are judged. See
  ADR 0018.

## [0.4.0] - 2026-11-02

### Added

- `--model-for` works with `--harness pi`: each session's Pi is launched
  with its role's model, and the run's `models.json` lists every model of
  the map, keeping the settings your `~/.pi/agent/models.json` has for
  each. A role's model without `--context-window-for` takes the window
  that file lists for it, and its inputs unless `--vision` is given.
  `--swap-models` works with Pi too. See ADR 0011.
- `tenaz init --swap-models` keeps one model of a `--model-for` map
  loaded at a time, for models that do not fit in memory together: before
  each session Tenaz unloads the others and loads that session's model,
  so each review costs two loads. At every `tenaz run` start it loads
  each model once, alone, and stops the run if one will not load. Needs
  `--engine load-api` (Sushi, mlx-serve). `tenaz run --swap-models` and
  `--no-swap-models` change it; it is kept as `launch.swapModels` in
  `run.json`, `status --json` has `swap_models`, and `tenaz status` says
  the models are loaded one at a time. When swapping, the
  journal's `lease` records name the model of each `load` and `unload`,
  and record a model the engine dropped by itself as `evicted`. See ADR
  0015.

### Changed

- With fx, an engine error that came with an error status now starts
  with that status, as Pi's errors do, then the engine's message:
  `503: <message>`, or `500` alone when there is no message. The message
  of an SSE body is that of its first `error` chunk. Pi puts the raw body
  after the status instead. It shows in the session's `provider-error`
  watchdog event and `image_refusal`, the journal's `image-continuation`
  `refusal`, the image continuation note and `tenaz watch`.
- The agent skill no longer offers to pipe the install script into `sh`:
  it gives Homebrew, a release archive with its checksum and attestation,
  or `cargo install`, and points to the README for the rest. skills.sh's
  Snyk audit flagged the script's URL as an unverifiable dependency.
- The journal's `lease` records end with `ready` whenever the lease loads
  the LLMs back: also at the start of a run, after an engine error, and
  after a failed reload or unload, not only after a media or heavy job.
- A context budget held at the ceiling a failed raise set, for twice the
  sessions a raise waits for then (8 to 32 with the default
  `capacityRecoverSessions`), is raised past it, halfway to the largest
  configured budget, and the log says so; an overflow sets the ceiling
  again. The ceiling used to last the whole run: in the Digger below the
  Mine run of 2026-10-30 it was set at 58419 while memory was short, and
  the budget stayed there for hours after the pressure was gone, with
  sessions reaching 77257 tokens unharmed. See ADR 0014.

### Fixed

- When the engine cannot take the preflight's requests, `tenaz run` now
  stops with the engine's error and says it is the engine's. It used to
  report no reasoning, no cached prefix and a failed tool call, and advise
  another model. This covers an engine out of memory (mlx-serve answers
  503), one that answers 502, 503 or 504, and one not reached.
  `--allow-weak-engine` does not accept such a preflight, so the next run
  measures it again. For an engine out of memory it says to free memory
  or reload the model, as the run's retries do. Other engine errors, such
  as a refused image or a 400 or 500 not about memory, are still left to
  the checks and the flag. `run.json`'s `preflight` keeps the engine's
  errors in `engine_errors`. The log and `tenaz status` show such a
  preflight as not judged, with the count of errors, instead of its
  checks, and the log names the first error. A failed preflight points
  to `.tenaz/private/preflight.fx-acp.log` only with fx: Pi keeps no log
  of it. See ADR 0016.
- The preflight line of the log and of `tenaz status` shows the image
  check (`vision=true` or `vision=false`) for a vision model. A preflight
  that failed only on the image used to read like a pass.
- The log's preflight line shows `(accepted weak)` when
  `--allow-weak-engine` runs past a failed preflight, as `tenaz status`
  does. The log used to be written before the run took the flag into
  account.
- The preflight line of the log and of `tenaz status` starts with
  `settled=false` when the preflight's session did not finish. Such a
  preflight fails, but its line used to read like a pass.
- The engine proxy ends a streamed event at a blank line written with
  `\r\n\r\n` or `\n\r\n`, as well as `\n\n`. With an engine that framed
  its events that way, the proxy used to report an error inside the
  stream only when the stream ended. When the request offered a tool to
  repair, the whole reply reached the harness only then, not repaired,
  and when its first event held arguments of a call to that tool, the
  rest of the reply was dropped.

## [0.3.0] - 2026-10-31

### Added

- Before a session opens, Tenaz estimates its first request: the prompt
  at 3 bytes per token, plus `harnessReserveTokens` (default 8192) for the
  harness's own prompt and tools. Over the budget of the role's model,
  the run blocks with a reason that starts `prompt too large:`, names the
  role, the task if any, the model and its window, and says what to
  change; no session runs. A card's own token budget and the engine's
  capacity cap do not count here. Over the Digger 3D run of 2026-10-29
  the estimate was 2.2k to 4.5k tokens high, never low. See ADR 0012.
- `diffShare` (default 0.25) sizes the diff a reviewer is shown by its
  own model's context budget, under the engine's capacity cap when there
  is one, counted at 3 bytes per token, with `diffLimitBytes` (40000)
  still the most. A reviewer on a 65536 window at `contextBudget` 0.65
  gets about 32 KB; one on 131072 gets 40 KB, as before. In the Digger 3D
  run of 2026-10-29 the reviewer's first request was 30245 of its 42598
  tokens before it read a file, half of it the diff. A run.json without
  `diffShare` loads with the default. See ADR 0012.
- `tenaz init --model-for ROLE=ID` gives a role another model than
  `--model`, for example a reviewer of another model family, served by the
  same engine. It is repeatable, one role each, and
  `--context-window-for ROLE=N` sets that model's window (default: the
  run's). The map is kept in `run.json` under `config.roleModels`;
  `tenaz status` names the roles it covers and gives the builder's context
  budget, and `status --json` has `role_models`. An unknown or repeated
  role, the run's own model, and a window for a role with no model of its
  own are refused, and so are one model given different windows for two
  roles and a map with `--harness pi`.

  fx is launched with each session's model, and the session's context
  budget is the `contextBudget` share of that model's window; the
  session's journal record has `model`. Planners size cards for the
  builder's model. After the engine runs out of memory, the lowered budget
  is raised toward the largest model's budget. See ADR 0011.
- With `--model-for`, every model of the run must be loaded before the
  first session. Tenaz loads those that are not, as it does the run's
  model, and `tenaz run` stops and names any it could not load. Around an
  image job or a heavy job the lease frees every model and loads them all
  back; a generic engine's stop and start commands run once for all of
  them. A generic engine that serves only some of the run's models is not
  started a second time: `tenaz run` stops and names the others.
- A builder whose task needs work too heavy for a session (a render, a
  long build) writes `.tenaz/jobs/<TASK>.json` with the command, its time
  limit and why, and stops. Tenaz runs the command between sessions of the
  same attempt, with the engine's request gate closed and the LLM unloaded
  where the engine can, for at most `jobMinutes` (60); a fresh session
  then gets its exit code, duration and the end of its log, in
  `.tenaz/private/jobs/`. The job does not cost an attempt. An attempt
  may have `jobsPerAttempt` (3) job files; one past them is removed unread
  and the attempt is judged. The journal gets `job-started` and
  `job-finished` records. A file that is not valid runs nothing and the
  next session is told why. A stop during the job pauses the run, and on
  resume the job runs again before any session; a report no session has
  read yet is kept in `run.json` across a pause. A crash costs the
  attempt: the job file it left is removed unrun. After a job the LLM
  serves again before the next session; one that does not come back
  blocks the run as "engine unavailable". `jobMinutes=0` turns jobs off:
  a job file is removed unread and the attempt is judged. In the Lotion
  Pump run a 25-minute Blender render next to the model's engine failed
  for memory, and so did the engine; the operator had to run it with the
  run blocked. See ADR 0010.
- A builder session rerun after the engine ran out of memory is told why
  and asked not to leave heavy work running in the background, but to
  declare it as a job. Other roles, other engine errors and runs with
  `jobMinutes=0` get no such note. See ADR 0010.
- A builder whose task cannot pass without changing a check of a done task
  writes `.tenaz/conflicts/<TASK>.md` naming those checks and stops. Tenaz
  blocks the task at once, without more attempts or a split, journals a
  `conflict` record, and starts a replan that is shown the conflict. The
  replan may add a card with `amends: [<check IDs>]`, naming only checks a
  conflict names; its builder may change those checks and no others, and
  its reviewer judges each change against the spec. A conflict with the
  task's own checks, or with a task that is not done, does not stand: the
  attempt fails as before and the next builder is told why. A builder that
  declared a conflict is not asked for a passing check, and a conflict
  belongs to the attempt that declares it: the file is removed when an
  attempt starts. In the Lotion
  Pump run the builders of T016b measured that their card and a check of
  T016a could not both pass, and no session was allowed to change the
  check. The builder prompt no longer promises a replan for any other
  task that cannot be done. See ADR 0009.
- Without the sandbox, a write tool that names a file outside the project,
  the temporary directories, on macOS the per-user cache, and
  `sandboxAllowWrite` is noted: a line in
  `orchestrator.log`, `outside_writes` and an `outside-write` watchdog
  event in the session's journal record, and one steer telling the session
  its files belong in the project. A bootstrap step that is not accepted
  says where the files went. The write is not stopped, and shell commands
  are not checked. See ADR 0008.

### Changed

- These apply to every run, with or without `--model-for`:
  - A session whose context budget is already under the cap a memory
    failure set (a card that asks for a small budget, for example) no
    longer counts toward raising the cap: it did not test it.
  - After an image job or a heavy job, a generic engine's start command
    is skipped when the engine still serves the model.
  - When the run's model is not served before the first session,
    `tenaz run` says `Model <id> is not being served at <url>`, with why
    loading it failed, instead of `the LLM could not be loaded: ...`
    (`Model <id> is not being served (<error>)` when the engine does not
    answer, as before).
  - When freeing the LLM for an image or a heavy job fails and the engine
    still answers without it, Tenaz loads it back at once (a generic
    engine's start command runs) instead of leaving it to the engine
    retry.
- On macOS the sandbox lets the agent and `verify` write the per-user cache
  (`getconf DARWIN_USER_CACHE_DIR`), as they could already write the
  temporary directory beside it. Metal keeps its compiled shaders there:
  without it every program that draws with Metal compiles them again on
  each start, and in a Blender benchmark each `./blender` call took about
  10 s longer (a small render took 11 s instead of 0.9 s).
- In the failure history a split is shown, an attempt whose `verify`
  failure repeats the one before word for word says so and names the
  attempt that has the text, instead of repeating it. In the Lotion Pump
  run the split of T016b read the same 1.5 KB of `verify` output three
  times. `run.json` keeps that failure as `current.verify_failure`
  (`attempt`, `text`).
- A builder whose previous attempt failed `verify` word for word as an
  earlier one is told so. If `verify` reports a measurement, nothing done
  since moved it: change the approach; or, when the card cannot pass
  without changing a check of a done task, declare the conflict (see
  "Added"); or say in the notes why the card cannot be done, and stop. In
  the Lotion Pump run the three attempts of T016b each left the scene at
  its starting numbers. The task is not escalated any sooner: a check
  that only says `exit 1` reads the same while real work goes on.
- The release builds the macOS archive on GitHub's `macos-15` runner
  instead of `macos-14`, whose retirement GitHub set for 2026-11-02. The
  binary's minimum macOS should not change (11.0, Rust's default for
  Apple silicon).

### Fixed

- The builder of a split task may write the notes of the tasks it was
  split from: `T021dd` may correct `.tenaz/notes/T021d.md` and
  `.tenaz/notes/T021.md`. Tenaz reverted those edits, so a card the split
  wrote to fix a parent's stale handover could never pass. See ADR 0013.
- A builder session after one whose writes Tenaz reverted is told which
  paths were reverted, why, and where a builder may write. Only the
  bootstrap was told before, so the builders of a task could write the
  same forbidden file on every attempt without learning why `verify`
  never saw it. `run.json` keeps the paths as `current.reverted` until
  the task ends.
- A session paused with Ctrl-C keeps its continuation until a session
  that continues it ends. A rerun after an engine error or a lowered
  context budget is told it continues the paused work, and so is the
  session after `--resume` when the run blocks because the harness refused
  its prompt, or the engine or capacity retries ran out. Tenaz used to
  clear the continuation before the first session, so these started the
  work afresh with the paused session's changes in the tree.
- A prompt the harness refuses as larger than the model's window (fx's
  `ContextCapacityExceeded` before any reply) blocks the run at once, with
  a reason that starts `prompt too large:`, names the session, its role,
  its model, the model's window and the prompt's size, and says what to
  change. The same error after a reply is rerun as before. Tenaz used to
  send the same prompt again up to `engineRetries` times and then block as
  "engine unavailable": in the Digger 3D run of 2026-10-29 that took seven
  sessions and about 45 minutes. A builder whose prompt is refused is not
  charged the attempt. See ADR 0012.
- mlx-serve's refusal of a prompt that "does not fit in GPU memory" is
  treated as the engine running out of memory, rather than as an unnamed
  engine error: the session's log line says `failed (engine out of
  memory)`, and a builder's rerun gets the memory note when jobs are on.
  For any engine out of memory, the rerun's log line, the notice at the
  first rerun, and the run's reason once the retries run out say to free
  memory or reload the model. The journal's `cause` stays `engine`. In
  the Digger 3D run of 2026-10-29 mlx-serve refused a reviewer this way
  seven times; the waits did not help, a reload of the model did. See
  ADR 0012.
- A list of changed files put in a prompt is clipped to `statClipBytes`
  (8000 bytes, a new parameter), at a whole line, with the number of lines
  left out. Such lists went in whole: the reviewer's (ahead of a diff
  clipped to `diffLimitBytes`) and its list of changed images, the files
  an earlier bootstrap session left, and a retried builder's changes so
  far. In the Digger 3D run of 2026-10-29 a task had committed 3,265
  `node_modules` files: their list alone was about 200 KB, and fx refused
  the review before sending it, as over the reviewer model's 65,536-token
  window. Every rerun sent the same prompt.
- With fx, an engine that runs out of memory part way through a reply is
  reported as such. Sushi sends the error inside a stream that started
  with status 200, which the proxy ignored, so the session read as a
  harness exit: `failed (toolUse)` in the log and `cause: harness` in the
  journal. The proxy now reads an `error` sent in a `data:` chunk of the
  stream and reports it as it arrives; the session's log line says
  `failed (engine out of memory)` and the rerun's log line says another
  program may be using the GPU. In the Lotion Pump run seven sessions
  ended this way while Blender rendered on the same GPU. Pi reports
  engine errors itself, without the proxy; an out-of-memory error it
  reports is named the same way.
- Any engine error stated before the harness exits now journals the
  rerun as `cause: engine` rather than `harness`: the exit follows the
  error. The journal's `cause` keeps its two values; out of memory is
  `engine`.
- A harness that dies in a later prompt of its session, such as the one
  that asks a builder for its task's checks or the note that resumes an
  interrupted turn, is rerun without charging an attempt, as one that
  dies in the first prompt is. The session counted as settled from its
  first answer, so the crash failed the attempt: in the Lotion Pump run
  fx lost its engine connection while T016b's builder was adding its
  check, and the task lost attempt 2.
- The preflight no longer fails an engine that does not report cached
  prompt tokens. LM Studio 0.4 reuses the prompt prefix but leaves
  `cached_tokens` out of its usage, which looked like no cache and needed
  `--allow-weak-engine`. Such an engine now passes with a warning, and
  `tenaz status` says its prompt cache is "not reported" instead of 0 %;
  `run.json` has `preflight.cache_reported` and `tenaz status --json` has
  `prompt_cache_reported` and `prompt_cache_percent`. An engine that
  reports 0 cached tokens still fails. Needs the engine proxy. See ADR 0007.
- A task out of attempts keeps its notes. Its work was reverted with the
  notes in it, so the split never saw what the builders had measured and
  ruled out, and wrote cards that retried it: in the Lotion Pump run the
  split of T016b blamed a cause its builder had already disproved. The
  notes now survive the revert, the split's prompt shows them under
  "Builder notes from the failed attempts", and a blocked task keeps them.

## [0.2.0] - 2026-10-28

### Added

- `capacityRetryWaitSec` (10 by default): the pause before a session is
  rerun after the engine ran out of memory and Tenaz lowered the context
  budget. It was a fixed 10 seconds. A stop (Ctrl-C) during the pause now
  pauses the run at once; before, the pause ran out and the next session
  started first. `tenaz demo` sets it to 0, so the demo ends about 10
  seconds sooner.

- A time limit per tool call, `toolMinutes` (10 by default, 0 turns it
  off). A call that runs over it, such as a script in an endless loop, is
  stopped and the same session is told which call and what to do; a second
  one ends the session. Pi's `bash` has no default timeout, and a hung call
  held a session for 21 minutes. See ADR 0004.

- Release archives come with a GitHub build provenance attestation, which
  shows that an archive was built from this repository by the release
  workflow. Check one with
  `gh attestation verify <archive> --repo aartiles/tenaz`.

### Changed

- The sessions that write task cards (the bootstrap's task-cards step,
  split and replan) are told the builders' context budget in tokens, with
  a rule: what a builder reads and writes for a card fits in about two
  thirds of it, at roughly 4 characters per token, and a card over that is
  split before it is written. The prompts only said "context-limited
  sessions": in the Digger 3D run of 2026-10-27 a card that needed eight
  modules read was split twice, and builders ended past the budget.

### Fixed

- A run paused during the review of an attempt that passed `verify` (or
  stopped there because the engine gave out) runs `verify` on that
  attempt again when it resumes and, if it still passes, reviews it
  again. It counted the attempt and built the task again, and a pause in
  the review of the last allowed attempt split the task. The Digger 3D run
  of 2026-10-27 was paused this way during the review of T012ba's attempt
  2.

- A session stopped at its second context compaction is continued by a
  fresh session, like one stopped at its context budget, and no longer
  counts as a failed attempt. Both mean the context ran out; in the Digger
  3D run of 2026-10-27 the compaction stop charged T012ba an attempt.
  An attempt that uses up its continuations this way is split, as one
  stopped at its budget is (`contextSplit`).

- A session stopped at its context budget keeps the work of the reply that
  crossed it. The stop came at the reply's end, before its tool calls ran,
  so a model that wrote a whole file in that reply lost it: three files in
  the Digger 3D run of 2026-10-27, and each continuation wrote it again
  into the same stop. The reply's tool calls now run first, and the session
  stops before its next reply.

- The engine proxy no longer garbles a character that the network splits
  across two chunks of a streamed reply. It decoded each chunk on its own,
  so an accented letter or emoji cut in half reached the harness as `�`
  in every repaired stream. It now decodes only whole events.

- A request the harness cancels because Tenaz stopped the turn no longer
  counts as an engine error. Pi reports it as one ("This operation was
  aborted"), so a session aborted at its second compaction was rerun as an
  engine failure: the attempt did not count and an engine retry was spent.

- `verify` runs in a process group of its own, and Tenaz kills the group
  when it ends or times out. A check that started `npm run dev` and failed
  left Vite running on its fixed port, so the next check failed on the port
  (with `--strictPort`), and a leftover process that kept verify's output
  open made Tenaz wait for it.

- `verify` runs with `NO_COLOR=1` as well as `CI=1`. `CI` turns colours
  on in some tools (Vite), so a check that read their output failed under
  Tenaz and passed in the builder's shell. Escape codes are also left out of
  failure messages and output tails. The protocol tells builders the
  environment `verify` runs in.

- `tenaz watch` shows Pi sessions. Pi's stream keeps Pi's own records,
  which `watch` dropped (or showed raw, marked `?`, at `debug`); it now
  translates them as the Pi adapter does.

- The setup wizard names the provider as `tenaz init` with flags does. For
  an engine address that does not answer yet, it pinned `local`; the flags
  pinned the provider usual on that port (`llamacpp` on 8080, `ollama` on
  11434, ...). Both now take that one, and `local` only for another port.
  The provider is part of `model` in `run.json` (`provider/id`), and the
  wizard's advice on the context window now names that engine (Ollama's
  context setting for an address on 11434).

## [0.1.1] - 2026-10-27

### Changed

- `tenaz --version` and `runner_version` in `run.json` name the commit a
  binary was built from a git checkout of (`tenaz 0.1.0 (816e1d8)`). Three
  benchmark runs of different code all recorded `tenaz 0.1.0`. A build
  from a source archive, without git, shows the version alone.
- The final reviewer first judges the product as a whole against what the
  brief says it is for and what it says to avoid, under `## Overall` in
  `FINAL.md`, and asks for changes when it misses that even if every
  requirement passes. In the explainer run each motion requirement passed
  and the review accepted a video that read like the slides the brief
  ruled out.
- A builder or bootstrap session stopped at its turn budget is continued
  by a fresh session, like one stopped at its context budget, instead of
  failing the attempt: its changes are kept and the new session is told to
  finish from them. In the explainer run three builders ran out of turns
  while working, and each cost its task an attempt.
- The package description (shown by `brew info` and on the release) says
  what Tenaz does now: it drives a local model through a coding agent
  until the goal passes its checks.

## [0.1.0] - 2026-10-27

### Added

- The README opens with a GIF of a scripted `tenaz demo` run, recorded
  with VHS from `docs/demo/demo.tape`.
- `tenaz` binary with `init`, `run`, `status`, `finish` and `params`.
- `--help` describes the workflow with a non-interactive example; `run --help`
  lists the exit codes and `status --help` what each phase means.
- `tenaz run` exits with 0 when the goal is met, 3 when it completes with
  gaps, 4 when it is blocked and 5 when it pauses; 1 is an error and 2 a
  usage error.
- `tenaz status --json` prints the status as one JSON object (`phase`,
  `state`, `pid`, `blocked_reason`, `last_error`, task counts, current task,
  session in progress, `origin`); the text status gains a `State:` line.
- `tenaz run` holds a lock on the project while it works: a second run on
  the same project is refused, and `status` tells a working run (`running`)
  from one that was killed or failed (`interrupted`).
- `tenaz guide` prints an Agent Skill for delegating goals to Tenaz from
  another agent.
- The agent skill moved to `skills/tenaz/SKILL.md`, so `npx skills add
  aartiles/tenaz` installs it. It now also covers installing and setting
  up Tenaz: `tenaz doctor` and its fixes, what to ask the user to do
  rather than doing it, and `tenaz demo`.
- `tenaz demo` shows a whole run in about a minute with no model and no
  agent: the scripted harness builds a small goal in a new `tenaz-demo`
  folder. It replaces the three commands the README gave for that, and
  `tenaz doctor` offers it while something is still missing.
- `tenaz doctor` checks git, a coding agent, an engine and a model with
  enough context, and says how to install or fix what is missing (the
  install commands for Pi and fx, LM Studio or Ollama, the context setting
  of each engine). It exits with 0 when a real run can start and 1
  otherwise. The setup wizard gives the same advice when it finds no git,
  no agent, no engine or too small a context.
- Setup wizard: `tenaz init` without `--model`, in a terminal, finds the
  coding agents on `PATH`, the engines on their usual ports with their
  models, context windows and vision, and ComfyUI, then prints the
  equivalent command line. `--interactive` forces it with a piped stdin.
- `run.json` pins how to launch the run (`launch`: engine API and
  start/stop commands, proxy, harness executable, ComfyUI and workflows,
  media timeout), so `tenaz run` needs no flags; a flag given to `run`
  replaces the pinned value and is saved. `run` and `status` default to
  the current directory.
- On a repository that already has commits, `init` works on a new branch
  `tenaz/<goal>` in a worktree next to the repository instead of on the
  current branch, refuses a tree with uncommitted changes, and records the
  starting branch and commit in `run.json` (`origin`). `--in-place` keeps
  the old behaviour; `--worktree` and `--name` choose the directory and
  branch. The setup wizard asks which, `run` and `status` say where the
  run works, and both point to the worktree from the original checkout.
  A directory inside a repository that tracks nothing in it, such as an
  ignored directory with seed files, is a new project rather than refused.
- `tenaz finish`: a branch in the original repository with the run's
  result as one commit on the starting commit, without `.tenaz/` (nor,
  for older layouts, the root files and `.gitignore` lines Tenaz added);
  the run branch keeps the full history, `--remove-worktree` removes the
  worktree. Nothing is pushed.
- The run's state lives in `.tenaz/` (it was `.agent/`). A project still
  in the old layout is not run: `init`, `run` and `status` say how to move
  it (`mv .agent .tenaz`, the `.gitignore` lines, `--refresh-templates`).
- Tenaz keeps all its files under `.tenaz/`: the brief is
  `.tenaz/brief.md` (it was `BRIEF.md`), the shared rules are
  `.tenaz/protocol.md` (they were the project's `AGENTS.md`) and the ignore
  rules are in `.tenaz/.gitignore` (they were appended to the project's
  `.gitignore`). The protocol now starts every session's prompt instead of
  relying on the agent to load `AGENTS.md`, so `init` works in a project
  that has its own `AGENTS.md`, and sessions may not edit the project's
  `AGENTS.md` or `CLAUDE.md`. A run started with `BRIEF.md` at the root is
  not run: `run` and `status` say how to move it (`git mv`,
  `--refresh-templates`).
- `existingProject` parameter. `init` sets it when the repository already
  has commits: `verify` is then `.tenaz/verify`, a wrapper around the
  project's own tests, new checks go into the project's test suite, and
  bootstrap plans only the change instead of a skeleton.
- Without `--engine`, `init` asks the engine at `--base-url` which API it
  speaks (Sushi or generic) and names the provider after it.
- Orchestrator: bootstrap, build, verify, review,
  split or block, replan and final review, with pause and resume.
- Lease manager keeping one engine resident at a time.
- OpenAI-compatible engine proxy that holds requests while engines swap.
- Harness adapters for fx over ACP and Pi over its RPC mode, plus a scripted
  fake harness.
- Engine adapters for Sushi and generic OpenAI-compatible engines; ComfyUI
  media adapter; MCP server exposing `generate_image`.
- The README and `docs/COMPATIBILITY.md` name MLX's `mlx_lm.server` and
  TensorFold as engines to use with `--engine generic`, untested.
- CI on macOS and Linux and a tagged release workflow.
- Releases are built with dist and come with an install script
  (`curl ... | sh`) that puts `tenaz` in `~/.local/bin` and on `PATH`, and
  a Homebrew formula in `aartiles/homebrew-tap`.
- `requests.jsonl` rows carry the engine's own `timings` per request
  (`server`: prefill and decode milliseconds, cached tokens, and draft
  counts when the engine reports them), and `status` prints the draft
  acceptance.
- `tenaz watch` follows a run from its files as it works, at four levels:
  `summary` (the run log), `actions` (each tool call and reply on one line,
  with context, output, thinking and decode speed), `full` (whole replies,
  the start of tool results) and `debug` (the harness's log too). `--once`
  prints the current session and exits.
- A context budget lowered because the engine ran out of memory is raised
  halfway back after `capacityRecoverSessions` sessions in a row (4 by
  default; 0 keeps it lowered) that the engine held without critical memory
  pressure. A raise the engine overflows again lowers it as before and
  doubles the sessions the next raise waits for, up to four times as many;
  a raise the engine held starts that count again.
- `--images <base URL> --image-model <id>` gives the agent its image tool
  through an OpenAI Images API (`POST /v1/images/generations`), as MLX
  servers, LocalAI and Atomic Chat serve it, with no workflow to export.
  When that API is on the LLM's own server, the LLM stays loaded while the
  image renders (ADR 0002).
- `tenaz init`'s wizard offers an image tool when an engine on the usual
  ports, Atomic Chat on 1337 or mlx-serve on 11234, lists an image model
  (the LLM's own engine first), before it looks for ComfyUI. `tenaz
  doctor` lists the image engines it finds with the flags that use them.
  `TENAZ_NO_PROBE` keeps both from looking at the usual ports, for tests
  and scripted setups.
- A builder session that answers its prompt while `./verify --task` runs no
  passing check of its task gets one more prompt asking it to add them,
  before the attempt is judged. In the Wild West run 32 of 197 attempts
  passed `--all` but failed only for lack of the task's own check.
- A raised context budget never goes above the headroom share of what the
  engine said it could hold when an earlier raise overflowed it. Raising
  past it only overflowed again: in the Wild West run the engine held
  86016 tokens, yet the budget was raised above 68812 six times and lowered
  back each time, and a low reading under passing memory pressure then
  kept the budget at 38215 for seven hours while raises waited 64 sessions.
- A session is steered to wrap up when, at the pace its context grew over
  the last requests, it would reach the context stop within
  `contextSteerTurns` turns (10 by default; 0 steers only at the budget), so
  a slow-to-react model can still write its handoff before it is stopped.
- An attempt that uses up its context continuations and still fails
  `verify` is split at once instead of retried against the same budget
  (`contextSplit`, on by default), when the split depth allows.
- A builder's briefing shows only the spec requirements its card requires,
  with a pointer to the whole spec (`citedSpec`, on by default; a card that
  names none the spec has gets the whole spec). A session that continues
  stopped work no longer gets the repository map in its prompt.
- A session steered for going idle is asked to write what it already knows
  (the files and facts the change depends on, and its plan) in its task's
  notes before making the change, and the next attempt's briefing includes
  those notes.
- Reading something not read before counts as progress for the idle rule,
  like a file change; repeated reads of the same thing still count as idle.
- With fx, each session's reasoning text is kept in
  `.tenaz/private/<label>.thinking.md`, with a line after each model
  request. Before, only its length was kept.
- A bootstrap session after a failed one is told which files the earlier
  sessions left (`git diff --stat` since `init`) and asked to continue from
  them instead of starting over. Before, it got only the list of problems,
  and explored and wrote the spec again.
- The bootstrap runs in three steps, one session each: the spec and map,
  then a minimal `verify`, then the task cards (ADR 0003). Each
  session gets only its step's part of `bootstrap.md`, steps 2 and 3 get
  the spec and map in their prompt, and `maxBootstrapAttempts` applies to
  each step. A step whose files are already right is passed without a
  session. `run.json` gains `bootstrap_step`, `BootstrapValidation`
  records gain `step`, and `tenaz status` shows the step. A local model
  drafted the whole bootstrap in its reasoning and hit the output limit
  before writing any file, even at low effort.

- The engine API Tenaz loads and unloads models with is called `load-api`
  (`--engine load-api`, `"engine": "load-api"` in `run.json`) instead of
  `sushi`, since mlx-serve has the same API; `sushi` is still read. mlx-serve
  is detected on its port 11234 and named as itself, not as Sushi.

### Fixed

- In an existing project, a change to `.tenaz/verify` (the project's
  `verify`) is shown in the reviewer's diff and in the builder's list of
  changes kept from earlier attempts. Both left out all of `.tenaz/`, so a
  reviewer could not see an edit to the checks' runner.
- The media MCP server keeps a session open for a day without requests
  instead of 5 minutes (rmcp's default). fx opens its session when an agent
  session starts; a first image call more than 5 minutes later failed with
  `McpSessionExpired` and cost a call of the image budget, in both
  image-landing runs.
- `generate_image` without a width or height fills a ComfyUI workflow's
  size placeholders with 1024 instead of leaving `{{width}}` as text,
  which ComfyUI rejected.
- Ctrl-C during the engine preflight pauses the run instead of ending it
  with a failed preflight.
- A harness that ends before its turn settles is retried like an engine
  failure instead of being charged as a task attempt, and its exit code and
  stderr tail are journaled (`harness_exit`).
- A harness that ends while one of the session's tool calls runs counts as
  a failed attempt instead of an engine failure, and the next briefing
  names the call: a rerun made the same call and the harness died again
  until the run blocked. When the output was not valid UTF-8 (fx dies on
  it), the briefing also says not to cut output by bytes.
- A session whose reply stopped at the output limit while the model was
  still reasoning (fx exits on it with `OutputTruncated`) counts as a
  failed attempt instead of an engine failure, the next briefing says why,
  and the next session asks the engine for one step less reasoning effort
  (through the proxy). Rerun unchanged at temperature 0, such sessions
  reasoned the same way again until the run blocked.
- A reply that reaches the output limit counts as cut even when the engine
  ends it with `tool_calls` (TensorFold does, for a reply cut inside a
  tool call's arguments). Tenaz retried such sessions as engine failures,
  up to six times with waits, at the same effort.
- A steer for context, turns or compaction asks each role for what it may
  write before stopping: a reviewer its verdict file, the final reviewer
  `FINAL.md`, a planner its cards. All were told to write handoff notes,
  and reviewers did, in notes files that were then reverted.
- A review asks for changes only with at least one MAJOR finding: the
  reviewer prompt says so, and a `CHANGES` whose findings are all MINOR is
  accepted. One such review cost a whole builder and review cycle for a
  missing line in a decisions file.
- A reviewer's briefing lists the images the change adds or replaces, and
  the reviewer prompt asks to look at them first, in one contact sheet when
  there are more than two, and to check they match the project's other
  images. The final reviewer looks at all the product's images first. In
  the image-landing run on mlx-serve the reviewers opened page screenshots
  only, and the final reviewer marked the visual requirements manual
  without seeing the images, so a product that changed from image to image
  went unnoticed.
- Each line of `.tenaz/private/requests.jsonl` records, under `sent`, the
  sampling and limits the request asked the engine for, as the proxy
  forwarded it: `temperature`, `top_p`, `top_k`, `reasoning_effort` (the
  lowered one after a cut) and `max_tokens`. A field the request did not
  carry is left out: the engine used its own default. Only for requests
  through the proxy.
- `--set temperature=<t>` pins the run's sampling temperature: the proxy
  puts it in requests that carry none (fx sends none). Unset, as before,
  each engine uses its own default, which made the TensorFold and mlx-serve
  runs of the same goal sample at 0 and 0.8.
- An attempt fails when `./verify --all` passes fewer checks of other tasks
  than when the last task was done (`passed_checks` in `run.json`): a check
  was removed or `verify` no longer runs it. Before, only the reviewer could
  notice. A check weakened without being removed still passes this rule.
- fx writes one ACP log per session instead of overwriting a shared one.
- An ACP session handles a proxy observation before the prompt's end, so
  per-request usage is no longer occasionally lost or attributed to the
  wrong turn.
- The engine proxy adds the missing `action` to a tool call that sends a
  `command` without it, when every variant of the argument that takes a
  `command` fixes the same `action` (models drop it from fx's `shell` call,
  which fx then rejects).
- The engine proxy moves properties a model sends beside fx's
  `shell.request` (such as `timeout_ms` or `cwd`) into it, when the variant
  its `action` selects takes them all and the request does not already hold
  them; fx rejected those calls.
- The engine proxy clamps an integer argument outside the range its schema
  declares (such as fx's `yield_time_ms` above 30000) to that range; after
  fx's rejection models retried with the limit anyway.
- The protocol tells every session that commands run at the project root
  and to use relative paths: models guessed the project's absolute path for
  `cwd` or `cd`, and the guess was often wrong.
- With a generic engine and no `--engine-stop` and `--engine-start`, an
  image now renders with the LLM still loaded, as the wizard says; before,
  the image request failed. A stop command that fails no longer leaves the
  agent's requests waiting until the next session.

### Security

- `SECURITY.md` and the README say what Tenaz does not isolate (the agent's
  commands, `verify`, the unauthenticated local proxy and MCP server) and
  how to report a vulnerability privately.
