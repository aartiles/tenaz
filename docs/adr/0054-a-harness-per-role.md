# ADR 0054: A harness per role

Status: accepted, 2026-12-11: steps 1 to 4 are built, and step 4 had
three real runs; step 5 is not built.
Option B below says what was built; what B first planned and was
dropped is listed after the steps. Builds on ADRs 0011 (a model per role),
0027 (ACP agents behind one trait) and 0049 (an endpoint per role).
Departs from ADR 0019 for the agents it adds (see B).

## Context

A run has one harness. `tenaz init --harness` pins it, and every role's
session runs in it. ADR 0011 gave each role a model, ADR 0042 a thinking
level and ADR 0049 an endpoint, so a frontier model can already review
while a local model builds. It does so through a cloud API, paid per
token with a key, and driven by the run's harness through the proxy.

The maintainer pays for subscriptions whose models are reached through
the vendor's own coding agent: OpenAI's Codex CLI, Anthropic's Claude
Code, Google's Gemini CLI. A subscription is paid already; a review on
it costs no extra money, only quota. As far as their documentation goes
(to be checked against each tool), these agents are not endpoints:

- Each signs in with its own account and keeps the credentials itself:
  under the user's `HOME` (`~/.codex`, `~/.gemini`), or in the macOS
  Keychain (Claude Code, to be checked). It talks to its vendor's own
  backend. Pointed at another base URL, it needs an API key, which is
  ADR 0049 again.
- So Tenaz's proxy cannot stand between the agent and its model. Nothing
  the proxy does reaches such a session: usage per request, the effort
  dial, the refused compaction (ADRs 0022, 0030), the tool-call repair,
  the output limit fix (ADR 0046), reasoning removal (ADRs 0023, 0028).
- Each agent adds its own system prompt, tools and compaction around
  Tenaz's prompt.
- A subscription has a usage limit per window (hours, or a week). An
  unattended run of many hours can reach it. Through ACP today, where
  the agent reports it decides the outcome: an error at `session/new`
  fails `open` and ends the run; an error answer to the prompt ends the
  connection, which is taken for an engine failure (reruns, then
  `engine unavailable`). Neither says what happened.

Some of this is already in place:

- These agents speak ACP, through an adapter or natively. At the time of
  writing: Zed's adapters for Codex (`codex-acp`) and Claude Code
  (`claude-code-acp`, possibly renamed `claude-agent-acp`), and Gemini
  CLI's own ACP mode, behind a flag. Names, versions and flags are to be
  checked against the real tools.
- The ACP translator already handles a session with no proxy feed
  (`--no-proxy`): the whole prompt is one turn, with one `MessageEnd` at
  its end, and its `usage.input` is the agent's last `usage_update`.
- The generic agent (`--harness acp`) keeps the user's `HOME`; the named
  profiles get an isolated one with the configuration Tenaz writes (ADR
  0019).
- Ownership is checked on the files a session leaves, whatever harness
  wrote them, and `verify` runs outside the harness.

## Options

### A. Keep one harness per run

- No change. A frontier model reviews through a cloud API and a key
  (ADR 0049), or works outside the run, before or after it.
- The subscriptions the maintainer already pays for are not used.

### B. A harness per role; a subscription agent runs unmetered

**Roles and harnesses**

- `tenaz init --harness-for ROLE=KIND` gives a role a harness other than
  the run's. The kinds are the existing ones but `fake`, plus one
  profile per subscription agent: `codex` is built; `claude` and
  `gemini` are step 5.
- `init` refuses:
  - a subscription kind in `--harness`;
  - a run where every role is on a subscription: the run's harness
    drives at least one role on the local model;
  - `--harness-for` with `--harness fake`, which turns off the sweep,
    the engine adapter and the lease for the whole run;
  - a role harness of the run's own kind, which would make its bin and
    args flags ambiguous;
  - `--endpoint-for` on a role with a subscription harness, which never
    uses the proxy. An existing kind as a role harness works with an
    endpoint, as the run's harness does.
- `init` warns when the builder is on a subscription: it has the most
  sessions and the longest, and spends the quota first.
- `tenaz run` checks the pins of the `run.json` it loads by the same
  rules, before anything starts, so a hand-edited one cannot hold what
  `init` refuses, and the code that reads the pins needs no case for it.
- Each role harness's executable comes from its kind's `--<kind>-bin`
  flag, as the run's harness's does; for Codex that is the ACP program,
  `--codex-bin`, `codex-acp` on `PATH` by default. A bin flag given to
  `tenaz run` replaces the pinned one and is saved, as the run's
  harness's is now. A role's harness takes the run's args flags for
  its kind (`--fx-args`, `--acp-args`); Codex takes none, since its
  adapter reads each session's settings from its environment (step 4).
  The vendor's CLI, which the sign-in check runs, is found on `PATH`:
  no flag names it.
- `--model-for` names the vendor's model. The profile passes `id` to the
  agent, not `<provider>/<id>`; status and the journal show
  `<kind>/<id>`. `--context-window-for` is required, as for an endpoint,
  so the briefing is checked to fit the role's budget. That is all it
  bounds (see unmetered).

**Ports and wiring**

- A harness that routes by role holds one harness per kind in use and
  opens each session in its role's harness. Ports change, each with the
  scripted harness updated:
  - `SessionSpec` gains the session's `role`.
  - `Harness` gains no method (amended in step 1): the run compares the
    harness's `info()` with the version `init` pinned, and that `info()`
    already reports the pin, so a role's version is pinned by `init` and
    `tenaz run` reads it from `run.json`. The router reports the run
    harness's `info()`.
  - `SessionEvent` gains `QuotaExhausted { limit: UsageLimit }`, whose
    `resets_at` is an optional UTC instant. The scripted harness can
    emit it. `tenaz watch` and the session's event handling handle it.
  Tests use the scripted harness for every role unless they name
  another.
- What is now set from the run's one harness is set from the session's:
  - the proxy's compaction refusal: not a dial (amended in step 1), but
    the list of every run harness's opening, since only that harness
    sends its own summary request;
  - the MCP check (`check_servers`);
  - the harness named in the preflight's details and in the bootstrap's
    block reason;
  - `harnessReserveTokens` stays the run's harness's, for a
    subscription agent too, until a real session measures its prompt
    and tools (see the dropped list);
  - the Pi defaults of `init` (`--provider`, the window from
    `models.json`) apply to Pi as a role harness too, for the role
    models only: the run's own model keeps what its harness says
    (amended in step 1).
- A role harness that fails `open` blocks the run as `harness failed:`
  with its error, rather than ending it.

**Unmetered sessions**

- A subscription session is given no proxy URL and sets no dial. The
  proxy sees none of its requests.
- It is not capped by `context_cap`, does not raise or lower it, and
  does not count toward raising it, as a session on another endpoint
  (ADR 0049). `ServedBy` gains `Agent`, so the engine check, the lease
  and `--swap-models` leave its model out.
- Its tokens spent are unknown: the translator writes a zero `usage` for
  it, and puts the agent's last `usage_update` in `context_peak` only.
  Its session record says `metered: false`, so a script that adds up
  `usage` does not count a context size as tokens. (Amended by ADR
  0057: the agent's answer to each prompt says what the prompt spent,
  which Tenaz adds to `usage` apart from the turn, so no context rule
  acts on it; `usage` stays zero for an agent that says nothing.)
- The whole prompt is one turn, so every rule counted in turns or driven
  by usage per request never fires during the session: the turn budget
  and its stop (ADRs 0036, 0044), `idleSteer` and `idleAbort`,
  `contextBudget`, `contextAbort`, `contextSteerTurns`,
  `providerErrorAbort`. What bounds it is `sessionMinutes`,
  `toolMinutes`, the loop and repeat rules, and the agent's own
  compaction. These agents do not advertise steering, so the loop and
  repeat rules bound it only by aborting it.
- Codex takes the role's thinking level, else the run's, as its own
  reasoning effort (step 4), so `init` refuses no `--thinking-for` on
  it.

**The agent's environment, sign-in and sandbox**

- The agent keeps the user's `HOME`, as the generic agent does, so it
  finds its own sign-in. This departs from ADR 0019, which keeps the
  user's own configuration out of a session: the vendor agent may load
  the user's global instructions, memories, skills, plugins, MCP servers
  and hooks. Where the agent has flags that turn these off, the profile
  passes them (to be checked per agent). `agentSkills` does not apply to
  these roles.
- Each kind lists its vendor's API key variables (`OPENAI_API_KEY`
  and the like, to be checked per agent), and the agent starts without
  them through `child_env` (ADR 0049), as it starts without an
  endpoint's key. An agent that found such a key might use it in place
  of the subscription and bill per token.
- Tenaz writes no configuration into that `HOME`, and never reads,
  copies or logs the credentials. The model and its settings go in the
  agent's own settings for the session: for Codex, `CODEX_CONFIG` in
  each session's environment (step 4).
- The sandbox policy is one per run. Under it, the agent must write its
  own state (token refresh, its session logs), so the kind names
  those folders, `init` prints them, and they are writable by every
  session of the run, the builder's included. `init` refuses a
  `sandboxDenyRead` that covers them.
- The kind names the agent's configuration files, and they are
  protected as the git hooks are (`deny_write`). On Linux, Landlock
  cannot deny a file inside a writable folder, and the guard that puts
  it back keeps a copy of it. The guard copies only the named
  configuration files, never a credentials file.
- The agent is started in a mode where nothing is asked at its own
  prompt: what it asks goes over ACP, and Tenaz answers it as it answers
  any ACP agent. A profile that cannot start that way is refused.
  (Codex starts in `workspace-write`, not in a mode that asks for every
  write: see step 4.)
- Every subscription kind has a sign-in check, run with the vendor's
  CLI before the first session, through the port `SignInCheck` with the
  fake `testing::SignedIn` and the adapter `sign_in::VendorCli`. A
  vendor CLI without one cannot have a profile. A session that fails
  anyway is rerun as an `engine-retry` with the cause `agent`; after
  `engineRetries` of them in a row the run blocks, naming the agent
  (`7 sessions in a row in codex failed (last: …)`).

**`AgentProfile`**

- The trait gains what a profile needs beyond writing a configuration:
  how it tells a usage limit from its other errors (`usage_limit`) and
  each session's environment (`session_env`). Whether it keeps the
  user's `HOME` stays with its `env()`. The existing profiles keep their
  behaviour. The MCP servers offered in `session/new` are the
  `AcpHarness`'s, which the run's wiring gives Codex's adapter, the one
  agent whose configuration Tenaz does not write.
- The state folders, configuration files and key variables are the
  kind's, in `tenaz_core::agent_host`, since `init` and the sandbox
  need them before any profile is built. The sign-in check is its own
  port (above), and the reserve is the run's `harnessReserveTokens`.

**Quota**

- The profile tells a usage limit from the agent's other errors and
  emits `QuotaExhausted`. It does not count as an engine failure, an
  engine retry or a task attempt.
- When the agent says when the window resets and that is within
  `quotaWaitMaxSec` (a new run parameter, default 21600: six hours), the
  run waits for it and reruns the session. When it does not say, the
  run tries the session again every 15 minutes (amended after the run
  of 2026-12-12, below). Once a session's waits would pass the bound
  the run blocks as `quota exhausted: <role> on <kind>`, `tenaz run`
  exits 4 as for any block, and `--resume` starts it again. The bound
  covers a session's waits in all, each to the reset plus a margin of
  60 s (amended in step 3), or each try's 15 minutes.

**What scripts read**

- `run.json` gains `roleHarnesses`, beside `roleModels`: each role on
  another harness, with its `kind` and `version`. Whether it is
  unmetered follows from its kind, so it is not written. The
  executables go in the launch's
  `harnessBins`, by kind, since roles on one kind share one harness; a
  kind's args stay in the launch as `--acp-args` are now (amended in
  step 1). A `run.json` without them loads as before.
- `tenaz status --json` gains `role_harnesses`, beside `role_models`:
  per role, `kind`, `version` and `metered`.
- `journal.jsonl`:
  - a session record gains `harness` (`<kind>`) when it is not the
    run's, as `endpoint` is written when not the run's engine, and
    `metered: false` when it is unmetered;
  - a new record, `quota-wait`, has `label`, `role`, `harness`,
    `resets_at` (RFC 3339, UTC; left out when the agent gave none) and
    `wait_s`. It is written before the wait, so `wait_s` is the wait
    planned, not the time waited when a stop cut it short, as with
    `engine-retry`;
  - an unmetered session's own error, when it is not a usage limit, is
    an `engine-retry` with the cause `agent`, beside `engine`,
    `endpoint` and `harness`.

### C. The subscription agent behind the proxy

- Point the agent's base URL at the proxy, as Tenaz does for its own
  harnesses, and keep every proxy feature.
- As far as their documentation goes, these agents use the subscription
  only with their own backend. Given another base URL they need an API
  key, so this is ADR 0049 with another harness.
- Forwarding the agent's own sign-in token through Tenaz is not an
  option: Tenaz would hold the user's account credentials.

### D. The agents' non-interactive modes, without ACP

- `codex exec`, `claude -p`, `gemini -p`, each with its own output
  format (to be checked), through a new adapter per vendor.
- No ACP permission requests: the agent runs with its own approvals, and
  Tenaz learns about writes only after the session. Tool effects (ADR
  0021) would be read from each vendor's own format, which changes with
  its releases.
- Three formats to keep up with, where ACP is one.

### E. One harness per run, chosen by the frontier role

- The whole run uses the subscription agent, builder included.
- That is not what Tenaz is for: the local model would not build, and
  the builder's sessions would spend the quota soonest.

## Decision

**B**, built in steps. Each step that changes a flag or what the CLI
does updates `skills/tenaz/SKILL.md`, the README, `CHANGELOG.md` and,
for a port or a core module, `docs/ARCHITECTURE.md`.

1. `--harness-for` with the existing kinds and its refusals; the harness
   that routes by role and `SessionSpec::role`; the compaction
   refusal and the other settings above set for every harness of the
   run; an `open` failure that blocks; `roleHarnesses`,
   `role_harnesses` and the journal's `harness`. Useful by itself: a
   reviewer in OpenCode while Pi builds. Tested with the scripted
   harness and fakes. The preflight stays in the run's harness, so a
   role's harness is first tried by its first session (amended in
   step 1).
2. Before this step, read OpenAI's terms on driving Codex CLI unattended
   with a subscription: steps 2 and 3 serve subscription agents alone.
   Unmetered sessions: no proxy URL and no dial, `ServedBy::Agent`, the
   zero `usage`, `metered` and the cause `agent`; the `AgentProfile`
   additions; the user's `HOME`, the dropped key variables and the
   sandbox's folders and protected files. Tested with a fake ACP agent.
   OpenAI's terms, read on 2026-12-10, do not forbid it: Codex's
   documentation recommends an API key for automation and advises
   against a ChatGPT sign-in in public repositories, and the Terms of
   Use forbid sharing the account and extracting output
   programmatically, with no carve-out for Codex CLI. Like Orca, Tenaz
   starts the vendor's own CLI with the user's own sign-in; the user
   answers for that use. Sign in with ChatGPT for apps (an
   `ACCESS_TOKEN` passed to `codex app-server`) is the sanctioned route,
   in preview. In code, a role whose kind is a subscription's
   (`HarnessKind::is_subscription`, Codex alone) is `ServedBy::Agent`,
   and the translator reports the agent's figure as a `context_used`
   event after the prompt's one turn, so no context rule acts on it.
   `run.json` keeps no `metered` of its own, and `tenaz run` refuses a
   subscription kind as the run's harness (amended in step 4).
   What an agent needs of the machine is its kind's, in
   `tenaz_core::agent_host`, not a method of `AgentProfile`: `init` and
   the sandbox need it before any profile is built. It has the state
   folders, the configuration files and the key variables; every kind
   has none yet. Whether the agent keeps the user's `HOME` stays with
   the profile's `env()`, as for the generic agent. The key variables
   are left out through `child_env`'s `env -u` launcher of that agent
   alone, when it inherits them; Tenaz and the other agents keep them, and
   the agent keeps one its own profile sets. The run's policy makes
   the existing state folders writable and protects the configuration
   files, and `init` and `tenaz run` refuse a `sandboxDenyRead` that
   is, holds or lies inside a state folder, also one the agent has not
   made yet; `init` prints the folders.
   The sign-in check, the reserve and telling a usage limit from other
   errors need a real profile: they come in steps 3 and 4 (amended in
   step 2).
3. Quota: `QuotaExhausted`, `quotaWaitMaxSec`, the `quota-wait` record
   and the block, in `tenaz-core` with unit tests and the virtual clock
   (ADR 0006). In code, the event stops the session, watched or not,
   and is all that is judged of it: no continuation, retry or attempt
   is counted. `tenaz_core::quota` decides: the run waits until the
   reset plus 60 s, since a vendor may round the time it shows, and a
   reset that has passed waits the 60 s alone. `quotaWaitMaxSec` bounds
   the waits of one session and its reruns in all, not each one, so an
   agent that keeps giving a passed reset cannot hold the run for ever;
   0 always blocks. The block reads `quota exhausted: <role> on <kind>:`
   with the session and why the run does not wait. The run notifies when
   it starts to wait, and a stop during the wait pauses it as a stop
   during an engine retry's backoff does. `AgentProfile::usage_limit`
   is the profile's hook: it reads an error the agent answered with,
   and every existing profile reads none. The adapter hands it the
   agent's own error, without the `{"spawned_at", "data"}` wrapping the
   ACP library adds, for an error that ends a prompt and for one that
   refuses `session/new`. That refusal fails the open with
   `HarnessError::UsageLimit`, and the runner turns a role's into the
   session result of a session that reached the limit, with no session
   run; the preflight, which has no role, fails to open as before. Step
   3 first rejected that design for "a session result built with no
   session": the refused session opened only to report the limit and
   ended when it was closed. It was changed after the push review: that
   cost about 80 lines of session lifecycle in the ACP adapter, against
   about 10 in the runner.
   A limit an agent reports in any other way, as a message or a stop
   reason, is not read: step 4 finds out how Codex reports it. Tested
   with fakes and the scripted harness only (amended in step 3).

   Amended after the run of 2026-12-12: a limit whose reset Tenaz cannot
   read no longer blocks at once. There Codex's limit came with its
   reset only in its words, which Tenaz did not read as a limit at all,
   and the engine-retry backoff the run fell back to held it until the
   user paused it the first time and covered the reset only by luck the
   second. An unattended run is better served by trying again: with no
   reset, the run waits `quota::PROBE_SEC` (15 minutes) and reruns the
   session, the last time when the bound is reached. A session refused
   at the limit costs little, and a wait no longer than that overshoots
   the reset by at most as much. Only the first such wait of a session
   is notified, and its `quota-wait` record has no `resets_at`. This
   alone does not cover that run: reading Codex's error as a limit comes
   with the Codex profile (step 4).

4. The Codex profile and the sign-in check's port and fake. A real run
   with Codex as the reviewer while a local model builds, written up in
   `docs/COMPATIBILITY.md`.
   Codex CLI has no ACP mode of its own (rust-v0.176.0, read on
   2026-12-10); its adapter is `codex-acp`
   (`@agentclientprotocol/codex-acp` 2.13.0, which bundles Codex; Zed's
   is archived). The adapter takes no configuration flags: it reads the
   session's settings from `CODEX_CONFIG` (a JSON object) and its
   starting mode from `INITIAL_AGENT_MODE`. So the profile gives each
   session's process both (`AgentProfile::session_env`): the session's
   model id and reasoning effort (the role's level, else the run's;
   `max` is Codex's `xhigh`; `off`, or a word Codex would refuse, leaves
   Codex's own), and the mode `workspace-write`, where Codex writes and
   runs commands in the project as any agent does and is meant to ask
   over ACP before it writes outside it or uses the network (not yet
   seen: the two runs in this mode made no such request). The
   adapter's `session/new` lists four modes: `read-only`,
   `workspace-write`, `agent` and `agent-full-access`. The
   first real run (2026-12-11) started it in `read-only`, meant to make
   every write ask: Codex instead took the project as one it may not
   write, ended its turn without asking for the review file in 4 of 9
   sessions, and could not run `verify` in its sandbox; replayed alone,
   the same review gave a verdict 0 times in 3 in `read-only` and 3 in 3
   in `workspace-write`. In two later runs in `workspace-write`, all 7
   Codex sessions of each wrote their verdict. Tenaz allows every
   request, as it does for any agent, so `workspace-write` is no
   tighter than `agent` or `agent-full-access`; it is kept because each
   write outside the project and each use of the network should still
   show up as a request in the session's log, which a mode with more
   access is not expected to give (not checked). There is no
   `--codex-args`. Roles on Codex on different models share one harness
   this way. `HarnessKind::Codex` is a role's kind only: `--harness`
   does not take it, and `init` refuses a Codex role without
   `--model-for` and `--context-window-for`, with `--endpoint-for`, and
   a run with every role on it, and warns for the builder
   (`role_harnesses::check_subscriptions`). Its model is named
   `codex/<id>`. What it needs of the machine is `~/.codex`, or an
   absolute `CODEX_HOME` (`agent_host::UserHome`), as its state folder,
   its `config.toml` and `AGENTS.md` protected, never `auth.json`, and
   `CODEX_API_KEY` and `OPENAI_API_KEY` dropped; a relative
   `CODEX_HOME`, which Codex would read from the project, is dropped
   too. All of that folder is writable in a sandboxed run, the sign-in
   and the user's other sessions included: Codex writes its refreshed
   sign-in, sessions and logs there, and narrowing it waits for a real
   session to show which paths it needs. The run's MCP servers go in
   `session/new`, set on its harness by the run's wiring. The adapter
   answers a prompt at the usage limit with the JSON-RPC error -32003
   and `data.resetsAt` in RFC 3339, which its profile reads; Codex's
   words alone, or a reset in another form, are not read until a real
   session shows them. (Amended after the run of 2026-12-12, which showed
   them: the real adapter sent an Internal error, -32603, with
   `data.codexErrorInfo: "usageLimitExceeded"` and Codex's message
   ending "try again at 11:44 PM.", and no `resetsAt`. The profile now
   reads `codexErrorInfo` on any code, keeps -32003, and takes the reset
   from `resetsAt`, else from that time in the machine's time zone,
   today's: Codex's binary writes a bare time (`%-I:%M %p`) for a reset
   on the same day and adds the date (`%b %-d`, an ordinal and `, %Y`)
   otherwise, so a dated reset, or any words but a time and a full stop
   after "try again at", is not read. A time more than five minutes past
   means Codex's clock or zone is not the machine's, and no reset is
   read either; the run then tries again (step 3). A time that comes
   twice, when summer time ends, is read as the second: an hour late at
   worst, where the first would wake the run early and rerun it every
   minute until the second. The zone comes from `jiff`, a new dependency
   of `tenaz-acp` with only the system time zone database: `time`'s own
   local offset refuses in a process with threads and cannot turn a
   wall-clock time back into an instant, `localtime_r` would need the
   unsafe code the workspace forbids, `date +%z` would start a process
   to read a clock, and `chrono` with `iana-time-zone` would bring a
   second date library where `jiff` reads the zone files itself. The
   profile takes the clock and zone as a field, so tests pin both.) Its
   reserve is the run's `harnessReserveTokens` until a real session
   measures Codex's own prompt. No flag turns off
   the user's own instructions, skills and MCP servers in `~/.codex`:
   the keys that would are not confirmed to pass through `CODEX_CONFIG`.
   The sign-in check is the port `SignInCheck`, with the fake `SignedIn`
   and the adapter `VendorCli`, which runs `codex login status` without
   the variables the agent drops. The runner asks it once per
   subscription agent before the first session
   (`Runner::agents_signed_in`), and stops the run unless the answer is
   a ChatGPT sign-in: an API key would bill per token, against this
   ADR's premise. `codex-acp` was not installed where this step was
   built, so its real check was a known gap; the runs of 2026-12-11 used
   the user's `codex login`, and the words for an API key are still
   unchecked (`docs/COMPATIBILITY.md`).
5. The Claude Code and Gemini CLI profiles, each with its terms read and
   a real run written up.

Dropped from B while building it:

- `--<kind>-cli` and `--<kind>-args` for a role's harness: Codex's
  adapter takes its settings from each session's environment, and the
  sign-in check finds the vendor's CLI on `PATH`.
- `cli` and `cliVersion` in `roleHarnesses`, and `cli_version` in
  `tenaz status --json`: only the ACP program's version is pinned.
- `init` refusing `--thinking-for` on a subscription agent: Codex maps
  the level to its own reasoning effort.
- The sign-in check and the reserve as parts of `AgentProfile`: the
  check is the port `SignInCheck`, and the reserve is the run's.
- `RoleHarness.metered` in `run.json`: whether a role is unmetered
  follows from its kind.

## Out of scope

- A run where every role is on a subscription. Option E; `init` refuses
  it.
- Accounting for a subscription's quota across runs, or between a run
  and the user's own use of the same account at the same time. The user
  shares one quota with the run.
- Prompt templates of their own for a frontier agent. A role's prompt
  stays the one in `crates/cli/templates/`; the agent adds its own
  around it. Worth its own ADR if reviews show it matters (ADR 0012).
- Hiding the agent's credentials from the model. The agent reads them
  under the same sandbox policy as the model's shell, so
  `sandboxDenyRead` cannot cover them, and the model can read them as it
  can read the user's shell files (ADR 0049, Out of scope).

## Consequences

- An unattended run can review, split and replan with a frontier model
  on a subscription the maintainer already pays, while a local model
  builds.
- Those sessions are unmetered: no tokens, no cache share, no effort
  dial, no tool-call repair, and no turn or context rule during the
  session; only time, the loop rules (by aborting) and the agent itself
  bound it. The journal marks them `metered: false`.
- Those sessions are not clean as ADR 0019 means it: the vendor agent
  may read the user's own instructions, memories and plugins, as far as
  its flags cannot turn them off.
- Every session of the run, the local builder's included, can write the
  agent's state folders and read its credentials. The agent's
  configuration files are protected; on Linux, by putting them back
  after the session.
- The run's MCP servers (media tools, `--mcp`) are offered to a
  subscription agent in ACP's `session/new`, as to any ACP agent.
  Tested against a fake adapter only, a known gap until a run that
  offers MCP servers.
- The project's code and prompts leave the machine for those roles, as
  with a cloud endpoint. The README says so where it shows the flag.
- Each vendor's agent is a compatibility surface that changes with its
  releases. `run.json` pins the ACP program's version, not the vendor
  CLI's, and `docs/COMPATIBILITY.md` records the versions tested.
- A run can stop on quota. It blocks with a reason that names the role
  and the agent, not the engine, and resumes like any blocked run.
- The vendor's terms bind how its subscription is used. Tenaz runs the
  vendor's own agent, signed in by the user; the steps read those terms
  before building for them.
- What scripts read gains and loses nothing else: the new `HarnessKind`
  value `codex` in `roleHarnesses` (`claude` and `gemini` would come with
  step 5); `run.json`'s `roleHarnesses`, `harnessBins` and the parameter
  `quotaWaitMaxSec`;
  `tenaz status --json`'s `role_harnesses`; the journal's `harness`,
  `metered`, `quota-wait` record and the cause `agent`. In code,
  `SessionSpec`, `SessionEvent`, `ServedBy` and `AgentProfile` gain a
  field or a variant, and `tenaz_core::agent_host` and
  `tenaz_acp::AgentEnv` are new; `child_env::env_wrapper` becomes
  `env_wrapper_without`, and `agent::harness` takes the key variables
  (amended in step 2). `tenaz_core::quota`, `session::UsageLimit`,
  `RunError::QuotaExhausted`, `SessionEvent::QuotaExhausted`,
  `JournalRecord::QuotaWait`, `AgentProfile::usage_limit`,
  `AcpHarness::with_usage_limit`, `tenaz_acp::UsageLimitCheck` and the
  scripted harness's `quota` and `ScriptedQuota`
  are new; the `Clock` port gives the time itself (`now`), with
  `now_rfc3339` formatting it, and the RFC 3339 helpers are
  `tenaz_core::rfc3339`; `time` serializes with its RFC 3339 support
  (amended in step 3). `tenaz_core::role_harnesses`, `tenaz_acp::codex`,
  the `SignInCheck` port with `tenaz_core::sign_in`'s `SignIn` and
  `SignInError`, the adapters' `VendorCli` behind it, `RoutedHarness`,
  `HarnessError::UsageLimit`, `SessionEvent::ContextUsed`,
  `HarnessKind::ALL` and `HarnessKind::is_subscription` are new
  (amended after the push review). Nothing that scripts read is renamed
  or removed.
