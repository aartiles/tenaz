# ADR 0056: Cards ask for what the spec asks

Status: accepted, 2026-12-14: E (B and D) is built; no real run has
used it yet. Amends ADR 0055 (reviews of later attempts converge),
which left this out: its rule C now yields to the spec, not the card.
Amends ADR 0034's notes for a conflict left on a passing attempt.

## Context

ADR 0055 made a hole that only a deliberate change opens MINOR, "unless
the card asks for it". The planner writes the cards, and when it splits a
task it reads the failure history: the full text of each review that sent
an attempt back. Those reviews are the findings that 0055 now calls
MINOR. The split turns them into the children's acceptance criteria, and
the card then asks for them.

The Pocket Roads run of 2026-12-12/14 (Codex gpt-6.2-sol for split,
replan and review, Qwen3.8-Flash-Next building on Sushi) shows it:

- R4 says "The stage preview displays the supplied opening artwork."
  T002 asked that the artwork decode and be visible on the first screen
  (one bullet). After T002 and T002c were split, T002cc asks that "a
  brightness(0) filter over the image, the buttons, or either one alone
  fails", that "transparent label text fails even with the button fill
  and border intact", and that the builder "demonstrate those visual
  regressions with temporary mutations". Each came from a review of
  T002c. Label legibility is not in R4 at all: the spec makes it a
  `manual` requirement (R34, R39).
- With ADR 0055 live (tenaz 8ec3a9c), T002cc still blocked after 3
  attempts. Every review raised a CSS change made to fool the label
  check as MAJOR: `color: transparent` over a two-tone gradient, then
  over a striped fill. Rule C allowed it because the card asked.
- R33 says the game loads from a static server with no framework. The
  replan added T019, a CDP pipe for the test browser, `requires: [R33]`.
  Two splits later, T019bb and T019cc ask for timers rearmed at clock 9
  for deadline 10 and a client closed from the second `schedule` call.
  T025ab asks for injected throws before and after a close listener
  attaches. Each still names R33.
- A rough count over the run's cards: the acceptance of a first-level
  child has 126 words on average, of a grandchild 132, of a top-level
  card (written by bootstrap or replan) 83. Words such as "mutation",
  "inject", "throw", "transparent", "bogus" appear in 7 of 43
  top-level cards, 6 of 22 children and 14 of 29 grandchildren.

Each review finding was correct when it was written. Copied into a card,
it becomes a requirement that the spec never stated, and the next
reviewer, rightly, holds the builder to it.

What each role sees today:

- `split.md` asks for 2–4 cards "that together reach the same
  acceptance", and to choose a different approach when the history shows
  a wrong one. It says nothing about review findings.
- `replan.md` sees the last 12 journal records, one line each, without
  the reviews, and may add or rewrite cards. It reads the criteria of
  cards a split already wrote, and says nothing about them either.
- `reviewer.md` judges a check by "a likely mistake in this project's
  code" and makes the rest MINOR "unless the card asks for it". In a
  later attempt, an unmet "card acceptance criterion, as the spec states
  it" is MAJOR.

## Options

### A. No change

- A card means what it says, and a reviewer never overrules it.
- The cost is the run above: a split of a task blocked on hardening
  findings writes children that ask for more hardening, and the reviewer
  must hold them to it. ADR 0055 does not reach these tasks.

### B. Split and replan keep only what the spec requires; hardening goes in a note

- `split.md` and `replan.md` say: a card's acceptance asks only for what
  its requirements need, as the spec states them, and the checks that
  catch a likely mistake in this project's code. A review finding that
  only a deliberate change exposes, or that needs a caller or an
  environment the project does not have, is not a criterion. When it
  helps the builder, write it in the card's Context as a note, marked
  not required. A finding that is a likely mistake, or a requirement
  not met, stays a criterion.
- The same rule goes in the protocol's "Task cards", so bootstrap writes
  cards by it too, and builders and reviewers read what a card is for.
- Cost: the planner judges "likely", as the reviewer does under ADR
  0055 C. A real gap that a reviewer showed with a deliberate change
  (black paint that passed a "visible" check could also be a broken
  image) may be written down as a note and not checked. It is then left
  to the `verify` of later tasks and to the final review.
- Cost: it acts only on new cards. Cards already written keep their
  criteria, so a run that is resumed still has them.

### C. Each criterion names the spec requirement it serves

- Each acceptance bullet ends with the requirement it serves, for
  example `(R4)`, and the planner is told to write no bullet it cannot
  tie to one. Tenaz could check that each bullet names a requirement
  in the card's `requires`, and reject the cards otherwise.
- The run shows the limit: every T019 and T025 card already names R33
  in `requires`, and each bullet would name it too. Naming a
  requirement does not make a criterion serve it; the judgement is the
  same as in B.
- Cost: a format every planner model must follow. If Tenaz checks it, a
  split that misses one tag is thrown away and a task stays blocked
  that a looser split would have unblocked. If Tenaz does not check
  it, it is B with a tag.
- Gain: the reviewer can put a criterion next to the spec line it names,
  which helps B and D.

### D. The reviewer treats a tamper-only criterion as MINOR unless the spec asks

- In `reviewer.md`, "unless the card asks for it" becomes "unless the
  spec asks for it". A card criterion that only asks a check to resist
  a deliberate change is judged as the spec states the requirement: if
  the builder did not meet it, that is MINOR, and the reviewer writes a
  MINOR finding that the card asks for more than the spec. This is what
  the reviewer already does when a card contradicts the spec's state
  rule.
- It acts on cards that already exist, so a resumed run gets it, once
  `--refresh-templates` gives it the new prompts.
- Cost: the card is no longer the contract. A builder reads the card,
  not the reviewer's prompt, and still spends turns on the criterion;
  a planner may keep writing such criteria, and the cards stay long.
- Cost: a criterion the planner wrote on purpose for a real gap, but
  phrased as a deliberate change ("fails with `opacity: 0` on the
  parent"), becomes MINOR. A gap a likely mistake can open is still
  MAJOR, because the reviewer judges likelihood, not phrasing.

### E. B and D together

- B stops new cards from asking for hardening; D stops a card that still
  does, from an older split or a planner that misjudged, from blocking a
  task.
- Cost: both costs above. A real gap that a reviewer can only show with
  a deliberate change is not fixed in its task by any role: it is
  written down (a note on the card, a MINOR in the review), and only the
  `verify` of later tasks and the final review stand behind it.

### F. Tenaz gives the split only the findings that are still MAJOR

- Tenaz drops from the failure history every review line that is not
  `[MAJOR]`, or keeps only the last review.
- It does not help: the T002c and T002cc findings were all MAJOR when
  they were written. Tenaz cannot tell a hardening MAJOR from a real one
  without a model, and the split would lose what the builders learned.

## Decision

E (B and D), chosen by the maintainer: B removes the cause where it
enters, and D covers the cards it misses, older ones included, with no
new format. C adds a format without changing the judgement; F cannot
tell the findings apart.

What is built, in the prompts only:

1. The protocol's "Task cards" says what an acceptance asks for: what
   the card's requirements need, as the spec states them, with checks
   that catch a likely mistake. Unless the spec asks for it, not a
   check that resists a deliberate change made to fool it, nor code
   that survives a caller or an environment the project does not have.
   Such a case may go in Context as a note marked "not required"; the
   card format's Context says so. Bootstrap, builders and reviewers
   read it too, and `SKILL.md` tells an agent that writes the bootstrap
   files itself.
2. `split.md`: the children reach the original acceptance as "Task
   cards" allows it. A finding in the failure history that is a likely
   mistake, or a requirement not met, belongs in a child's acceptance;
   one that only a deliberate change exposes, or that needs a caller or
   an environment the project does not have, does not, unless the spec
   asks for it, even if the review called it MAJOR, and neither does
   such a criterion of the original card.
3. `replan.md`: a card it adds or rewrites asks only for what "Task
   cards" allows: a case that only a deliberate change exposes, or that
   needs a caller or an environment the project does not have, is not a
   criterion unless the spec asks for it, and it may take such a
   criterion out of a `todo` card.
4. `reviewer.md`: such a hole is MINOR "unless the spec asks for it".
   When a card criterion asks only for such a case and the spec does
   not, an unmet criterion is MINOR: a finding that the card asks for
   more than the spec. The same holds for a criterion that needs a
   caller or an environment the project does not have. The first check,
   "what the card asks", points to these rules, and in a later attempt
   an unmet card criterion is a new MAJOR only when they do not make it
   MINOR.
5. The note to the reviewer of an attempt that passes with a conflict
   file left (ADR 0034) says an unmet card criterion is MAJOR unless
   the reviewer's rules make it MINOR, and the note to such a builder
   asks for checks that test the card as the spec states it.
6. `builder.md`: a Context note marked "not required" is not
   acceptance; a criterion "Task cards" rules out is met as the spec
   states it, and the builder says so in its notes.
7. Tests without a model: in a scripted run, the split of a task a
   review sent back reads the finding, and the briefings of a split, a
   replan, a reviewer and a builder carry the protocol's rule and their
   own.

## Not in this decision

- Whether bootstrap writes fewer automated checks for `manual`
  requirements (T002cc's label legibility is R34/R39 work).
- How well the chosen option works is measured on the next long run with
  a strong planner and reviewer: the share of split children that ask
  for deliberate-change cases, the accept rate of split children, and
  whether the final review finds a gap that a note or a MINOR left open.
