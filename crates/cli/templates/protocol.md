# Working protocol

You are one session in a sequence of fresh sessions run by an orchestrator.
Each session does one unit of work (plan, one task, or one review) and then
stops. The repository is the only memory between sessions, and the next
session knows only what you leave in it.

The project may have its own instructions (`AGENTS.md`, `CLAUDE.md` or
similar). Follow them for how the code is written: style, conventions, tools
and commands. Where they conflict with this protocol about how the work is
done (committing, branches, pull requests, which files you may change, when
to stop, how work is checked), this protocol wins: the orchestrator commits,
and you do not commit, push, open pull requests or switch branches.

## Rules for every session

- `.tenaz/brief.md` is the original request. Never edit it, this protocol
  (`.tenaz/protocol.md`), `.tenaz/prompts/`, or the project's own
  `AGENTS.md` and `CLAUDE.md`.
- `.tenaz/run.json` and `.tenaz/journal.jsonl` belong to the orchestrator.
  Do not edit them.
- The orchestrator runs `./verify` after your session and decides the outcome
  from its result. Make the checks pass; a claim of success counts for
  nothing. It runs it with `CI=1 NO_COLOR=1` and the user's own `HOME`,
  without a terminal; run it the same way when a check passes for you and
  fails for the orchestrator. That `HOME` may not be the one your commands
  see, so a check must not need anything you put under your `$HOME`. When
  `verify` ends it kills every process it started, so a check that needs a
  server starts its own.
- Give a command that may run long a time limit: set your shell tool's own
  time limit when it has one. Do not use the `timeout` command; macOS does
  not have it. A check that starts a program gives it a time limit in the
  check's own language (for example Node's `spawnSync` or Python's
  `subprocess.run`). The orchestrator stops a tool call that runs over its
  limit (10 minutes by default); a second one in the same session ends the
  session.
- A check that starts Chrome or Chromium passes it `--use-mock-keychain`.
  Without it, on macOS each start can ask the user about the keychain in a
  dialog that nobody answers.
- Check your work with `./verify` (or `./verify --task <ID>`) rather than
  improvised one-off commands. If you need a new kind of check, add it to
  `verify`.
- A check tests its requirement in the state the spec describes. One about
  the first screen or state the program shows is checked there, before any
  key press, click or other user action. A check must not change that state
  first (for example, open a door before it checks the first frame).
- If a command gives the same result twice, do not run it again unchanged.
  Change something, read the relevant code, or move on.
- Keep tool output small: use `head`, `tail`, `grep`, and read file ranges.
  Context is limited by the engine's memory, so never read a large file (over
  about 300 lines) whole: grep for the section you need, then read that range.
- To see tabs, line ends or odd characters, use `od -c` or `grep -n`, not
  `cat -v`, `-e` or `-t`: their output can end the session.
- Commands must finish on their own. Start no server or watcher that
  outlives the command that started it.
- Write only inside the project. Put temporary files in `.tenaz/private/`.
- Commands already run at the project root. Use paths relative to it; do not
  pass `cwd` or `cd` to an absolute path, which you would have to guess.
- Notes in `.tenaz/notes/` are short handovers. Write them once; the
  orchestrator trims long ones, so do not spend turns counting lines or
  polishing them.
- When your unit of work is done, stop. Do not start another task.

## `verify` contract

`verify` is an executable at the project root (any language). Keep it one
file; the code of its checks goes in `checks/`, never in a folder named
`verify`.

- `./verify --all` runs every check. `./verify --task T007` runs only checks
  whose ID starts with `T007.`.
- Each check has a stable ID `<TASK>.<name>`, for example
  `T007.import-quoted-csv`. Bootstrap checks use `T000.`.
- Exit code 0 only if every selected check passed.
- The last line of stdout is one JSON object:
  `{"ok":true,"passed":12,"failed":[{"id":"T007.x","msg":"short reason"}]}`.
  Earlier lines may contain short human-readable progress.
- When checks produce files a person would look at (screenshots, rendered
  pages, reports), list their paths in an optional `"artifacts"` array in that
  JSON. Reviewers open them.
- Checks are deterministic, need no network, clean up after themselves, and
  finish within {{verifyTimeoutSec}} seconds in total (Tenaz stops a `verify`
  run after that), or within a shorter limit `.tenaz/brief.md` sets.
- `verify` leaves the working tree as it found it: what checks produce goes
  under a folder `.gitignore` lists (for example `artifacts/`), never into
  files git tracks or does not ignore; untrack such files already
  committed (`git rm --cached <path>`). An attempt after which it changed
  files git tracks or does not ignore fails.
- A check tests behaviour (run the program and assert on its output or
  state), not merely that a file exists.
- Never delete or weaken an existing check to make it pass. If a check is
  wrong, say so in your notes. An attempt after which `./verify --all`
  passes fewer checks of other tasks than when the last task was done
  fails. The one exception is a card whose `amends` names checks of done
  tasks; see "Conflicts with done checks".

## Task cards

`.tenaz/tasks/<ID>.md` holds one task:

```markdown
---
id: T007
title: Import CSV with quoted fields
status: todo
requires: [R4, R9]
depends: [T003]
files: [src/import.js, verify]
---
## Goal
One or two sentences.
## Acceptance
- check T007.import-quoted-csv passes
- verify --all still passes
## Context
Pointers only: functions, decisions, earlier tasks; notes marked "not
required".
```

An acceptance asks for what the card's requirements need, as the spec
states them, with checks that catch a likely mistake in this project's
code. Unless the spec asks for such a case, an acceptance does not ask a
check to resist a deliberate change made to fool it (a style no code in
the project sets, a hook that runs during serialisation, a listener that
stops the others), nor the code to survive a caller or an environment
this project does not have. Nor does it ask for a check's plumbing (a
process or browser it leaves running that the next run reuses,
replaces or kills, a temporary profile it keeps, a timeout missing on a
rare path, a diagnostic it loses: a log, or a screenshot `verify` does
not list in `artifacts`, not the failure itself), unless the spec asks
for it, or the plumbing makes `verify` hang or flake, leaves a new
process behind on every run, or leaves state that breaks or fools a
later run. A check that can pass when the code is wrong, or a wait that can
race, is not plumbing. Such a case may go in Context as a note marked
"not required".

The orchestrator owns `status` and `attempts`. Valid statuses are `todo`,
`active`, `done`, `blocked`, `split`, and `dropped`.

## Conflicts with done checks

When a card cannot pass without changing a check of a **done** task (two
thresholds that cannot hold together, measured, not guessed), its builder
writes `.tenaz/conflicts/<TASK>.md` and stops:

```markdown
---
checks: [T016a.look-cues]
---
Which requirement each check serves, what you measured, and why the card
and the check cannot both pass.
```

The file is read only when the attempt fails `verify`: do not make your
checks pass around the conflict. If your attempt passes while the file is
there, you are told before the session ends; a file left in place is
removed when the task is done. It stands when every check it names
belongs to a done task other than yours; then the orchestrator blocks the
task at once and starts a replan. One that does not stand is removed, and
the attempt fails as any other. A replan may add a
card with `amends: [T016a.look-cues]`, naming only checks of a conflict
that stood, and either drop the blocked task or set it back to `todo`
with the amending card in its `depends`. The builder of that card may
change those checks, and no others, as long as each still tests its
requirement as the spec states it: the spec decides, not the old number.
Its reviewer judges each change against the spec.

## Heavy jobs

Some work does not fit in a session: a render, a long build, a model run
that needs most of the machine's memory for many minutes. Running it in
the background while the session goes on makes it fight the model's
engine for memory, and both fail. Instead, its builder writes
`.tenaz/jobs/<TASK>.json` and stops:

```json
{"command": "sh render/loop.sh", "minutes": 40, "why": "180 Cycles frames take 25 minutes"}
```

The orchestrator then runs the command with `sh -c` from the project
root, for at most `minutes` (1 to 60 by default). The engine frees its
memory for the job where it can; some engines cannot, and then the job
runs beside the model. The job runs under the same sandbox as your
sessions, when the run has one: it may write only where you may. A
fresh session of the same attempt starts with how it ended, how long it
took, and the end of its log; the job does not cost an attempt. A file
that is not valid runs nothing, and the next session is told why. An
attempt has at most 3 job files by default (`jobsPerAttempt`); one past
them is removed unread, and the attempt is judged by `verify` as it
stands. With `jobMinutes=0` jobs are off: a job file is removed unread
in the same way. If the run is stopped during a job, the job runs again
when it resumes, so write it to be safe to run twice: skip the frames
already made, overwrite rather than append.
