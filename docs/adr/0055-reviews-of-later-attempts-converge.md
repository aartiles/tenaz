# ADR 0055: Reviews of later attempts converge

Status: accepted, 2026-12-14: B and C are built; no real run has used
them yet. Builds on ADR 0054 (a harness per role). Amended by ADR 0056:
a hole only a deliberate change opens is MINOR unless the spec, not the
card, asks for it.

## Context

A task gets three attempts by default. A reviewer in a fresh session judges each
attempt that passes `verify`. With CHANGES, the next builder is told the
findings. After the third, the task is split or blocked.

The reviewer of attempt 2 or 3 does not see the earlier reviews. Its
briefing has the card, the builder's notes, the diff and the `verify`
results (`reviewer_prompt` in `phases/review.rs`). The builder's notes
may say what was fixed, in the builder's own words. The role prompt
(`templates/prompts/reviewer.md`) says "review with fresh eyes". It says
nothing about later attempts, and nothing about how hard a task's own
checks must be.

Since ADR 0054, the reviewer is often a much stronger model than the
builder: a subscription agent (Codex) judging a local model. The Pocket
Roads run of 2026-12-12/13 (Codex gpt-6.2-sol reviewing Qwen3.8-Flash-Next
on Sushi) is the first long run with that setup:

- 153 review sessions: 111 CHANGES, 39 ACCEPT, 3 without a verdict.
  Attempt 1 was accepted 7 times in 60, attempt 2 20 times in 55,
  attempt 3 12 times in 35.
- 15 splits (down to T002aa/ab/ac and T019cc) and 7 blocked tasks, for
  about 20 hours of builder time.
- In each of the 7 blocked tasks, every review raised a different MAJOR.
  None of the 14 reviews of attempts 2 and 3 says that an earlier finding
  is still open. Several dig further into the same area.
- Many MAJORs are adversarial changes that fool the task's own check, not
  mistakes the code is likely to make: `content-visibility: hidden` and
  then `filter: opacity(0)` on a parent (T002ca), `opacity: 0` on the
  play area (T006ba), a `toJSON` hook that runs during serialisation and
  then an abort listener that calls `stopImmediatePropagation()`
  (T002ab), a `newListener` handler that throws (T025ab), a NaN
  translation (T011bb).
- Splits carry the findings forward. The planner turns them into the
  children's acceptance criteria ("Prove the check rejects ..."), so the
  next card asks for more of the same.

Each finding taken alone is correct. Together they do not converge: a
strong reviewer can always find one more way to fool a check, and a
weaker builder fixes one per attempt.

## Options

### A. No change

- Each review stays independent, so a real bug found late is still a
  MAJOR.
- The evidence above shows the cost: most tasks reach their third
  attempt, and many are split or blocked on findings the code is
  unlikely to meet. This gets worse as the gap between reviewer and
  builder grows.

### B. Give later reviewers the earlier reviews, and limit new MAJORs

- The reviewer of attempt N ≥ 2 gets a section with the reviews of the
  task's earlier attempts, each clipped as its builder was told it,
  oldest first.
- The role prompt says: first check each earlier MAJOR finding. One that
  is not fixed stays a MAJOR, marked as still open, if the other rules
  make it MAJOR. A new MAJOR finding is allowed only when:
  - a card acceptance criterion, as the spec states it, is not met;
  - the change broke earlier behaviour;
  - it weakened or removed a check, changed a check the card may not
    amend, or made a check change the state its requirement is about
    (the checks the role prompt already makes MAJOR);
  - the fix for an earlier finding broke something, or is wrong in a
    way the other rules make MAJOR.

  Every other new problem is MINOR. It is still written down, so the
  builder and the planner can see it.
- Cost: a real bug outside the card's criteria that only attempt 2 or 3
  finds is not fixed in this task. It is written down as MINOR in
  `.tenaz/reviews/<TASK>.md`, `verify --all` still runs on every later
  task, and the final review still judges the whole goal. A bug that
  breaks a requirement still fails a criterion, so it is still MAJOR.
- Cost: attempt 1 is not changed. Its review still rejects 53 times in
  60.

### C. A rule of proportion for a task's own checks

- The role prompt, on every attempt: judge a task's own checks by
  whether they catch a likely mistake in this project's code (a wrong
  value or field, a missed state, a step skipped, an error not
  handled), not by whether a deliberate change could fool them. A hole
  that only a deliberate change opens (a style no code in the project
  sets, a hook that runs during serialisation, a listener that stops
  others) is MINOR, unless the card asks for it.
- The same for the code: a failure that needs a caller or an
  environment that this project does not have is MINOR.
- This also acts on attempt 1, which B does not.
- Cost: "likely" is a judgement. A strong reviewer may still argue that
  a hole is likely. A check that a real regression slips through
  because the reviewer called it unlikely is a missed bug. The `verify`
  of later tasks and the final review are the backstop.

### D. Keep fresh eyes, and limit later reviews to one new MAJOR

- The reviewer of attempt N ≥ 2 may raise at most one MAJOR finding
  that is new.
- The evidence says this does not help. The reviews of attempts 2 and 3
  in the blocked tasks already raised one or two MAJORs each, all new.
  One new MAJOR per attempt still fails every attempt.

### E. The orchestrator enforces B

- In a later attempt, each MAJOR finding is tagged: `[MAJOR open]`,
  `[MAJOR criterion]`, `[MAJOR regression]`, `[MAJOR fix]`. An untagged
  or other new MAJOR counts as MINOR, as `only_minor_findings` already
  does for a CHANGES with no MAJOR.
- The reviewer can still choose a tag that does not fit. The tags add
  a format that every reviewer model must follow, and a review that gets
  it wrong is accepted by accident.
- Better kept for later, if B alone does not converge.

### F. Resume the same reviewer session for later attempts

- The reviewer remembers what it asked for.
- It is no longer a fresh review, its context grows with each
  attempt, and not every harness can resume a session.

## Decision

B and C together, chosen by the maintainer:

- B makes later attempts converge on what was asked, and C makes the
  first review ask for less that the code will never meet.
- D does not change the outcome of the run above. E and F cost more
  than they add for now.

What is built:

1. The ledger's current task keeps the text of each review that asked
   for changes, with its attempt (`rejected_reviews`, a new field that
   older ledgers read as empty). The builder's `history` and `failure`
   stay as they are.
2. Once a review of the task has asked for changes, the reviewer's
   briefing has a section "Reviews of earlier attempts", each review
   clipped as its builder was told it (3000 bytes). Before that, it has
   no such section. The note to the retry of a review with no verdict,
   which was also called "Earlier review", is now "Previous try of this
   review".
3. `reviewer.md` gets the rules of B and C. An earlier finding that is
   not fixed stays MAJOR only if the other rules make it MAJOR, so one
   raised against C becomes MINOR. A fixed earlier finding is left out
   of the review, and `[MAJOR]` is written on nothing else: in a review
   with `Verdict: CHANGES`, any line with that tag counts as a MAJOR
   finding (`only_minor_findings`).
4. Tests without a model: the ledger keeps the reviews in order, with a
   `verify` failure between them, clipped as the builder was told them,
   and reads an old ledger; there is no section before a review asks
   for changes, and the section lists the reviews oldest first; and a
   scripted run whose first review of T001 asks for changes gives that
   review to the reviewer of attempt 2, and not to the first.

## Not in this decision

- The planner turns review findings into children's acceptance
  criteria when it splits a task. With C, a card that asks for those
  mutations still makes them MAJOR. Whether the split planner should
  carry MINOR-class findings forward is a separate decision.
- How well B and C work is measured on the next long run with a strong
  reviewer: the accept rate at attempts 2 and 3, the number of splits
  and blocked tasks, and whether the final review finds bugs in tasks
  accepted with MINOR findings.
