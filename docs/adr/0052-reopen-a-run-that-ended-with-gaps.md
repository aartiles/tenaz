# ADR 0052: Reopen a run that ended with gaps

Status: accepted, 2026-12-10. ADR 0053 lets `--reopen --final-cycles N`
grant several final reviews at once; without it, C below holds.

Note, 2026-12-10: since ADR 0053 a run can also end with gaps before it
has used its final reviews, when a review follows no task done. A
reopen never lowers the limit, so the review after such a reopen is not
always the last. See ADR 0053.

## Context

The final phase ends a run `COMPLETE_WITH_GAPS` once `final_cycles`
reaches `maxFinalCycles` (2 by default, pinned at `init`) without an
accepted review of a passing product. The tasks the last final review
added stay `todo`: nothing builds them. `tenaz run`, with or without
`--resume`, only logs the phase and returns, and the skill forbids
editing `run.json` or the cards to force the run on.

In the Pocket Roads run of 2026-12-09 (Inkling 2 Mini, Splash, Pi), 13
of 16 tasks were done; the second final review added T014 to T016
(hazards, road and stage realism, ready-screen cosmetics), and the run
ended with them never built. The operator wanted the same run to build
them and be reviewed again, rather than seed a new run from its code.

## Options

### How the operator asks

#### A. `--resume` also reopens a run that ended with gaps

- One flag to remember: "continue this run".
- `--resume` today only acts on a blocked run, after the user fixed
  what blocked it. A script or agent that passes `--resume` on every
  call would turn a finished run into hours of engine time it did not
  ask for.

#### B. A new flag, `--reopen`

- Explicit: a finished run starts again only when asked by name.
- One more flag, refused where it has nothing to do.

### How many more final reviews

#### C. One more final cycle per reopen

- The tasks are built, then one final review decides: complete, or
  gaps again with what it added, which a later `--reopen` can build.
- Each reopen costs at most one more review cycle; the operator sees
  the outcome before paying for the next.

#### D. `--reopen N` or `--final-cycles N`

- Lets the operator grant several cycles at once.
- Another value to choose and validate; C repeated gives the same
  result with a decision between cycles.

### What the journal records

#### E. A new record, `run-reopened`

- Names the tasks sent back to the loop and the final reviews run.
- Scripts that read `run` records see no new outcome word.

#### F. A `run` record with outcome `REOPENED`

- Reuses a record, but a script that takes the last `run` record as
  the run's end would read a word it does not know.

## Decision

B, C and E. `tenaz run --reopen` on a run that ended
`COMPLETE_WITH_GAPS` with at least one `todo` task:

- puts the run back in `LOOP`, clears `ended_at`, and gives the replan
  for no task ready its one try again, as `--resume` does;
- journals `{"type": "run-reopened", "tasks": [...], "final_cycles": n}`.

When the loop has built them, it goes to the final phase as in any run.
A run that ran out of final reviews has used its `maxFinalCycles`, so
that review is the last: it completes the run, or ends it with gaps
again. `run.json` keeps the limit `init` pinned.

The tasks keep their cards and attempts. `--reopen` is refused, with a
message that says why, exit code 1 and the ledger as it was, on a
`COMPLETE` run, on a run with gaps but no `todo` task (its gaps are
failing checks or uncovered requirements no card targets: a new run is
the way), and on a run that did not end (`--resume` for a blocked one; a running or paused one
continues without a flag). `--reopen` and `--resume` cannot be given
together.

This is not a replan's reopen of a blocked task (ADR 0018): the run
log says "Run reopened".

## Consequences

- No field of `run.json`, `journal.jsonl` or `tenaz status --json`
  changes name, and no pinned value changes.
- The reopen is saved before the engine and the preflight are checked.
  When they then fail, the run stays in `LOOP`: a plain `tenaz run`
  continues it, as after a `--resume` that then failed.
- `tenaz run`'s exit codes keep their meaning: a reopened run ends
  with 0, 3 or 4 as any other.
- A final review after a reopen may add tasks again and end with gaps;
  each `--reopen` then builds them and reviews once more. Nothing caps
  how often a run is reopened.
- Only `todo` tasks make a run reopenable. A run with gaps has no
  blocked or active task: the loop reaches the final phase only when no
  task is open. When no card is `todo` and Tenaz found problems in the
  cards, the refusal lists them: a card it cannot read is left out, and
  may be one still to build.
- Tested with the scripted harness: a run ended with gaps, reopened,
  built its added task, and completed after one more final review. The
  Pocket Roads run was reopened twice on 2026-12-10: the first reopen
  built T014 to T016 and its review added T017; the second built T017,
  and final review 4 accepted.
