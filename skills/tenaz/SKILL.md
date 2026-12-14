---
name: tenaz
description: Delegate a long, verifiable coding goal to Tenaz, which validates your bootstrap and drives a local model session by session until the goal is met, on its own branch. Use when the user asks to hand work to Tenaz or to a local model, or to run a goal unattended for hours, and when they want to install Tenaz, set it up or check why it is not ready (tenaz doctor, tenaz demo); not for small edits or work that needs judgment at every step.
---

# Delegating a goal to Tenaz

Prepare the brief and bootstrap yourself, then let Tenaz run a coding
agent on a local model for hours to build the tasks, verify them and commit.
Tenaz can also plan with the local model when you leave the bootstrap to it.
You stay the one who decides what to build and whether the result is good
enough. `tenaz --help` has the commands, flags and exit codes; this
file is about the judgment around them. If a command named here is not in
`tenaz --help`, the installed Tenaz is older than this skill: tell the user
to update it the way they installed it.

## When to delegate

Delegate when the goal is long, can be checked by running the program, and
does not need a decision at every step: a feature with clear behaviour, a
port, a batch of similar changes, a test suite. Do the work yourself when it
is small, when it hinges on taste or on knowledge the brief cannot carry, or
when the user wants it now: a run takes hours and holds the machine's memory.

## Set it up

Do this once, and again whenever a run fails before its first session.

1. `tenaz --version`. If it is not found, give the user one of these and
   let them run it (it changes their machine):
   - `brew install aartiles/tap/tenaz` on macOS with Homebrew.
   - On Apple silicon macOS or Linux x86_64, the archive for their
     platform from the
     [releases page](https://github.com/aartiles/tenaz/releases), with
     its SHA-256 checksum.
     `gh attestation verify <archive> --repo aartiles/tenaz` checks it
     was built by the release workflow. They unpack it and put `tenaz`
     on their `PATH`.
   - `cargo install --locked --git https://github.com/aartiles/tenaz tenaz`
     with Rust 1.91 or later, on any platform.

   The README's Install section has every way, with what each needs. Do
   not download and run an install script yourself.
2. `tenaz doctor`. It checks git, a coding agent (Pi, fx, OpenCode or Qwen
   Code), an engine on the usual ports (`--base-url` adds another address)
   and a model with at least 32k tokens of context, prints `ok`, `check`
   or `missing` for each with the fix under it, and exits with 1 while
   something is missing.
   Its `images` line is optional: it names an image engine it found and
   the `--images` or `--comfyui` flags that give it to a run. Its `3d`
   line is optional too: a 3D model (Idol, TRELLIS.2) an engine lists,
   and the `--meshes` and `--mesh-model` flags that give the agent
   `generate_3d`, which turns a picture inside the project into a GLB.
   Work through the fixes in order:
   - git or the agent missing: the fix is an install command. Show it and
     ask before running it; installing software is the user's call.
   - no engine, no model, or too small a context: the user starts the
     engine, loads the model and sets its context (doctor names the
     setting for LM Studio, Ollama, llama.cpp and vLLM). Do not start,
     stop or reconfigure engines yourself.
   - `check` on the model means the engine does not report its context
     (Ollama): ask the user what it runs with, and pass it to `init` as
     `--context-window`.
   Run `tenaz doctor` again until it says Ready. Whether the model calls
   tools is checked by `tenaz run` before its first session, not here.
3. To show the user what a run looks like before the setup is done,
   `tenaz demo --project <empty scratch dir>` runs a scripted goal with no
   model and no agent in well under a minute. Put it outside the user's
   repository. It proves nothing about their engine or model.

For the `init` line, take the engine address and the model id from what
doctor found, or ask the user when it lists several. A person at a
terminal can instead run `tenaz init` with no `--model` and answer the
setup wizard's questions; you cannot, because it needs a terminal.

When the user wants another model for some roles, for example a reviewer
of another family, add `--model-for reviewer=<id>` (repeatable, one role
each) and `--context-window-for reviewer=<tokens>` when its window
differs; roles on the same model need the same window. The engine must
have every model named loaded at once, unless they do not fit together:
then add `--swap-models` (only with `--engine load-api`, Sushi or
mlx-serve), and Tenaz loads one at a time, swapping before each session.
With `--harness pi`, a role's window and inputs are read from the user's
`~/.pi/agent/models.json` when it lists the model. `--swap-models`
counts only the models the engine serves, never one on another
endpoint.

A role can be served by another endpoint, such as a cloud API:
`--endpoint cloud=https://api.example.com/v1 --endpoint-key
cloud=CLOUD_KEY --endpoint-for reviewer=cloud`, with the role's own
`--model-for` and `--context-window-for`. `CLOUD_KEY` must hold the key
for both `init` and `run`; `run.json` keeps its name, never the key.
Before the first session `tenaz run` checks that the endpoint answers
with the key and lists the role's model. The project's code goes to that
API, and it charges for every session: ask the user before using it. One
run has reviewed with Haiku 5.5 on Anthropic's API; no other cloud API
has been tried (ADR 0049).

`--harness-for ROLE=HARNESS` (repeatable, one role each) runs one role
in another agent than `--harness`, for example `--harness pi
--harness-for reviewer=opencode`; give its executable with its own
`--*-bin` flag when it is not on PATH. Not `fake`, not the run's own
agent. When that agent cannot open a session the run blocks: fix it and
`tenaz run --resume`. Tried in real runs with Codex only; another kind
only with the scripted harness (ADR 0054).
`--harness-for ROLE=codex` runs that role in OpenAI's Codex CLI on the
user's own ChatGPT subscription: it needs `--model-for ROLE=<Codex model
id>` and `--context-window-for ROLE=N`, no `--endpoint-for`, and at least
one role left on the local model. Setup the user does themselves: `npm
install -g @openai/codex @agentclientprotocol/codex-acp` (or
`--codex-bin PATH` for the adapter; `codex` must be on PATH) and `codex
login`; never sign in for them or read `~/.codex`. `tenaz run`
stops before any session unless `codex login status` says ChatGPT:
the fix is the user's `codex login`. Its sessions
are unmetered and send the project's code to OpenAI: ask the user
first. Three real runs so far (ADR 0054; see docs/COMPATIBILITY.md).
Which roles to put there: recommend bootstrap, split, replan and
final-reviewer in Codex, and the per-task reviewer on the local model.
In one run with every planning and review role in Codex, 173 of its
208 Codex sessions were per-task reviews; the run used most of the
user's 5-hour quota and left 7 % of the weekly one. This set would have
needed about 35 plus the final reviews. A local reviewer shares the
builder's blind spots and may miss bugs a Codex reviewer finds (about
one review in ten found one), so a user with quota to spare may still
put the reviewer in Codex (ADR 0057).
A run blocked as `quota exhausted` hit an agent's usage limit whose
waits for one session would pass `quotaWaitMaxSec` (default 21600 s:
the reset plus a minute each, or a try every 15 minutes when the agent
gave no reset):
`tenaz run --resume` once it resets.
A started run can move a role with the same flags on `tenaz run`
(`--harness-for`, `--model-for`, `--context-window-for`), checked as
`init` checks them (`--model-for` alone keeps a role's harness,
`--harness-for` alone gives it the run's model); the run's own harness
or model brings a role back,
for example `tenaz run --resume --harness-for reviewer=<the run's
harness>` when Codex's quota runs short. Ask the user first; the
journal records `roles-changed` (ADR 0057).

`--thinking LEVEL` (default `medium`) sets how hard every role reasons;
`--thinking-for ROLE=LEVEL` (repeatable, one role each) gives one role
its own, for example `--thinking-for reviewer=high --thinking-for
builder=low`. Levels: off, minimal, low, medium, high, xhigh, max.

Doctor finds Pi, fx, OpenCode and Qwen Code on PATH. For DeepSeek
Harness pass `--harness dsh --dsh-bin <path>`. Any other ACP agent runs
with `--harness acp --acp-bin <command>` and `tenaz run --acp-args
"<args>"`; the command reads the session file `TENAZ_AGENT_SESSION`
names (README, "Any other ACP agent").

## Write the brief

Inspect the project instructions, source, interfaces, dependencies and tests
first. Write a brief that says:

- the goal as observable behaviour: what a person can run and see when it is
  done;
- what must not change: files, interfaces, behaviour, dependencies;
- how the project is built and tested today, with the exact commands;
- constraints that are not obvious from the code: versions, platforms,
  performance limits, style rules that matter.

Keep it to one page. Put the concrete plan in the bootstrap after `init`.
Write the brief outside the repository so it does not dirty the checkout.

## Initialise the run

1. `tenaz init --project <repo> --brief <brief-path> --model <id> ...` from the
   user's repository. In a repository with commits it works on a new branch in
   a worktree and prints that directory: pass it as `--project` from then on.
   `init` refuses uncommitted changes; ask the user before committing theirs.
   `--mcp name=url` offers the agent an MCP server of the user's own that
   speaks HTTP (repeat it for more; fx, OpenCode, Qwen Code or `--harness
   acp`, not Pi or dsh). The user starts that server; `tenaz run --no-mcp`
   drops the pinned ones. `--final-cycles 4` allows up to 4 final
   reviews (2 by default) before the run ends with gaps; tasks the last
   one adds wait for `tenaz run --reopen` (`--final-cycles N` with it
   grants N more reviews). `--set turnBudget=50` changes the turn budget
   (40) of builder, bootstrap, replan and split sessions; reviewers keep
   25 turns and the final review 60. `--set turnAbort=2` stops every
   session at twice its budget (1.5 by default). A builder or bootstrap
   session still writing files at that stop runs on until
   `turnWriteWindow` (5) turns pass without a write, at most to
   `turnCeiling` times its budget (2.0) when that is past the stop;
   `--set turnWriteWindow=0` turns that off. `--set
   maxOutputTokens=65536` lets one reply have 65,536 tokens instead of
   16,384, for a reasoning model whose replies are cut at the output limit
   before it writes anything. The reply shares the model's window: `init`
   and `run` refuse a limit that leaves no room for a prompt, and warn
   when a session at its budget would leave less than the limit, giving
   the `contextBudget` or the limit that keeps the room.
2. Before starting `run`, prepare the bootstrap below in the directory
   `init` printed. For a repository with commits, confirm it with
   `git worktree list`; do not guess the directory from the goal name. For a
   new project, use the project directory `init` initialised.

## Prepare the bootstrap

Do this before the first `run`, while no runner is active. You write only
the bootstrap, leaving implementation to the local model.

1. Run `tenaz status --project <dir>` (text output). Read `Model`, any
   `Role models` entry for `builder`, and `Context budget`. Confirm the
   builder's model and configured context window from setup; with Pi,
   account for the window taken from `models.json`. Do not size tasks until
   these are known. Use the reported builder budget, not the full window.
2. Read the run's `.tenaz/protocol.md` and `.tenaz/prompts/bootstrap.md`.
   These pinned files define the current formats. In an existing project,
   follow the existing-project rules: map only the affected code, keep the
   current stack, and plan only as many tasks as the change needs.
3. Write `.tenaz/spec.md` with one observable requirement per `- R1: ...`
   line. Preserve the brief's constraints. Use `(manual: why)` for a
   requirement that needs human judgment. Write `.tenaz/map.md` with the
   affected files, their purpose and key exports, and exact run and test
   commands. Distinguish existing code from planned changes.
4. Write the executable `verify` and short `.tenaz/notes/BOOTSTRAP.md`.
   In an existing project use `.tenaz/verify`, wrapping its own test suite;
   put new behaviour checks in that suite. In a new project use root
   `verify`, with checks in `checks/`. Follow the protocol's `--all`,
   `--task <ID>`, exit code and final JSON contract. Bootstrap `T000.`
   checks must test something true now: existing tests or an actual tooling
   smoke check. Run `--all` twice from the run directory with
   `CI=1 NO_COLOR=1`; both runs must pass with the same final JSON and
   leave the files `git status` lists unchanged. List in `.gitignore` the
   folder where checks write what they produce (screenshots, reports).
   This proves only the initial baseline. Future requirements stay in
   task acceptance criteria; builders add their real `<TASK>.` checks
   while implementing them. Do not add constant-success checks, count
   future checks as passed, or weaken existing tests to get a green baseline.
5. Write `.tenaz/tasks/T001.md`, `T002.md`, and so on in the protocol's
   frontmatter and `Goal`, `Acceptance`, `Context` format. Start at
   `status: todo`; list requirement IDs in `requires`, real prerequisites
   in `depends`, and concrete source and test paths in `files`. Cover every
   non-manual requirement. In `Context`, resolve design decisions now:
   name functions, interfaces and data shapes, error behaviour, dependencies
   and versions, and which earlier task supplies what. Give exact acceptance
   behaviour and the check IDs the builder will add, asking only for what
   the spec requires (the protocol's "Task cards"): unless the spec asks
   for it, a case that only a deliberate change exposes, or that needs a
   caller or an environment the project does not have, goes in
   `Context`, marked "not required". Do not leave the local model to
   choose the stack, architecture or interfaces you can settle.
   Keep shared decisions in `BOOTSTRAP.md` (about 15 lines).
6. Estimate each card's required reading and writing, including called code
   and tests. Keep it within about two thirds of the builder context budget
   (roughly four characters per token), leaving room for prompts, tool
   output and turns. Aim for 1–4 files, about 50–300 changed lines and at
   most three acceptance bullets; split larger work before starting. For a
   new project, reach a minimal end-to-end version early.
   Size it to the builder's turn budget too (40 by default, see
   `turnBudget` above): every file to read or edit and every check run to
   fix takes turns. A builder past it is told to wrap up and is stopped at
   1.5 times it (`turnAbort`), 60 turns by default, or up to 80 while it
   still writes files; a fresh session carries on from its changes, told
   which files the stopped one wrote and how its last check ended, up to
   `contextContinuations` (3) times. A card can set its own budget with
   `budget: {turns: 30}`. Tenaz's own planners are told both budgets.
7. Check requirement coverage, dependency order and the baseline once more.
   Leave `run.json`, `journal.jsonl`, pinned prompts and protocol untouched.
   Do not set phases, checkpoints or task statuses to skip validation.

## Run it

1. `tenaz run --project <dir>` in the background. Do not wait on it in the
   foreground and do not start a second one on the same project.
   While it runs, do not start background processes (servers, editors,
   tmux) from inside the project: after each session Tenaz stops what
   was started there detached or left by a shell that has exited, as it
   does what its agent leaves running.
2. Check `tenaz status --project <dir> --json` now and then, not in a tight
   loop: sessions take minutes. `state` says `running`, `paused`, `blocked`,
   `interrupted`, `complete` or `complete_with_gaps`.
3. When `run` exits, its code says how it ended (`tenaz run --help`).

`run` still performs its normal preflight and validates each bootstrap
step. A valid prepared step opens no bootstrap session; with all three
valid, the local model starts building after preflight. Missing or invalid
files follow the existing local bootstrap repair and retry path, which can
block. To let the local model prepare the whole bootstrap instead, skip
"Prepare the bootstrap" and run immediately after `init`.

When it is blocked, read `blocked_reason` and the newest notes in
`.tenaz/notes/`. A reason that starts `prompt too large:` names the
role, its model and that model's window, and says what to change: when
it names `params.maxOutputTokens`, lower it in `.tenaz/run.json`; for a
review, `params.diffShare` or `params.diffLimitBytes` there; then
`tenaz run --resume`. Or, and when it names none, give the role a
model with a larger window: ask the user for one, then `tenaz run
--resume --model-for ROLE=ID --context-window-for ROLE=N`. It must be
another id than the run's `--model`: the run's model keeps the run's
window. A reason that starts
`harness failed:` quotes the agent harness's stderr: fix what it says
(its installation, its configuration), then `tenaz run --resume`. A task
whose builder found it
cannot pass without changing a check of a done task leaves
`.tenaz/conflicts/<TASK>.md`; a replan may then add a card whose
`amends` lets its builder change those checks, and set the blocked task
back to `todo` to be built after that card.
A builder may declare a heavy job (a render, a long build) in
`.tenaz/jobs/<TASK>.json`; unless `jobMinutes=0`, Tenaz runs it between
sessions with the engine's memory freed where the engine can, logs it to
`.tenaz/private/jobs/`, and journals `job-started` and `job-finished`.
While a job runs no session is in flight (`inflight` is null in
`tenaz status --json`): `orchestrator.log` names the job, and its log
grows in `.tenaz/private/jobs/`.
The run log and the sessions' files are in the run's private folder, in
the git directory (`private_dir` in `tenaz status --json`; `.tenaz/private/`
in the project is only the agent's scratch folder).
To see why a session went wrong, read its briefing and, with fx, OpenCode
or Qwen Code, the model's reasoning: `<label>.prompt.md` and
`<label>.thinking.md` there (the label is in `tenaz status`). Fix what you
can (an engine down, an unclear brief: tell the user, since the brief
cannot change after `init`), then `tenaz run --project <dir> --resume`;
after updating Tenaz, add `--refresh-templates` so the run gets the new
prompts. A run blocked with no task ready gets a replan again on
`--resume`. Do not edit `.tenaz/run.json` or the task cards to force
progress; the one edit a block reason asks for is the exception.

## Check the result

A complete run means the checks Tenaz wrote pass, not that the user's goal is
met. Before reporting success:

1. `tenaz finish --project <dir>` puts the result in one commit on a new
   branch of the original repository; nothing is pushed.
2. Read that commit (`git show <branch>`) as you would a colleague's pull
   request, run the project's own tests, and try the behaviour the brief asked
   for.
3. Tell the user what was delivered, what you checked, and what is missing or
   doubtful. With `complete_with_gaps`, say which requirements are open.
   If its last final review added tasks that are still `todo`
   (`.tenaz/tasks/`), ask the user whether to build them in the same
   run: `tenaz run --project <dir> --reopen` in the background builds
   them and reviews the product once more; with `--final-cycles 3` up to
   three more final reviews follow, and the run builds what each but the
   last adds, without asking again. A reopen never lowers the limit: a
   run that ended with reviews left keeps them. A review that does not
   complete the run, and follows no task done since the one before,
   ends the run with gaps early. It needs the run's worktree, so reopen
   before `tenaz finish --remove-worktree`. Check the new result as
   above; `tenaz finish --project <dir> --force` (with the same
   `--branch`, if one was given) moves the branch to it.
   It is refused when no task is `todo`; that takes a new run.

Merging, pushing and removing the worktree are the user's call.
