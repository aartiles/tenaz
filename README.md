# Tenaz

Tenaz drives a local model through a coding agent until the goal passes its
checks. It does not trust the model: it writes a `verify` script first, every
small task gets a fresh session, and only work that passes `verify` and a
review is committed. A failed task is reverted and retried or split.

![A scripted tenaz demo run, then tenaz status](docs/demo/demo.gif)

A scripted run (`tenaz demo`, sped up 2x, output trimmed): no model and no
agent, but the real runner, `verify` and git commits.
[`docs/demo/demo.tape`](docs/demo/demo.tape) and `docs/demo/render.sh`
regenerate it.

Tenaz is built for machines that fit **one model at a time**: a laptop or a
single GPU running a local LLM. Long agent runs on that kind of hardware fail
in predictable ways: the context fills up, the engine runs out of memory or
restarts, the model loops on the same tool call, and an image or speech model
cannot be loaded next to the LLM. Tenaz handles those failures instead of
counting them against the work.

You can start a run yourself, or let a frontier agent such as Claude Code
or Codex hand it a long goal through Tenaz's
[companion skill](#delegate-from-another-agent) and check the result when
it is done.

### Real runs

Unattended runs on one Apple M5 Pro, each with its run sheet (what was
built, the checks, the engine numbers and what went wrong):

- [Wild West Showdown 3D](https://aartiles.github.io/local-model-benchmarks-site/runs/wild-west-showdown-3d-sushi-v124-tenaz/):
  a playable 3D game, Qwen 3.8 Flash Next on Sushi 1.2.4. Complete after
  104 hours, 575 sessions, 86 tasks.
- [Tenaz explainer](https://aartiles.github.io/local-model-benchmarks-site/runs/tenaz-explainer-sushi-v130/): a 45-second video
  with ComfyUI images, Qwen 3.8 Flash Next on Sushi 1.3.0. Complete after 12 hours, 54
  sessions, 15 tasks; one image slot missing.
- [Image landing, TensorFold](https://aartiles.github.io/local-model-benchmarks-site/runs/image-landing-tensorfold-native/): a
  product page with FLUX images, Qwen 3.8 27B. Complete in 3 h 49 min.
- [Image landing, mlx-serve](https://aartiles.github.io/local-model-benchmarks-site/runs/image-landing-mlx-serve/): the same goal
  with Qwen-Image 2.1 on the LLM's own server. Complete with one gap in
  3 h 22 min.

## How it works

```text
 goal ─▶ bootstrap ─▶ ┌─ build task ─▶ verify ─▶ review ─▶ commit ─┐ ─▶ final review ─▶ done
                      └──────────── retry, split, block or replan ◀──┘
```

You write the goal as a short brief. The **bootstrap** turns it into
numbered requirements, a `verify` script and a list of small tasks, in three
local sessions, one step each, unless an agent has already prepared valid
bootstrap files (see [Delegate from another agent](#delegate-from-another-agent)).
Each task then gets its own session: the agent builds it, Tenaz runs
`verify`, and a fresh session of the same model, or of the one
`--model-for` gives the reviewer, reviews the diff. A review asks for
changes only for a problem that matters for the requirements; a hole in a
task's own check that only a deliberate change opens is only a MINOR
finding, unless the spec asks for it, and a split or replan is told
not to write one into a card's acceptance (ADR 0056). A check's plumbing
(a process it leaves running that the next run reuses, replaces or
kills, a missing timeout on a rare path) is MINOR and no criterion too,
unless the spec asks for it, or it makes `verify` hang or flake, leaves
a new process on every run, or breaks or fools a later run (ADR 0057).
The reviewer of
a later attempt is given the earlier reviews: it checks those findings
first, and raises a new MAJOR finding only when a card criterion fails that
those rules do not make MINOR, the change broke something or weakened
a check, or a fix is wrong (ADR 0055). When neither a review nor its
one retry gives a verdict, `verify` alone decides, and the final
reviewer is told. A task that passes is committed; one that
fails is undone and retried, split into smaller tasks or marked blocked.
Its notes are kept, so a split knows what the failed attempts tried. A
builder that finds its task cannot pass without changing a check of a
done task says so in
`.tenaz/conflicts/<TASK>.md`; the task is blocked at once, and a replan
may add a card that amends those checks, judged against the spec (ADR
0009). The replan may also set the blocked task back to `todo`: it waits
until that card is built, then starts again with no attempts (ADR 0018).
A replan that reopens it with no such card is told, before it ends, that
Tenaz will block it again. A split or replan whose cards Tenaz would throw
away, such as a card amending a check no conflict names, is told why
before it ends and may fix them (ADR 0033). A conflict file left on an
attempt that passes does not stand: the builder is told before it ends,
and the reviewer is told too (ADR 0034).
Work too heavy for a session, such as a long render, is declared
by the builder in `.tenaz/jobs/<TASK>.json`; Tenaz runs it between
sessions, with the engine's memory freed where it can, for at most
`jobMinutes` (60), and the next session of the attempt reads how it went
(ADR 0010). When every task is done, a final review checks the whole goal
against the brief. It may add tasks for the loop to build, up to
`maxFinalCycles` (2) reviews, which `init --final-cycles N` changes; if
the last one still finds work missing, the run is complete with gaps,
and `tenaz run --reopen` builds the tasks it left `todo`, then reviews
once more (ADR 0052), or up to M times with `--reopen --final-cycles M`
(ADR 0053). A reopen never lowers the limit: a run that ended with
reviews left keeps them. A final review that does not complete the
run, and follows no task done since the one before, ends the run with
gaps, even with cycles left.

**`verify` decides when the work is done.** It is an executable at the
project root, in any language, that runs every check and ends its output
with a one-line JSON result. The bootstrap writes it as one small file with
a check that passes from the start, and each task adds the checks for what
it builds, as files in `checks/`. The model saying it is done counts for nothing; only `verify`
passing does. In an existing project it is a thin wrapper around the
project's own tests.

- **Fresh sessions, state on disk.** Every unit of work is a new agent
  session with a short context. The spec, task cards, notes and progress live
  in the project under `.tenaz/`, and every step is a git commit.
- **The runner decides, not the model.** Tenaz runs `verify` itself, commits
  or reverts, and decides when to retry, split a task, block or replan. An
  attempt that leaves fewer passing checks of other tasks than when the last
  task was done fails, so a check cannot be dropped to make a task pass.
- **Engine failures are not task failures.** A crash, a refused connection or
  a smaller context than expected is retried with backoff without charging
  the task. A reply cut at the output limit is the session's: it counts as
  an attempt, and the next session of the same role reasons at a lower
  effort (for a builder, the next builder, even on another task; a review
  in between does not take it). A request the engine refuses for what is
  in it (a 400 for a file it cannot decode) is not retried as it was: a
  fresh session goes on, told what was refused, up to the session's
  continuations. A request Sushi refuses because its output limit does
  not fit is sent again once with the limit that fits
  ([ADR 0046](docs/adr/0046-resend-a-request-with-the-output-limit-that-fits.md)).
  A harness that exits before it sends the engine anything
  (a broken harness installation, say) is rerun once; if the
  rerun does the same while the engine serves, the run blocks at once
  with `harness failed:` and the harness's stderr
  ([ADR 0037](docs/adr/0037-a-harness-that-never-reaches-the-engine.md)).
- **Watchdogs.** Loops, repeated calls, idle turns, huge outputs and
  sessions that reach their turn or context budget get a steering
  message first (fx and Pi; OpenCode and Qwen Code get none), then the
  session is stopped. A file written outside the project is logged and
  the session told so.
- **Resident models.** When the agent asks for an image, Tenaz unloads
  the LLM, runs the image model, frees it and reloads the LLM. With
  `--model-for`, every model named is loaded at once: Tenaz checks before
  the first session (loading what it can, as for `--model`) and frees and
  reloads them all around an image or a heavy job. With `--swap-models`
  it keeps one loaded at a time instead, and swaps to each session's
  model before the session opens. The agent's requests wait meanwhile
  instead of failing.
  See [Images](#images) for what that needs from your engine.
- **Pause and resume.** Ctrl-C pauses after the current session; run again
  to continue.

### Terms

- **Engine**: the server that runs the model and answers OpenAI-compatible
  requests (llama.cpp, LM Studio, Ollama, ...). Tenaz needs only that API
  to run; freeing memory for images needs more (see [Images](#images)).
- **Harness**: the coding agent Tenaz drives in each session: fx, Pi,
  OpenCode, Qwen Code, DeepSeek Harness (`dsh`) or any other ACP agent.
  Tenaz talks to all but Pi over ACP (the Agent Client Protocol) and to
  Pi over its RPC mode.
- **Brief**: the goal in your words, in `.tenaz/brief.md`. It does not
  change after `init`.
- **Task card**: one small task in `.tenaz/tasks/`, with the requirements it
  covers and the `verify` checks that prove it. Check IDs start with the
  task's ID (`T007.import-quoted-csv`); the bootstrap's start with `T000.`.
- **Blocked**: the run stopped on something it cannot get past by itself,
  such as a task that failed its retries and splits. `tenaz status` says
  why; fix the cause and run again with `--resume`.

## What you need

- macOS on Apple silicon or Linux x86_64, and `git`.
- **A coding agent** Tenaz can drive: [fx](https://github.com/vercel-labs/fx)
  or [Pi](https://github.com/earendil-works/pi), or, newer to Tenaz,
  [OpenCode](https://opencode.ai),
  [Qwen Code](https://github.com/QwenLM/qwen-code) or DeepSeek Harness
  (`dsh`).
- **An OpenAI-compatible engine** serving a model with tool calling:
  llama.cpp's `llama-server`, LM Studio, Ollama, vLLM, MLX's
  `mlx_lm.server`, TensorFold, Sushi or similar. A context window of 32k
  tokens is the practical minimum. Reasoning and prefix caching are checked
  before the first session.
- Optional: [ComfyUI](https://github.com/comfyanonymous/ComfyUI) for images.

How much memory depends on the model you choose, not on Tenaz.
[`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) lists what has been
tested and what has not.

Once Tenaz is installed, `tenaz doctor` checks all of this (git, the agent,
the engine and the model's context) and says how to install or fix what is
missing. It also lists the image engines it finds, which are optional.

## Install

With the install script, which puts `tenaz` in `~/.local/bin` and adds
that directory to your `PATH`. It needs no Rust:

```bash
curl -LsSf https://github.com/aartiles/tenaz/releases/latest/download/tenaz-installer.sh | sh
```

Open a new terminal afterwards, or run `source ~/.local/bin/env`. To leave
your shell profile alone, run the script with `TENAZ_NO_MODIFY_PATH=1`.

With Homebrew, on macOS:

```bash
brew install aartiles/tap/tenaz
```

The [releases page](https://github.com/aartiles/tenaz/releases) also has
the archive for each platform with its SHA-256 checksum. To check that
an archive was built from this repository by its release workflow
(optional; needs the GitHub CLI, logged in with `gh auth login`):

```bash
gh attestation verify tenaz-aarch64-apple-darwin.tar.gz --repo aartiles/tenaz
```

Or build from source with Rust 1.91 or later:

```bash
cargo install --locked --git https://github.com/aartiles/tenaz tenaz
```

Then try `tenaz demo` (below), and run `tenaz doctor` to see what else a
real run needs.

## Try it without a model

Right after installing, this shows a whole run in seconds. It needs
no agent and no engine:

```bash
tenaz demo
```

A scripted harness plays a fixed session script, with engine failures,
watchdog stops and a review rejection, against a real git repository in a
new `tenaz-demo` folder (`--project` picks another). The runner, the
`verify` script and the commits are the real ones. Then look at
`tenaz-demo/.tenaz/` and `git -C tenaz-demo log --oneline`.

`tenaz demo` is `tenaz init` with `--harness fake --model fake --provider
fake --set engineRetryBaseSec=0 --set capacityRetryWaitSec=0 --set
notify=false`, then `tenaz run`.

## Before a real run

> **By default Tenaz does not sandbox the agent.** The agent runs the shell
> commands and writes the files the model asks for, as your user, and Tenaz
> approves every permission request it makes; the project's `verify` script
> runs the same way. A model that misreads the goal can touch anything your
> user can. `init --set sandbox=true` limits that: see [Sandbox](#sandbox).
> Either way, run Tenaz in a container, a VM or a user account that holds
> nothing you would miss, and do not point it at a brief or a repository you
> do not trust. While a run works, the engine proxy and the media MCP server
> listen on `127.0.0.1` without authentication, so any local process can
> reach them. See [`SECURITY.md`](SECURITY.md).

> **Tenaz commits to the project's repository.** Every step of a run is a
> commit, and a failed attempt is undone with `git reset --hard` and
> `git clean -fd`, which deletes untracked files that are not ignored. So
> in a repository that already has commits, the run never touches your
> checkout: it works on a branch `tenaz/<goal>` in a worktree next to it.
> See [Where the run works](#where-the-run-works).

## Run it on a real goal

Write the goal in a brief of one page or less. Say what a person can run and
see when it is done, what must not change, how the project is built and
tested today, and any constraint the code does not show. Leave out the plan:
Tenaz makes its own. Goals that can be checked by running the program suit
it best; a run takes hours.

1. Start your engine with a model loaded, then create the project:

   ```bash
   tenaz init
   ```

   It asks what to build, finds the coding agents on your `PATH`, the
   engines on their usual ports with the models they serve and their
   context windows, and ComfyUI when it runs. It shows what it found,
   prints the same setup as a `tenaz init` command line for next time, and
   creates the project.

2. From the project directory, start the run:

   ```bash
   tenaz run
   ```

   It probes the engine, then works until the goal is met or a task blocks.
   Do not start background processes from inside the project while it
   runs: after each session Tenaz stops what was started there detached
   (`code .`, a new tmux server, `nohup setsid ...`) or left by a shell
   that has exited (`npm run dev &`), as it does what the agent leaves
   running
   ([ADR 0039](docs/adr/0039-stop-what-an-agent-session-left-running.md),
   [ADR 0051](docs/adr/0051-stop-what-was-left-in-a-group-whose-leader-is-gone.md)).

3. From another terminal, check on it:

   ```bash
   tenaz status
   ```

   `tenaz watch` follows it session by session instead. Each session's
   prompt, events (Pi's own records with Pi) and, with an ACP agent (fx,
   OpenCode, Qwen Code), the model's reasoning are kept in the run's
   private folder (`<label>.prompt.md`, `.rpc.jsonl`, `.thinking.md`),
   in the git directory: `tenaz status` names it, and
   `tenaz status --json` has it as `private_dir`.

4. When the run is done (or stopped), turn it into something to review:

   ```bash
   tenaz finish
   ```

   This creates a branch in your repository, named after the goal, with the
   project's changes as one commit and without `.tenaz/`. Nothing is pushed.

## Delegate from another agent

A frontier agent (Claude Code, Codex and the like) can hand a long goal to
Tenaz, keep working on other things, and check the result when the run is
done. The frontier agent inspects the project, writes the brief, runs
`tenaz init`, and prepares the bootstrap in the worktree `init` prints:
`.tenaz/spec.md`, `.tenaz/map.md`, executable `verify` (`.tenaz/verify` in
an existing project), `.tenaz/notes/BOOTSTRAP.md` and `.tenaz/tasks/*.md`.
Before sizing cards it reads the builder's model and context budget with
`tenaz status --project <worktree>`. Cards pin files, interfaces, decisions,
dependencies and acceptance checks so the local model can build them.

Then it starts `tenaz run --project <worktree>`. Tenaz performs preflight
and validates every bootstrap step; valid steps need no local bootstrap
session. An invalid step follows the normal local repair path and can
block. No ledger edits or extra flags are needed. Leave the files unwritten
to keep the local bootstrap flow. The frontier agent reviews the result.

The initial `verify --all` must pass twice with identical final JSON,
and leave the files git tracks or does not ignore as it found them (ADR
0035). It checks only a real baseline: existing tests or tooling smoke
checks.
It does not prove future requirements. Builders add those checks as they
implement each task; do not use placeholder checks that always pass.
The handoff has been tried with real tools; full completion and any benefit
to construction remain [unverified](docs/COMPATIBILITY.md#known-gaps).

Tenaz ships a companion [Agent Skill](skills/tenaz/SKILL.md) for that.
It tells the agent how to install and set up Tenaz with `tenaz doctor`,
when to delegate and when not to, how to write the brief and bootstrap,
how to start and follow the run, and how to check the result before
reporting it. Install
it with [skills](https://skills.sh), which asks which agents to add it to:

```bash
npx skills add aartiles/tenaz
```

Or take the copy that matches your `tenaz` binary; for Claude Code:

```bash
mkdir -p ~/.claude/skills/tenaz && tenaz guide > ~/.claude/skills/tenaz/SKILL.md
```

Then ask the agent to hand the goal to Tenaz. Scripts can use the same
interface the skill relies on:

- `tenaz --help` gives the workflow and a non-interactive example.
- `tenaz run` exits with 0 when the goal is met, 3 when it completes with
  gaps, 4 when it is blocked and 5 when it pauses; 1 is an error.
- `tenaz status --json` prints the phase, the state (`running`, `paused`,
  `blocked`, `interrupted`, `complete`, `complete_with_gaps`), the block
  reason, the tasks, the prompt cache share (`null` when the engine does
  not report it) and the private folder (`private_dir`) as one JSON
  object.

## Reference

### The commands

- `init` creates the project (or uses the directory you point it at),
  writes the goal to `.tenaz/brief.md`, adds the working protocol
  (`.tenaz/protocol.md`) and role prompts (`.tenaz/prompts/`), pins the
  model (and any `--model-for` role models), the agent, how to start the
  engine and the run parameters in `.tenaz/run.json`, and makes the first commit. Everything it writes is
  under `.tenaz/`, with its own `.tenaz/.gitignore`; the project's
  `AGENTS.md`, `CLAUDE.md` and `.gitignore` are left as they are. The
  wizard looks for engines on Sushi's port 12345, mlx-serve's 11234,
  llama.cpp's 8080, LM Studio's 1234, Ollama's 11434 and vLLM's 8000. It
  offers an image tool when one of those engines, or a server on 1337
  (Atomic Chat), lists an image model, the LLM's own engine first, and
  otherwise when ComfyUI answers on 8188.
- `run` reads all of that from `run.json`. A launch flag given to `run`
  (`--comfyui`, `--engine-start`, ...) replaces the pinned value and is
  saved. `--resume` continues a blocked run after you have fixed what
  blocked it; a run blocked with no task ready gets a replan again.
  `--reopen` continues a run that ended `COMPLETE_WITH_GAPS` with tasks
  still `todo`: the loop builds them, then one more final review decides,
  and the journal records `run-reopened`. `--reopen --final-cycles N`
  grants up to N more final reviews instead; the loop builds what each
  but the last adds. A reopen never lowers the limit: a run that ended
  with reviews left keeps them
  ([ADR 0053](docs/adr/0053-grant-several-final-cycles-at-once.md)).
  It is refused for a complete run, for one with no task to build, and
  for one that has not ended (`--resume` continues a blocked run). A
  second `run` on a project that is already running is refused.
- `status` reads files only and is safe while a run works.
- `watch` follows the run as it works, session by session: with
  `--level summary` the run log only, with `actions` (the default) also each
  tool call and model reply on one line with the context it used and the
  decode speed, with `full` whole replies and the start of tool results, and
  with `debug` the harness's own log too. It reads files only; Ctrl-C stops
  watching, not the run.
- `finish` creates a branch in your repository (named after the goal, or
  `--branch`) with one commit on top of the commit the run started from:
  the project's changes, without `.tenaz/`. One commit, because the run's
  own history interleaves bookkeeping with steps that later steps rework;
  that history stays on `tenaz/<goal>`. `--remove-worktree` then removes
  the worktree (its uncommitted `run.json` and journal go with it).
- `params` lists the run parameters that `--set key=value` overrides.

### Where the run works

In a repository that already has commits, `init` creates a branch
`tenaz/<goal>` from your HEAD and checks it out in a worktree next to the
repository (`../<repo>-tenaz-<goal>`; `--worktree` and `--name` change
them). It records the starting branch and commit in `.tenaz/run.json`, and
the run works there. `run` and `status` say where, and point to the
worktree when started from your checkout. `init` refuses a tree with
uncommitted changes rather than leave them behind; an untracked
`.tenaz/brief.md` is taken as the brief.

`--in-place` makes the run commit on your current branch instead, and its
first commit takes everything uncommitted (`git add -A`). A new or empty
directory becomes a new repository.

### Without questions

Every answer has a flag, and `init` with `--model` asks nothing, for
scripts and CI. With llama.cpp's server on its default port:

```bash
tenaz init --project my-goal --brief brief.md --model my-model --base-url http://127.0.0.1:8080/v1 --context-window 65536
```

`--model-for ROLE=ID` gives one role another model, for example
`--model-for reviewer=Qwen3.8-27B` to have the diffs reviewed by another
model family; the other roles keep `--model`. Repeat it for more roles
(bootstrap, builder, reviewer, split, replan, final-reviewer), and add
`--context-window-for ROLE=N` when that model's window is not
`--context-window`; roles that name the same model get the same window.
The engine serves every model named, all loaded at once. When they do
not fit in memory together, add `--swap-models` (with `--engine
load-api`, as for Sushi and mlx-serve): Tenaz keeps one loaded at a time
and, before each session, unloads the others and loads that session's
model. Each review then costs two loads, to the reviewer's model and
back. At every `tenaz run` start it loads each model once, alone, so one
that will not load stops the run at once. `tenaz run --no-swap-models`
goes back to keeping them all loaded. With `--harness pi`, the run's
`models.json` lists every model named, and a role's window and inputs
come from your `~/.pi/agent/models.json` when it lists the model. See
[ADR 0011](docs/adr/0011-a-model-per-role.md) and
[ADR 0015](docs/adr/0015-swapping-role-models.md).

A role can also be served by an endpoint other than the engine, such as
a cloud API: `--endpoint cloud=https://api.example.com/v1` declares it,
`--endpoint-key cloud=CLOUD_KEY` names the environment variable that
holds its key (read by both `init` and `run`; sent as `Authorization:
Bearer`, the only scheme supported), and `--endpoint-for reviewer=cloud`
gives it the role, which needs its own `--model-for` and
`--context-window-for`. The URL is `https://`, or plain `http://` to
this machine alone (`localhost` or a loopback address, not a
`.localhost` name), with no user info, query or fragment: `init` refuses
any other, so the key never crosses the network unencrypted.
`run.json` keeps the variable's name, never the key, and `tenaz status`
shows the roles and their endpoints. Such a role's model is never loaded,
unloaded or swapped for on the engine, and `--swap-models` counts only
the models the engine serves. The project's code and prompts leave the
machine for such a role, and a cloud API charges for every session.
Before the first session `tenaz run` asks each endpoint for its models
with its key, and stops when one is not reached, refuses the key or
does not list its role's model. One run has reviewed with Haiku 5.5
on Anthropic's API while a local model built; no other cloud API has
been tried. See [COMPATIBILITY](docs/COMPATIBILITY.md) and
[ADR 0049](docs/adr/0049-an-endpoint-per-role.md).

`--harness-for ROLE=HARNESS` runs one role in another agent than
`--harness`, for example `--harness pi --harness-for reviewer=opencode`
to build in Pi and review in OpenCode. Give that agent's executable with
its own flag (`--opencode-bin`) when it is not on PATH; `init` pins its
version and `tenaz run --opencode-bin` replaces the pinned path. Repeat
it for more roles; roles on one agent share it. Any agent but `fake` and
the run's own can be given, and each must see the `--mcp` servers.
Without a proxy feed of its own, each agent's summary request is
refused as the run's is (Qwen Code and dsh). `tenaz status` names the
roles with an agent of their own, and the journal names it on each of
their sessions. When such an agent cannot open a session, the run
blocks; fix it and `tenaz run --resume`. An agent at its usage limit
is handled as in a session (see Codex below). Tried in real runs with
Codex roles; other agents only with the scripted harness (see Known
gaps in [COMPATIBILITY](docs/COMPATIBILITY.md)).

A started run can move a role: `tenaz run --harness-for ROLE=HARNESS
--model-for ROLE=ID --context-window-for ROLE=N` re-pins it with
`init`'s checks, for example to take the reviewer out of Codex when
its quota runs short. `--model-for` alone keeps a role's harness,
`--harness-for` alone gives it the run's model, and the run's own
harness or model brings it back (`--harness-for reviewer=opencode` on
a run in OpenCode). A model with no window takes the one another role
pins for it, else Pi's `models.json` or the run's, and a role on an
endpoint keeps a model and window of its own. `tenaz run` prints each
move once it is saved, and refuses one while another run works on the
project. A move is saved in `run.json`, the journal records
`roles-changed` with each role's harness, model and window before and
after, and the session records' `harness` and `model` say where each
session ran (ADR 0057). No real run has moved a role yet.
See [ADR 0054](docs/adr/0054-a-harness-per-role.md).

`--harness-for ROLE=codex` runs a role in OpenAI's Codex CLI on your own
ChatGPT subscription, for example the planning roles and the final
reviewer while a local model builds and reviews each task:

```bash
npm install -g @openai/codex @agentclientprotocol/codex-acp
codex login
tenaz init --project app --model qwen3.8-27b \
  --harness-for bootstrap=codex --model-for bootstrap=gpt-5.5 \
  --context-window-for bootstrap=400000 \
  --harness-for split=codex --model-for split=gpt-5.5 \
  --context-window-for split=400000 \
  --harness-for replan=codex --model-for replan=gpt-5.5 \
  --context-window-for replan=400000 \
  --harness-for final-reviewer=codex --model-for final-reviewer=gpt-5.5 \
  --context-window-for final-reviewer=400000
```

That is the set to start from (ADR 0057). The Pocket Roads run of
2026-12-12/14 also had the per-task reviewer in Codex. 173 of its 208
Codex sessions were per-task reviews. The run used most of a 5-hour
quota and left 7 % of the weekly one. The set above would have needed
about 35 sessions plus the final reviews.

A per-task reviewer on the local model shares the builder's blind
spots, and misses what only Codex caught: 17 of the 112 Codex reviews
read back found a real bug or an unmet requirement. `verify` and the
final review in Codex stand behind it. When your quota allows, add
`--harness-for reviewer=codex --model-for reviewer=gpt-5.5
--context-window-for reviewer=400000`.

Tenaz starts Codex's ACP adapter (`--codex-bin` when `codex-acp` is not
on PATH) with your own `HOME`, so it uses your sign-in; Tenaz never
signs in, and never reads or copies `~/.codex/auth.json`. The role needs
Codex's model id and its window; it cannot also have an
`--endpoint-for`, and at least one role must stay on the local model.
Its sessions are not metered: their tokens count against your
subscription, not the run. Each session record still has the tokens
Codex says the session spent, as its `usage` with `metered: false`.
Each session works in the project as any
agent does, and should ask Tenaz before it writes outside the project or
uses the network (not yet seen: the two runs in this mode made no such
request), which Tenaz allows as it allows any agent's request (see
[Before a real run](#before-a-real-run)). Its thinking level
(`--thinking-for`, else `--thinking`) is Codex's reasoning effort (`max`
is its `xhigh`); `off` leaves Codex's own effort. The project's code and
prompts go to OpenAI for that role. Codex may also read your own
`~/.codex/AGENTS.md`, skills and MCP servers. Every session of a
sandboxed run can write `~/.codex` and read your sign-in there. Codex
starts without `CODEX_API_KEY` and `OPENAI_API_KEY`, so it never bills
per token, and without a relative `CODEX_HOME`, which it would read from
the project. When Codex says it reached your subscription's usage limit
and when the limit resets ("try again at 11:44 PM", read in this
machine's time zone), the run waits until a minute past it and reruns
the session; with no reset it tries the session again every 15 minutes,
the last time at the bound. When the waits of one session would add up
to more than `--set quotaWaitMaxSec` (six hours by default), it blocks
as `quota exhausted` and `tenaz run --resume` starts it again. Before
the first session, `tenaz run` asks `codex login status` (so `codex`
must be on PATH) and stops unless you are signed in with ChatGPT, not
with an API key. Codex's terms bind this use: it runs as you, signed in
by you. Tried against a fake adapter and in three real runs with
`codex-acp` 2.13.0 (see Known gaps in
[COMPATIBILITY](docs/COMPATIBILITY.md)).

`--thinking LEVEL` sets how hard every role reasons (default `medium`;
`off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`), and
`--thinking-for ROLE=LEVEL` gives one role its own, for example
`--thinking-for reviewer=high --thinking-for builder=low` to judge at
`high` and build at `low`. Repeat it for more roles; the others keep
`--thinking`. Each session's agent is configured with its role's level,
and the engine proxy asks for that level's reasoning effort when the
agent sends none. With fx, OpenCode and Qwen Code, `off` only means no
effort is asked for: an engine that thinks by default still thinks.
Pi at `off` sends what its thinking map says for `off`; engines name it
`off` (Sushi) or `none` (Splash), and when the engine refuses one, the
proxy sends the request again with the other and keeps it for the run
([ADR 0048](docs/adr/0048-send-a-refused-off-again-with-the-other-word.md)).
`tenaz status` names the roles with a level of their own. See
[ADR 0042](docs/adr/0042-a-thinking-level-per-role.md).

`--vision` says the model reads images. `--set key=value` overrides a
parameter; `tenaz params` lists them. Whatever its model, the diff a
reviewer is shown takes at most `diffShare` (0.25) of the reviewer's
context budget, under the engine's capacity cap when there is one,
counted at 3 bytes per token, and never more than `diffLimitBytes`
(40000 bytes). Before each session Tenaz estimates its
first request, the prompt at 3 bytes per token plus
`harnessReserveTokens` (8192) for the harness, and blocks the run when it
is over the budget of the role's model; see
[ADR 0012](docs/adr/0012-prompts-that-fit-their-model.md). Tenaz
does not set the sampling temperature, so each engine uses its own
default; `--set temperature=0` pins it for the run (through the proxy),
which makes runs on different engines comparable. The proxy removes the model's
earlier reasoning, so it does not fill the window
([ADR 0023](docs/adr/0023-send-only-the-last-reasoning.md)): once more
than `pastReasoningTokens` (8192) of it is kept before the newest
assistant message, all but the newest one's goes in one step, so the
engine's prefix cache breaks once per step, not every turn
([ADR 0028](docs/adr/0028-remove-past-reasoning-in-steps.md)).
`--set pastReasoningTokens=0` removes it every turn, and
`--set keepPastReasoning=true` sends it all.
One reply, reasoning included, may have 16,384 tokens; a reply cut there
loses its work, and the next session of its role reasons at a lower
effort. `--set maxOutputTokens=65536` raises the limit for every role and
harness, for a model whose reasoning needs it
([ADR 0041](docs/adr/0041-a-run-parameter-for-the-output-limit.md)).
The reply shares the window with the session: `init` and `run` refuse a
limit that leaves a role's model no room for a prompt, warn when a
session at its context budget would leave less than the limit (with the
`contextBudget` or the limit that keeps the room: 0.50, or 45,876 tokens,
for 65,536 of 131,072), and a prompt must fit what the limit leaves.
A video file the agent read reaches the engine as a note that says to
read it as frames, since the local engines do not decode video files
([ADR 0024](docs/adr/0024-a-note-in-place-of-a-video-file.md)).

A session's turns are watched as well as its context. A builder,
bootstrap, replan or split session is told to wrap up at `turnBudget`
turns (40) and stopped at `turnAbort` times that (1.5, so 60). A builder
or bootstrap session that wrote a project file in its last
`turnWriteWindow` turns (5) at that stop runs on, told so once, until
that many turns pass without such a write, and is stopped at
`turnCeiling` times its budget (2.0, so 80) whatever it does. Only
write tool calls that succeed count: not the handoff notes under
`.tenaz/`, not files a shell command changed, and in a sandboxed run not
a file named by its absolute path
([ADR 0044](docs/adr/0044-let-a-writing-session-run-past-the-turn-stop.md)).
`--set turnWriteWindow=0` stops every session at `turnAbort` again. The
planners are told both budgets and size cards to fit them. A card can
give its builder another budget with `budget: {turns: 30}`. A reviewer
gets 25 turns and the final review 60; those do not change with
`turnBudget`, but `turnAbort` sets their stop too. A builder or
bootstrap session stopped this way is continued by a fresh session,
without charging the task an attempt; these continuations share
`contextContinuations` (3) with context stops. The context guard usually
stops a session first; the turn budget bounds the sessions that reach
their context budget slowly, such as one that adds little context each
turn or one with a large window. See
[ADR 0036](docs/adr/0036-keep-the-turn-budget-and-make-its-stop-a-parameter.md).

Every session that continues stopped work (after a context or turn stop,
or a refused request or image) is told what the sessions before it on the same
work did, from their tool calls and replies: the files their write tools
wrote, the last `verify` or test command with the end of its result, and
the last words, in at most 2 KB
([ADR 0045](docs/adr/0045-tell-a-continued-session-what-the-stopped-one-did.md)).

### Pi instead of fx

`--harness pi` uses Pi instead of fx. Pi needs no setup of its own: like
fx, it runs with a configuration Tenaz writes for the run, so the engine
and model are the same answers or flags. When your `~/.pi/agent/models.json`
lists the model, the wizard offers it and the run keeps its settings there
(API key, thinking map); the file is only read.

### OpenCode or Qwen Code

`--harness opencode` and `--harness qwen` drive OpenCode and Qwen Code
over ACP, as fx is. Each runs in a `HOME` of its own in the run's
private folder, with a configuration Tenaz writes for each session's
model, so your own settings, plugins, MCP servers and memories stay out of
the run ([ADR 0019](docs/adr/0019-opencode-and-qwen-code.md)). fx,
OpenCode, Qwen Code and dsh each get your Playwright and npm caches
(`PLAYWRIGHT_BROWSERS_PATH`, `npm_config_cache`), since `verify` runs
with your own `HOME`. Qwen Code's memory and chat recording are turned
off, and the context files it reads from its `HOME` are removed before
each session, so every session starts from the plan and the repository
alone. Neither takes a steering message:
a watchdog stops the session without one. On its first run OpenCode
installs its plugin package (about 60 MB) into that `HOME`, from npm's
cache when it is there. Each has been tried in one real run, much less
than fx and Pi; see [Compatibility](docs/COMPATIBILITY.md).

### DeepSeek Harness

`--harness dsh` drives DeepSeek Harness (`@deepseek-ai/dsh`) over ACP
(`dsh --profile acp`); `--dsh-bin` names its executable, for example
`~/.local/dsh/node_modules/.bin/dsh`. The wizard and `tenaz doctor` do not look for it, since
another program is called `dsh` too. It runs with `HOME` and `DSH_HOME`
under `dsh-home` in the run's private folder, and Tenaz writes a patch there for each
session's model that points dsh's `acp` profile at the engine proxy
instead of DeepSeek's own service and turns off dsh's own automatic
compaction, so Tenaz's context budget ends a session; a summary request
dsh still sends is refused and ends the session (ADR 0030).
dsh does not ask before its tool calls, and the media tools and pinned
skills are not offered to it yet.
The thinking level (each role's, with `--thinking-for`) maps to its
reasoning effort (`high` and above are its `xhigh`).
It has finished two runs with Qwen3.8-Flash-Next on Sushi, the longer
one a 19-hour game brief; pass `--vision` for it to read images. See
[Compatibility](docs/COMPATIBILITY.md).

### Any other ACP agent

`--harness acp --acp-bin <command>` runs any agent that speaks ACP;
`tenaz run --acp-args "<args>"` gives the arguments that put it in ACP
mode, and `<command> --version` must answer. Before each session Tenaz
writes `acp-session.json` in the run's private folder and passes its path in
`TENAZ_AGENT_SESSION`: the engine's base URL (the proxy), the session's
model, its context window, output limit and inputs, the reasoning effort
of the session's role and the media MCP servers. A small script reads it, configures the agent
and starts it. Tenaz isolates nothing here: the agent keeps your `HOME`,
your settings and its memory, so a run on it is only as reproducible as
your script makes it ([ADR 0027](docs/adr/0027-acp-agents-behind-one-trait.md)).

### Images

The agent gets an image tool from one of two kinds of image engine:

- **A server with the OpenAI Images API** (`POST /v1/images/generations`),
  as several MLX servers, LocalAI and Atomic Chat serve it:
  `--images http://127.0.0.1:1337/v1 --image-model <model>`. No workflow
  is needed.
- **ComfyUI** with an API-format workflow:
  `--comfyui http://127.0.0.1:8188 --workflow default=txt2img.json`.

When the image API is on the same server as the LLM, that server holds
both models and Tenaz leaves the LLM loaded. Otherwise Tenaz does not
assume the LLM and the image model fit in memory together.
Before each image it frees the LLM, and after it loads the LLM again. The
OpenAI API has no standard way to unload a model, so how Tenaz does that
depends on the engine:

- **An engine with a load and unload API** (`/v1/load-model` and
  `/v1/unload-model`, as Sushi and mlx-serve have). Tenaz uses it
  (`--engine load-api`; `sushi`, its earlier name, still works); `init`
  detects it from the engine's answers.
- **Any other engine** (`--engine generic`). Give Tenaz two
  commands at `init`, or let the wizard ask for them:
  - `--engine-stop` frees the memory, for example by stopping the engine's
    process. Tenaz runs it, then waits until the model is no longer listed
    at `/v1/models` (or the engine stops answering).
  - `--engine-start` brings the engine back with the same model (with
    `--model-for`, every model of the run). It must return once the engine
    is launched, so start a server process in the background. Tenaz runs
    it once when the engine does not answer or has none of the models
    loaded, then waits up to 20 minutes for them to be listed again. An
    engine that has only some of them loaded is running, so it is not
    started a second time: `tenaz run` names the missing ones.

  Both are whole command lines, run as your user. Without both, the LLM
  stays loaded and serving while the image renders, so the memory has to
  hold the two models together.

### 3D

`--meshes http://127.0.0.1:11234/v1 --mesh-model <model>` gives the agent
`generate_3d`, which turns a picture of one object into a 3D mesh (GLB)
through mlx-serve's `POST /v1/3d/generations`, with models such as Idol
or TRELLIS.2 ([ADR 0020](docs/adr/0020-a-3d-tool.md)). The agent names a
PNG or JPEG inside the project and where to write the `.glb`, also inside
the project, and may set `resolution`, `seed`, `steps` and `mode`.
TRELLIS.2 needs a cutout whose alpha is the object; Idol cuts the object
out itself. A call frees the LLM first, as an image does, frees the 3D
model after it (`/v1/unload-model`), and is limited
by `--media-timeout` (1800 s by default): TRELLIS.2 at 1024 took about
7 minutes on an M5 Mac. A run may have an image engine, a 3D engine or
both, on the same server or not. Pi gets no media tools.

### MCP servers of your own

`--mcp name=url` offers the agent an MCP server you run, over HTTP: for
example Blender Lab's server for a running Blender, `--mcp
blender=http://127.0.0.1:9191/`. Repeat it for more servers. `init` pins
them; `tenaz run --mcp` replaces them and `tenaz run --no-mcp` drops them
([ADR 0032](docs/adr/0032-mcp-servers-of-your-own.md)). You start and stop
the server; Tenaz only passes its address on. fx, OpenCode, Qwen Code and
`--harness acp` get them; `init` and `run` refuse them with Pi or
dsh. fx allows each call `--media-timeout` (1800 s by default); the
limit is written for OpenCode and Qwen Code too, but not checked there
(see Known gaps in [COMPATIBILITY](docs/COMPATIBILITY.md)). A call does
not free the LLM, as an image does.
`verify` sees only files, so when the server keeps state, such as
Blender's scene, have the brief ask for it to be saved to a file
`verify` checks.

For Blender, install the add-on from Blender Lab's `mcp-<version>.zip`
(`blender -c extension install-file mcp-1.0.3.zip --repo=user_default
--enable`) and its server from `blender-<version>.mcpb` (a zip; `uv tool
install` on its folder), then start both:

```bash
blender -b --online-mode -c blender_mcp
```

```bash
blender-mcp --transport http --port 9191
```

### Protocol, prompts and skills

The protocol in `.tenaz/protocol.md` and the prompts in `.tenaz/prompts/`
are plain Markdown in your project; edit them to change how the agent works.
Every session's prompt starts with the protocol, so it does not depend on
the agent finding a context file. The project's own `AGENTS.md` or
`CLAUDE.md`, which agents such as Pi load by themselves, still apply to how
the code is written; where they disagree with the protocol about how the
work is done (commits, branches, scope), the protocol wins. Sessions may not
edit either file. `bootstrap.md` has a `## Step N` section for each
bootstrap step; a session gets the common part and its own step.

The protocol names the run's `verify` time limit, `verifyTimeoutSec`
(`tenaz params` shows the default; `init --set` changes it), so the
checks a session writes fit the limit the run enforces.

A run keeps the protocol and prompts it was started with. After updating
Tenaz, `tenaz run --resume --refresh-templates` gives a started run the new
ones.

Skill directories passed with `--skill` at `init` are pinned read-only into
`.tenaz/skills/`, and are the only skills the agent is offered; `--set
agentSkills=true` also lets it load the ones it finds by itself. fx 0.0.14
can still find and load the skills in the folders above the project; see
[Known gaps](docs/COMPATIBILITY.md#known-gaps). OpenCode is refused every
skill but the pinned ones; Qwen Code loads only its user-level skills,
which are the pinned ones. Both run in a `HOME` of their own, so with
`agentSkills=true` they add the project's skills (and Qwen Code its
bundled ones), not your own. dsh is offered no skills, and an agent
under `--harness acp` keeps your `HOME`, so it may load your own.

### Sandbox

With `--set sandbox=true` at `init` (or `"sandbox": true` in the params of
`.tenaz/run.json`), the agent and `verify` run in an OS sandbox: Seatbelt on
macOS, Landlock on Linux (5.13 or later). Nothing to install. Everything
they start inherits it.

- They can write only to the project, its git directory (for a worktree,
  the repository's shared `.git` too), the temporary directories, on macOS
  the per-user cache (`getconf DARWIN_USER_CACHE_DIR`, where Metal keeps
  its shaders), `/dev` and the existing directories in `sandboxAllowWrite`
  (by default the package caches `~/.cargo/registry`, `~/.cargo/git`,
  `~/.npm`, `~/.cache` and `~/Library/Caches`). Writing elsewhere fails
  with `Operation not permitted`.
- They cannot change what Tenaz runs or trusts outside the sandbox: the
  git hooks and config, a worktree's `.git` file and `.tenaz/run.json`. On
  macOS the sandbox refuses those writes. Landlock cannot refuse a path
  inside a directory it lets a process write to, so on Linux Tenaz puts
  them back after every session and every `verify` run, before it runs git
  again, and says so in its log. It does that on macOS too.
- They cannot read `sandboxDenyRead` (by default `~/.ssh`, `~/.aws`,
  `~/.gnupg`). On Linux the names of the files there stay visible.
- The network is not limited yet.

Both lists are comma-separated, with `~` for your home directory:
`--set sandboxAllowWrite=~/.cargo/registry,~/.m2`. `run` checks the sandbox
by starting a program in it before the first session and stops with the
reason when it cannot, for example when Tenaz itself already runs in a
sandbox on macOS. The sandbox reduces what a mistaken model can damage; it
is not a boundary against a hostile brief or repository.

Without the sandbox (the default), Tenaz still looks at the file each
write tool names. When it is outside the places above, the write goes
ahead, and Tenaz names the file in `orchestrator.log` and in the session's
journal record (`outside_writes`), and tells the session once that its
files belong in the project. A bootstrap step whose files are then missing
says where they went. Writes from shell commands are not seen (ADR 0008).

The run keeps its own files out of the project, in a private folder in
the git directory: `.git/tenaz/`, or `.git/worktrees/<name>/tenaz/` of
the repository for a run in its own worktree. There are the run log
(`orchestrator.log`), each session's prompt and logs, the engine requests
(`requests.jsonl`), the memory samples, the run lock and each harness's
own files. Commands that clean the project (`rm -rf .tenaz`,
`git clean -fdx`) do not reach it. `.tenaz/private/` is still there, out
of git, for the agent's temporary files and the media tools' outputs;
removing it loses nothing of the run's
([ADR 0040](docs/adr/0040-keep-the-private-folder-in-the-git-directory.md)).
`tenaz run` moves the folder of a run started by an earlier version out
of `.tenaz/private/` before it resumes it, and says so in
`orchestrator.log`.

Neither mode stops a command that names the private folder. When a
session removes it, Tenaz notices after the session: the journal records
`private-removed` with the session's label, `orchestrator.log` says so,
and Tenaz writes its prompt file there again. When the run lock's file
went, Tenaz takes the lock again when the session ends; if another
`tenaz run` took it before then, this run stops and leaves the run to
it. Each harness writes its own files there again
before its next session. The session's logs and what the harness kept
there are lost
([ADR 0038](docs/adr/0038-note-a-removed-private-folder.md)).

### In an existing project

This mode is experimental: it has been exercised with the scripted harness
only, not yet with a real model.

Pointed at a repository that already has commits, `init` sets
`existingProject=true` (override it with `--set existingProject=false`).
The run then treats the brief as a change to that project:

- `verify` is `.tenaz/verify`, a thin wrapper that runs the project's own
  tests and reports them in the `verify` format, so nothing is added at the
  root and the wrapper is not part of the change.
- Checks for new behaviour go into the project's own test suite, written
  like its existing tests, so they ship with the change; its existing tests
  are the bootstrap's `T000.` checks and must keep passing.
- Bootstrap maps only what the change touches and plans as few tasks as the
  change needs, instead of a skeleton and 6 to 40 tasks.
- The run works on its own branch in a worktree (see
  [Where the run works](#where-the-run-works)), and `tenaz finish` puts the
  change on a branch of your repository as one commit, without `.tenaz/`.

## How it compares

Model swappers such as llama-swap, Ollama's `keep_alive` or LM Studio's JIT
loading load models on demand, but know nothing of a goal or a task;
Tenaz's `--swap-models` swaps between sessions and journals each load. Loop
patterns such as Ralph keep an agent going, but assume the engine is always
there and count an engine failure as a task failure. Tenaz combines a
deterministic goal loop with one lease over every model the run uses.

## Documentation

- [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md): what is tested, known gaps.
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md): the crates and how they fit.
- [`CONTRIBUTING.md`](CONTRIBUTING.md): building, testing, conventions.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
