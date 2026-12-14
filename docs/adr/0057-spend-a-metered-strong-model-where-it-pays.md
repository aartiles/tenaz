# ADR 0057: Spend a metered strong model where it pays

Status: accepted, 2026-12-14: the recommended configuration, F, G
and the usage fix are built; no real run has used them yet. Amends
ADR 0054: an unmetered session's `usage` is what the agent says its
prompts spent.
Builds on ADRs 0054 (a harness per role), 0055 (reviews of later
attempts converge) and 0056 (cards ask for what the spec asks).

## Context

ADR 0054 lets a role run in Codex CLI on the user's ChatGPT
subscription. Such a session costs no money, only quota: a limit per
5 hours and a limit per week, shared with everything else the user does
in Codex. When the quota is gone, the run waits or blocks (ADR 0054,
step 3), and so does the user's own work.

The Pocket Roads run of 2026-12-12/14 put every planning and review
role in Codex (gpt-6.2-sol) and the builder on the local model
(Qwen3.8-Flash-Next on Sushi). It is paused. Its journal shows:

- Sessions by role:

  | role      | sessions | hours | mean context peak |
  |-----------|---------:|------:|------------------:|
  | builder   |      171 |  22.9 |            37.5 k |
  | reviewer  |      173 |   2.9 |            56.6 k |
  | split     |       16 |   0.5 |            59.1 k |
  | replan    |       12 |   0.4 |            66.6 k |
  | bootstrap |        7 |   0.1 |            20.7 k |

  The final reviewer has not run yet. Of the 208 Codex sessions, 173
  (83 %) are reviews. Summed context peaks give the same share (84 %).
- Verdicts: 121 CHANGES, 43 ACCEPT, 4 with none. Attempt 1 was
  accepted 7 times in 68. Every attempt a review judged had passed
  `verify`.
- 43 tasks are done, 16 split, 9 blocked and 26 still `todo`. Of the
  43 cards that bootstrap and replan wrote, 18 are done, 7 split and
  18 not started.
- 76 of the 173 reviews (44 %) judged tasks that ended split or
  blocked, so their code was never accepted. The 43 done tasks took
  97 reviews, 2.3 each.
- All 9 blocks came from a review MAJOR. They led to 16 splits, whose
  children asked for more of the same (ADRs 0055, 0056).
- The run used most of the user's 5-hour limit and left 7 % of the
  weekly one, with the work less than two thirds done.
- The tokens each role spent were not known: an unmetered session
  recorded a zero `usage` (ADR 0054). Context peaks are a proxy only: a
  Codex session re-reads its context on every model call, so the
  tokens it spends are several times its peak.

ADRs 0055 and 0056 change what a review asks for, not how many reviews
a run takes. A run still takes at least one Codex review per task, and
more for every attempt sent back.

Before this ADR, a run could not change course: `init` pinned each
role's harness and model in `run.json`, and `tenaz run` refused a
`run.json` whose pins differed from what `init` would write. This run
could only go on as it was, or start again.

## What the reviews found

A review is worth its quota when it finds what `verify` and the later
roles would miss. To see how often that happened, the text of every
review that asked for changes was read back:

- 112 of the 121 CHANGES reviews were found with their text: in the
  next attempt's builder prompt, in a split's failure history, or in
  the project's git history. The other 9 were kept nowhere.
- Their 178 `[MAJOR]` findings were each put in one class by two
  subagents with a clean context, given the spec and the cards, one
  half each. One model's judgement, one pass; each named its
  borderline calls, which do not change the totals below by much.

| class | what it means | findings |
|---|---|---:|
| check plumbing | the task's own check is fragile: cleanup, timeouts, leaked processes, flaky waits | 67 (38 %) |
| check misses a likely mistake | the check lets a plausible, accidental regression through | 57 (32 %) |
| check fooled by a deliberate change | only a contrived change gets past the check | 35 (20 %) |
| product bug | the game's own code is wrong where a player would see it | 16 (9 %) |
| requirement not met | the spec or card asks for something that is not there | 3 (2 %) |

- 159 of the 178 (89 %) are about the task's own checks, not the game.
  Many tasks of the run built the browser and CDP helpers the checks
  use (the T002a/b, T019, T025, T032 and T036 families), so their code
  is check code, and most plumbing findings are there.
- 17 of the 112 reviews (15 %) found a product bug or an unmet
  requirement. They are real: a route that crosses itself at one
  height (R1), a camera below the road (R13), cones crossed without a
  penalty (R21), input lost or repeated between frames (R17, R24),
  barriers drawn at half their collision size (R20), a chalet that
  floats with its road-facing wall culled (R3), a canvas that leaves
  180 px empty (R2).
- Some of those the final review might have found (the chalet, the
  barriers, the empty band); the input and collision cases need a
  closer look than a review of the whole goal gives.

So the per-task review in Codex does catch real bugs, about one in
every ten reviews it runs. Most of what it sends back is about the
checks, and two fifths of that (plumbing) is not covered by ADRs 0055
and 0056, which deal with deliberate changes only.

## What codex-acp reports

Read in the source of `@agentclientprotocol/codex-acp` 2.13.0
(`dist/index.js`, the version this run pinned):

- The answer to every `session/prompt` (ended, cancelled or failed)
  carries `usage`: `totalTokens`, `inputTokens` (without the cached
  part), `cachedReadTokens`, `cachedWriteTokens`, `outputTokens` and
  `thoughtTokens`, for that prompt alone. `_meta.quota.token_count` has
  the same counts, with the model name.
- `usage_update` carries only `used` and `size`: the context, which
  Tenaz already reads into `context_peak`.
- Codex's rate limits (the percentage used of each window, and when it
  resets) reach the adapter, but it shows them only in the text of its
  own `/status` command, not in a field.

Tenaz did not read `usage` until this ADR's fix (below): in the Rust
crate the field is behind the `unstable_end_turn_token_usage` feature
of `agent-client-protocol` (3.4.0, schema 1.12.0), which Tenaz did not
turn on, and the library's `ActiveSession::send_prompt`, which Tenaz
used, passes on only the stop reason. The `.rpc.jsonl`
files of the run hold Tenaz's translated events, not the raw ACP
messages, so they cannot show the field either.

## A configuration to recommend, not to build

Which roles run in Codex is already the user's choice at `init`
(`--harness-for`, `--model-for`). Some users will spend quota on every
review because they prefer it, or because their quota or their model
makes it cheap. So the first answer is advice, not code:

- With a subscription harness, the default to recommend is Codex for
  bootstrap, split, replan and the final reviewer, and the per-task
  reviewer on the local model: here 35 sessions in place of 208, plus
  the final reviews.
- The cost is the bugs above that only the per-task review found. The
  local reviewer is the builder's own model and shares its blind spots
  (ADR 0011 prefers another family); `verify`, which Codex writes at
  bootstrap, the later tasks' `verify --all` and the final review in
  Codex stand behind it.
- `skills/tenaz/SKILL.md` and the README say this, with this run's
  figures, where they describe `--harness-for ROLE=codex`. The skill is
  what an agent reads when it sets a run up, so this changes the runs
  it starts.

The options below are for what advice cannot do: a run already
started, and a user who keeps the per-task review in Codex and wants it
to cost less.

## Options

Each says what it costs in Codex sessions, against this run's 208, and
what it risks. The first draft's B is the configuration above, so the
letters skip it.

### A. No change

- Wait for ADRs 0055 and 0056 to show on a long run.
- Cost: at least one review per task: about 113 sessions here (one per
  leaf task, plus planning) if every attempt passed its first review.
- Risk to quality: none added. The plumbing findings stay MAJOR.

### C. One review per task, at most

- A task's first attempt that passes `verify` is reviewed once. ACCEPT
  ends it. CHANGES with MAJOR findings does not reopen the task: Tenaz
  accepts the attempt and writes the findings as a new `todo` card
  (requirement-led, per ADR 0056), or as notes in
  `.tenaz/reviews/<TASK>.md` when they are MINOR.
- Cost: at most one review per leaf task, about 78 here, against 173.
  No split comes from a review.
- Risk: code a review rejected is committed, and the fix comes later,
  in another task. The 16 product bugs would each become a card, which
  is fine; the 159 check findings would too, unless the planner drops
  them, and the card queue grows.
- Needs code: a new outcome for a reviewed task, and the card that
  carries its findings.

### D. A review only when `verify` cannot judge the task

- Bootstrap and the planning roles mark a card `review: needed` when
  its requirements are ones `verify` cannot check: `manual` ones, look
  and feel, wording, structure. Other cards are done when `verify`
  passes. In this spec, 13 of 43 requirements are `manual`.
- Cost: reviews of the marked cards only.
- Risk: of the 19 real finds above, most (R1, R13, R17, R21, R24) are
  on requirements `verify` was meant to judge, and the review found
  them because the check was weak. D would have missed them. Nothing
  judges whether the builder's checks test the card.
- Needs code: the card field, the rule in the protocol and the
  planning prompts, and a gate in the review phase.

### E. A budget of Codex sessions per run, then the role falls back to local

- `init` bounds the sessions a run may open in a subscription harness.
  Past it, each such role runs on the local model in the run's harness,
  and the journal records the switch.
- Cost: bounded, whatever the run does.
- Risk: the quota goes to whatever comes first. Late tasks get weaker
  reviews, the final review too unless the budget keeps a reserve for
  it, and two runs of one brief differ in ways that are hard to read.
- Tenaz cannot see the quota left: codex-acp does not send it. It can
  count sessions, or tokens, which it now records.
- Better as a guard beside another option than as the strategy.

### F. A started run may change a role's harness and model

- `tenaz run --resume --harness-for ROLE=KIND --model-for ROLE=ID`
  (and the run's own harness, to bring a role back) re-pins the role in
  `run.json` with the checks of `init`, and writes a `roles-changed`
  record to the journal.
- This is what lets a run that is short of quota, this one included,
  move to the recommended configuration and finish.
- Cost: none in quota.
- Risk: one run with two reviewers is harder to compare with others;
  the session record's `harness` and `model` already say which sessions
  ran where. `run.json`'s pins stop being fixed for a run's whole life,
  which scripts may assume.
- Needs code: the flags on `run`, the checks, and the record.

### G. A check's plumbing is MINOR unless it breaks or fools a run

- `reviewer.md`: a check that leaks a process, keeps a temporary
  profile, misses a timeout on a rare path or loses a diagnostic is
  MINOR, unless the spec asks for it, it made `verify` hang or flake,
  it leaves a new process on every run, or it leaves state that breaks
  a later run or lets a later check pass without testing the new code.
  A check that misses a likely mistake, can pass when the code is
  wrong, or waits in a way that can race stays MAJOR (ADR 0055's rule
  C).
- As with ADR 0056's cases, the protocol's "Task cards", `split.md` and
  `replan.md` keep such plumbing out of a card's acceptance, so a card
  never asks for what the review lets through.
- Cost: none in code beyond the prompt. It would have made up to 67
  of the 178 findings MINOR; with ADR 0055's rule C on the 35
  deliberate ones, up to 102 (57 %). Fewer attempts sent back means
  fewer reviews and splits, whichever model reviews.
- Risk: a new process left on every run stays MAJOR, so the risk left
  is a leak that only shows over many runs of a process each run
  reuses. `verify`'s time limit and the run's own failures stand
  behind it.
- Like ADR 0055, it acts on a resumed run after `--refresh-templates`.

## Measuring it from now on

No separate experiment: each real run measures itself, if it records
what it spends. Built as a small change of its own:

- Tenaz turns on `agent-client-protocol`'s
  `unstable_end_turn_token_usage` feature, and reads
  `PromptResponse.usage` at the end of an unmetered prompt into the
  session's `usage`: `input`, `cacheRead` and `cacheWrite` as codex-acp
  splits them, `output`, and `reasoning` from `thoughtTokens`. It keeps
  `metered: false`: the tokens came from the vendor's backend, not the
  engine.
- It is a `SessionEvent::AgentSpent`, apart from the turn's `usage`,
  so the watchdog adds it to `usage` and no context rule or
  `context_peak` reads it: it covers every model request of the prompt,
  not one context. Tenaz sends the prompt itself to keep the answer
  whole, and holds the answer's ordered callback until the session has
  handled it, so updates sent after the answer stay after it.
- Tests: a played-back codex-acp transcript answering with `usage`,
  with its context sent before the answer; the fake ACP agent answering
  without it, which keeps today's zero. That an update sent after the
  answer stays after it is argued from the library's source: the
  playback cannot make it race the answer.

With it, the next run records Codex's tokens per session, so they can
be summed per role, and the review classes above can be counted again
on its reviews.

## Decision

Chosen by the maintainer: the recommended configuration, F, G and the
usage fix.

Why: the recommended configuration changes the runs an agent starts;
F lets a run in progress follow it; G costs only a prompt change and,
with ADR 0055's rule C, would have made up to 57 % of the 178 MAJOR
findings read back MINOR (38 % alone); the usage fix lets each run
measure itself. C and E wait until a run that follows the recommended
configuration still runs short of quota; D waits because most of this
run's real finds were on requirements `verify` was meant to judge.

What was built:

- **The recommended configuration.** `SKILL.md` and the README
  recommend Codex for bootstrap, split, replan and the final review,
  and the per-task reviewer on the local model, with the figures of
  this run.
- **F.** `tenaz run --harness-for ROLE=HARNESS --model-for ROLE=ID
  --context-window-for ROLE=N` moves a role of a started run.
  - `--model-for` alone keeps the role's harness; `--harness-for` alone
    gives it the run's model; the run's own harness or model brings it
    back. A move to Codex needs `--model-for` and
    `--context-window-for`, as at `init`, and so does a move of a role
    on an endpoint, which cannot go to Codex. The flags work with or
    without `--resume`.
  - The move is checked as `init` checks its pins, launch checks
    included, before any new agent is asked its version.
  - It is saved in `run.json` under the run lock, with a
    `roles-changed` record. Launch flags are also saved under the run
    lock, and every `tenaz run` now stops when `run.json` changed
    between reading it and taking the lock.
  - Two differences from `init`: the run's own harness or model is not
    refused but brings a role back, and `--vision` is not kept, so a
    moved role's model takes the inputs Pi's `models.json` lists for
    it.
- **G.** The reviewer, split, replan and protocol prompts treat a
  check's plumbing as MINOR unless it breaks or fools a run, and keep
  it out of task cards.
- **The usage fix.** For an unmetered agent, Tenaz reads the token
  usage codex-acp 2.13.0 sends with each prompt's answer and records
  it as the session's spend (`AgentSpent`), apart from the context the
  watchdog checks. Tenaz adds them prompt by prompt, since 2.13.0
  sends each prompt's own (the ACP schema calls them session totals);
  a prompt with no answer records none.

The Known gaps in `docs/COMPATIBILITY.md` say what is untried.
