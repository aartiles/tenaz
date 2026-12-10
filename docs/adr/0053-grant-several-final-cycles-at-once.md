# ADR 0053: Grant several final cycles at once

Status: accepted, 2026-12-10. Supersedes ADR 0052's choice of one more
final review per reopen when `--final-cycles` is given.

## Context

ADR 0052 lets `tenaz run --reopen` continue a run that ended
`COMPLETE_WITH_GAPS`, with one more final review per reopen, so that the
operator decides between cycles. It weighed `--reopen N` /
`--final-cycles N` (its option D) and chose one cycle at a time.

The Pocket Roads run of 2026-12-09/10 (Inkling 2 Mini, Splash, Pi) is
the first that used it:

- Final review 1 added T011 to T013, review 2 added T014 to T016,
  review 3 added T017. Each added 1 to 3 tasks.
- The run ended with gaps after review 2 (`maxFinalCycles` 2) and after
  review 3. Each time the operator ran `--reopen`, and each was a
  mechanical "yes, continue": nothing in the review asked for a
  decision. Review 4 accepted, and the run ended `COMPLETE`.
- Reviews 1, 2 and 3 all flagged the road and stage realism. T012 was
  built and accepted for it, and review 2 flagged it again (T015), and
  review 3 again (T017). A final review can keep finding more of the
  same, so more cycles do not by themselves converge.

The maintainer runs Tenaz unattended on long challenges. A run that
needs someone to type `--reopen` twice cannot finish overnight.

## Options

### How the operator grants cycles

#### A. One cycle per reopen (ADR 0052, today)

- The operator sees each review before paying for the next.
- A run that converges in two more cycles needs two people-steps; in
  practice the step is always "yes".

#### B. `tenaz init --final-cycles N` only

- Up front, before anything is known about the run.
- No help for a run that already ended with gaps.

#### C. `--final-cycles N` at `init` and with `--reopen`

- `init --final-cycles N` sets `maxFinalCycles`, the limit of a new run.
- `run --reopen --final-cycles N` grants N more reviews to a run that
  ended with gaps. Without it, a reopen grants one, as in ADR 0052.
- The same word at both: the final reviews the run may take, counted
  from where it is.

#### D. `--reopen N`

- One flag, but an optional value on a boolean flag reads badly in
  clap and in scripts (`--reopen 3` vs `--reopen --project 3`).

### Where the granted limit is kept

#### E. Raise `params.maxFinalCycles` in `run.json`

- One number, but `params` are what `init` pinned; ADR 0052 keeps them.

#### F. A new ledger field, `final_cycle_limit`

- `run.json` gains a field, set only by a reopen; `maxFinalCycles` stays
  as pinned. The final phase uses the field when it is set.

### What stops cycles that do not close a gap

More cycles cannot be allowed to run on a gap the model cannot close.

#### G. The cap alone

- Simple: N bounds the cost.
- A run granted 10 cycles that stalls on its second spends 8 reviews
  that build nothing.

#### H. The cap, and a final review that follows no task done since the
review before ends the run with gaps

- Cheap to check: the tasks done when each final review begins are kept
  in `run.json`, and the next review compares.
- Catches a loop that drops or blocks what the review added, and a
  review that asks for changes without adding a task to make them.
- Does not catch the Pocket Roads pattern: there each cycle built its
  task (T012, T015) and the next review flagged realism again. Only the
  cap stops that.

#### I. Compare what each review flags with the review before

- Would catch the Pocket Roads pattern, but needs Tenaz to judge whether
  two findings are the same: a model call or fuzzy matching, and a new
  way to end a run wrongly. Any such rule waits for the maintainer.

## Decision

C, F and H.

- `tenaz init --final-cycles N` (N at least 1) sets `maxFinalCycles`.
  It cannot be given with `--set maxFinalCycles`.
- `tenaz run --reopen --final-cycles N` (N at least 1, only with
  `--reopen`) sets `final_cycle_limit` in `run.json` to the final
  reviews taken so far plus N. Without `--final-cycles`, N is 1.
  A reopen never lowers the limit: when the run was already allowed
  more, such as a run that stalled at review 3 of 6, the limit stays as
  it was. The limit is `max(allowed, taken + N)`.
- Each of those reviews may add tasks for the loop, as before; the last
  one ends the run complete or with gaps. A review that neither accepts
  nor adds a task also counts, as it does against `maxFinalCycles`.
- `final_cycle_limit` is absent from `run.json` until a reopen sets it.
- The journal's `run-reopened` record gains `granted`, the N given,
  not the limit it led to.
  Records written before it are read as `granted: 1`.
- A final review that does not complete the run, while it has cycles
  left, ends it `COMPLETE_WITH_GAPS` when no task is done that was not
  done when the final review before began. The first final review, and
  the first after this field came, always count as progress. A review
  that left no verdict is not one to compare with: the review after it
  is compared with the one before it.
  `run.json` keeps the tasks done as `done_at_final_review`; the
  journal's `final-review` record has `stalled: true` (absent
  otherwise), and the run log says so. A reopen gives the run a new
  chance: the tasks it builds are progress.

## Consequences

- No field of `run.json`, `journal.jsonl` or `tenaz status --json`
  changes name. `run.json` gains `final_cycle_limit` and
  `done_at_final_review`; the `run-reopened` record gains `granted`
  and the `final-review` record `stalled`. Exit codes keep their
  meaning.
- `--reopen` alone does what ADR 0052 says, except after a run that
  stalled with reviews left: there it keeps those reviews, and the
  review after the loop is not always the last.
- More cycles cost more engine time, and the Pocket Roads run shows a
  review may keep asking for more of the same: N is a cap the operator
  chooses, not a promise that the run converges. The guard (H) stops
  only cycles that build nothing.
- With the default `maxFinalCycles` of 2 the guard changes nothing: the
  second review is the last either way. It also applies to cycles that
  `init --final-cycles` allows, not only to those a reopen grants.
- A review that leaves no verdict, such as one whose session was cut,
  is retried as before, and the retry is compared with the review
  before it, so a broken session does not end the run. A review that
  asks for changes and adds no task is compared with, so the review
  after it ends the run unless a task was done in between. So is one
  that accepts a product that fails `verify --all` or leaves a
  requirement uncovered, and adds no task: it used to be retried until
  the cycles ran out, and is now retried once.
- The tasks done are noted only once a review is over: a review stopped
  and continued is compared with the one before it, not with itself.
- Tested with the scripted harness: a reopen granting three reviews
  built what each added until one accepted; one granting two ran out
  and ended with gaps, and a second reopen finished it; one stopped
  before its first session kept its grant for the plain run that
  continued it; a reopen granting five reviews ended with gaps at the
  third, which followed no task done; a review stopped and continued,
  and one after a review with no verdict, were not stalled. Not yet
  tried on a real run.
