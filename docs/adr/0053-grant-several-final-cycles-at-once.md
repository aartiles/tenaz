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

## Decision

C and F.

- `tenaz init --final-cycles N` (N at least 1) sets `maxFinalCycles`.
  It cannot be given with `--set maxFinalCycles`.
- `tenaz run --reopen --final-cycles N` (N at least 1, only with
  `--reopen`) sets `final_cycle_limit` in `run.json` to the final
  reviews taken so far plus N. Without `--final-cycles`, N is 1.
- Each of those reviews may add tasks for the loop, as before; the last
  one ends the run complete or with gaps. A review that neither accepts
  nor adds a task also counts, as it does against `maxFinalCycles`.
- `final_cycle_limit` is absent from `run.json` until a reopen sets it.
- The journal's `run-reopened` record gains `granted`, the N given.
  Records written before it are read as `granted: 1`.

## Consequences

- No field of `run.json`, `journal.jsonl` or `tenaz status --json`
  changes name; `final_cycle_limit` and `granted` are added. Exit codes
  keep their meaning.
- `--reopen` alone does what ADR 0052 says.
- More cycles cost more engine time, and the Pocket Roads run shows a
  review may keep asking for more of the same: N is a cap the operator
  chooses, not a promise that the run converges.
- Tested with the scripted harness: a reopen granting three reviews
  built what each added until one accepted; one granting two ran out
  and ended with gaps, and a second reopen finished it; one stopped
  before its first session kept its grant for the plain run that
  continued it. Not yet tried on a real run.
