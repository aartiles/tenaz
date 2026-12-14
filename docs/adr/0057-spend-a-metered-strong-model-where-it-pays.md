# ADR 0057: Spend a metered strong model where it pays

Status: proposed, 2026-12-14: no option is chosen and nothing is built.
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
- All 9 blocks came from a review MAJOR, most of them about hardening
  the task's own check against a deliberate change (ADRs 0055, 0056).
  They led to 16 splits, whose children asked for more of the same.
- The run used most of the user's 5-hour limit and left 7 % of the
  weekly one, with the work less than two thirds done.
- The tokens each role spent are not known: an unmetered session
  records a zero `usage` (ADR 0054). Context peaks are a proxy only: a
  Codex session re-reads its context on every model call, so the
  tokens it spends are several times its peak.

ADRs 0055 and 0056 try to make reviews converge. They change what a
review asks for, not how many reviews a run takes. Even if they work,
a run takes at least one Codex review per task and more for every
attempt sent back.

Today a run cannot change course: `init` pins each role's harness and
model in `run.json`, and `tenaz run` refuses a `run.json` whose pins
differ from what `init` would write. This run can only go on as it is,
or start again.

### What codex-acp reports

Read in the source of `@agentclientprotocol/codex-acp` 2.13.0
(`dist/index.js`, the version this run pinned):

- The answer to every `session/prompt` (ended, cancelled or failed)
  carries `usage`: `totalTokens`, `inputTokens` (without the cached
  part), `cachedReadTokens`, `cachedWriteTokens`, `outputTokens` and
  `thoughtTokens`, for that prompt alone (`PromptTokenUsage`, from
  Codex's `thread/tokenUsage/updated`). `_meta.quota.token_count` has
  the same counts, with the model name.
- `usage_update` carries only `used` and `size`: the context, which
  Tenaz already reads into `context_peak`.
- Codex's rate limits (the percentage used of each window, and when it
  resets) reach the adapter, but it shows them only in the text of its
  own `/status` command. It does not send them in a field.

Tenaz does not read `usage`: in the Rust crate the field is behind the
`unstable_end_turn_token_usage` feature of `agent-client-protocol`
(3.4.0, schema 1.12.0), which Tenaz does not turn on. The `.rpc.jsonl`
files of the run are Tenaz's translated events, not the raw ACP
messages, so they cannot show the field either.

So the cost per role can be measured, with a small fix that does not
depend on this decision (see "Separate fix").

## What "pays off" means here

The strong model is worth its quota when it changes the result: a
requirement met that the local model alone would miss, or time saved.
A review that sends back an attempt for a hole no likely mistake opens
costs quota and builder hours, and the task may still block.

The run gives no direct measure of what the reviews caught. Every
reviewed attempt had passed `verify`; whether the 121 CHANGES found bugs
that later checks or the final review would have missed is not known.
That is what the experiment below must measure.

## Options

Each option says what it costs in Codex sessions, against this run's
208, and what it risks in quality.

### A. No change: wait for ADRs 0055 and 0056

- Measure their effect on the next long run with the same roles.
- Cost: at least one review per task. With every attempt accepted on
  its first review, this run would still have taken about 78 reviews
  (one per leaf task) plus planning, about 113 sessions. The 0055/0056
  decisions measure accept rates, not quota.
- Risk to quality: none added.
- The run's quota problem stays: the weekly limit would still be the
  bound on a long goal.

### B. Codex for the few high-value roles; the per-task review on the local model

- Bootstrap, split, replan and the final reviewer stay in Codex. The
  reviewer runs on the local model, in the run's own harness.
- Cost: this run's 35 planning sessions (17 %) plus the final reviews.
  It can be set up today with `init` (no `--harness-for reviewer`).
- Risk: the local reviewer is the builder's own model. It shares the
  builder's blind spots (ADR 0011 prefers a reviewer of another
  family) and is a weaker judge. What it misses is left to `verify`,
  which Codex wrote at bootstrap, to later tasks' `verify --all`, and
  to the final review in Codex, which judges the whole goal and can
  reopen tasks.
- A weaker reviewer also sends fewer attempts back for hardening
  findings, so fewer splits and blocks: the planning roles in Codex
  get fewer sessions too.
- The local reviewer adds builder-model time: about one session per
  attempt, as long as a short build session.

### C. One review per task, at most

- A task's first attempt that passes `verify` is reviewed once. ACCEPT
  ends it. CHANGES with MAJOR findings does not reopen the task: Tenaz
  accepts the attempt and writes the findings as a new `todo` card
  (requirement-led, per ADR 0056), or as notes in
  `.tenaz/reviews/<TASK>.md` when they are MINOR.
- Cost: at most one review per leaf task, about 78 here, against 173.
  No split comes from a review, so split sessions drop too.
- Risk: code a review rejected is committed, and the fix comes later,
  in another task. A finding turned into a card can bring the
  hardening loop back unless ADR 0056's rules hold. The card queue
  grows, and replan must weigh the new cards.
- Needs code: a new outcome for a reviewed task, and the card that
  carries its findings.

### D. A review only when `verify` cannot judge the task

- Bootstrap and the planning roles mark a card `review: needed` when
  its requirements are ones `verify` cannot check: `manual`
  requirements, look and feel, wording, structure. Other cards are
  done when `verify` passes.
- A variant: review only the last attempt, when the earlier ones
  failed `verify`, as a check that the builder did not bend the checks
  to pass.
- Cost: depends on the share of cards marked. In this spec, 13 of 43
  requirements are `manual`. The variant reviews only tasks that struggled.
- Risk: the builder writes or extends its task's own checks. With no
  review, nothing judges whether those checks test the card. A weak
  check that passes is a gap only the final review can find. This is
  the role the per-task review plays today, and the one this option
  gives up.
- Needs code: the card field, the rule in the protocol and the
  planning prompts, and a gate in the review phase.

### E. A budget of Codex sessions per run, then the role falls back to local

- `init --strong-budget N` (name to be chosen) bounds the sessions a
  run may open in a subscription harness. Past it, each such role runs
  on the local model in the run's harness, and the journal records the
  switch.
- Cost: bounded by N, whatever the run does.
- Risk: the quota goes to whatever comes first. The early tasks get
  Codex reviews and the late ones do not, the final review included,
  unless the budget keeps a reserve for it. Quality then depends on the
  order of the tasks, and two runs of one brief differ in ways that are
  hard to read.
- Tenaz cannot see the quota left: codex-acp does not send it (above).
  A count of sessions, or of tokens once they are recorded, is what
  the run can bound.
- Better as a guard beside another option than as the strategy.

### F. A started run may change a role's harness and model

- `tenaz run --resume --harness-for ROLE=KIND --model-for ROLE=ID`
  (and the same with the run's own harness to bring a role back)
  re-pins the role in `run.json` with the checks of `init`, and writes
  a `roles-changed` record to the journal.
- Not a strategy by itself: it lets the user apply B, or end a quota
  problem, in a run that is already going. This run could then finish
  with a local reviewer.
- Cost: none in quota.
- Risk: one run with two reviewers is harder to compare with others,
  and the journal must say which sessions ran where (the session
  record's `harness` and `model` already do). `run.json`'s pins stop
  being fixed for a run's whole life, which scripts may assume.
- Needs code: the flags on `run`, the checks, and the record.

## The experiment that settles it

Build one brief, Pocket Roads, from the same start, three ways, with the
builder on Qwen on Sushi in each:

1. Local only, with review off (`init --set review=false`), and the
   final reviewer in Codex: `verify` and one strong review at the end.
2. Option B: planning roles and the final reviewer in Codex, the
   per-task review local.
3. This run's set-up with ADRs 0055 and 0056 (all planning and review
   roles in Codex), from a fresh start.

Arm 1 is the cheapest in quota and runs with today's flags; arm 2 too.
Arm 3 needs a week's quota of its own. With the separate fix below,
each arm records the Codex tokens per role.

Compare, per arm:

- what the final review finds, and the requirements a person checks by
  hand at the end, with the same list for every arm;
- Codex sessions and tokens, by role;
- builder hours and wall time;
- tasks done, split and blocked, and the final cycles taken.

If arm 1 meets the requirements as well as arm 3, the per-task review
in Codex does not pay for this kind of goal, and B or D is the default.
If arm 3 is clearly better and arm 2 is close to it, B is the default.
If only arm 3 is good enough, the per-task review in Codex pays, and C
or E is what bounds its cost.

## Separate fix: record Codex's tokens

Whatever is decided, the run should record what it spends:

- Turn on `agent-client-protocol`'s `unstable_end_turn_token_usage`
  feature, and read `PromptResponse.usage` at the end of an unmetered
  prompt into the session's `usage` (`input` + `cacheRead` +
  `cacheWrite` from codex-acp's split, `output`, `reasoning` from
  `thoughtTokens`).
- Keep `metered: false`: the tokens came from the vendor's backend and
  are not the engine's.
- A test with the fake ACP agent answering with `usage`, and one
  without it, which keeps today's zero.
- A small commit of its own, with a line in `CHANGELOG.md` and the
  journal fields in the README.

## Decision

Not taken. The maintainer chooses.

The author's recommendation, for the maintainer to weigh: B as the
default for a hybrid run, with F so that a run in progress (this one
included) can move to it; run the experiment's arms 1 and 2 to check
it; keep C, D and E until the experiment says the per-task review in
Codex is worth more than B gives it.
