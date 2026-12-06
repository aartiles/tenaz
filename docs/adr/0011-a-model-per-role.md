# ADR 0011: A model per role

Status: accepted, 2026-10-29.

## Context

A run has six session roles: bootstrap, builder, reviewer, split, replan
and final reviewer. Until now all of them were played by the one model
pinned in `run.json`. The maintainer wants a fast mixture-of-experts model
as the builder, and a slower, denser model of another family as the
reviewer and the planners. The reasons, in order:

1. A reviewer of another family does not share the builder's blind spots.
2. The bootstrap and the reviews are short sessions, where a slow model is
   affordable. The builder's sessions are the long ones and need speed.
3. On the maintainer's machine (M5 Pro, 64 GB) a 24 GB builder and a 20 GB
   reviewer fit in memory together, so no model has to be swapped out.

What was found on 2026-10-29: no local model has a measured 100 tokens per
second at 32k context on an M5 Pro. The closest is Flint 40B-A2.5B on
Kapitsa, 98 tokens per second at 32k, 24 GB. Qwen3.8-27B at 4 bits is
about 20 GB. Sushi serves neither. Kapitsa and mlx-serve serve both, in
one process.

## Options

### A. One model for every role

What Tenaz did. Simple, and the only choice on a machine that fits one
model. It cannot give the review to another family.

### B. A map from role to model, every model resident at once

- `tenaz init --model-for ROLE=ID`, repeatable, with
  `--context-window-for ROLE=N`. A role without an entry plays `--model`.
  Tenaz does not decide which role gets which model.
- The map is pinned in `run.json` (`config.roleModels`). Each session is
  opened with its role's model, and its context budget comes from that
  model's window.
- A role's model reads images when the run's does (`--vision`): there is
  no flag per role for it.
- Roles that name the same model give it the same window: the engine
  holds it with one.
- One engine serves every model in the map. Before the first session
  Tenaz checks that the engine lists each one as loaded, and names the
  ones that are not. Tenaz does not swap between them: the lease still
  unloads the LLMs only for a media job or a heavy job (ADR 0010), and
  then all of them.
- fx is the harness covered. `init` refuses a map with `--harness pi`
  (until the amendment "Pi with a map" below).

### C. Swap the models through the lease

The lease would unload the builder's model and load the reviewer's
between sessions. It works on a machine that cannot hold both, but every
review then costs two model loads, and no engine on the maintainer's
machine needs it today.

### D. Two engines

One engine per model, each in its own process. The two processes share
the memory without knowing of each other, the proxy would need an
upstream per session, and the compatibility surface doubles.

## Decision

B. C is deferred until a machine needs it; the map does not get in its
way. D is rejected.

B lands in steps: `init` pins the map and `status` shows it; then the
sessions run their role's model, fx with them; then the check before the
first session and the media lease handle every model.

One engine per run, as before. The capacity cap the engine sets after it
runs out of memory (`context_cap`) stays one for the run, whichever
model's session hit it.

## Out of scope

- Swapping LLMs through the lease when they do not fit together (C).
- Pi with a map. It is small: pass the session's model as `--model` and
  list every model of the map in the run's `models.json`. (Done: see the
  amendment "Pi with a map" below.)
- Reasoning effort per role: a separate change.
- Reading a role model's context window from the engine instead of from a
  flag.
- Running the preflight's probes (reasoning, cache, a tool call, an image)
  on each role's model. They run on the run's model.
- `tenaz doctor` checking a run's map: it runs before `init` and knows no
  run.

## Consequences

- An unattended run can review with another model family.
- Every model in the map must be loaded before `tenaz run`; a missing one
  stops the run before its first session, as a missing `--model` does.
- `run.json` files without `roleModels` load as before: every role plays
  the run's model.

## Amendment, 2026-11-01: swapping (ADR 0015)

Option C is taken up by ADR 0015. With `--swap-models`, a run keeps one
model of the map loaded at a time and swaps them through the lease
before each session; "every model in the map must be loaded before
`tenaz run`" holds only without it.

## Amendment, 2026-11-01: Pi with a map

Pi takes the map as this ADR said it would: the run's `models.json`
lists every model of the map on the run's provider, and each session's
Pi process is launched with `--model` set to its role's model. A session
on a model the file does not list is refused. A role's model without
`--context-window-for` takes the `contextWindow` the user's
`~/.pi/agent/models.json` lists for it, as `--model` does with Pi, before
falling back to the run's window; and it takes the inputs that file lists
for it unless `--vision` is given, so a text-only reviewer is not sent
images. With fx, a role's inputs are still the run's.

## Amendment, 2026-12-06: an endpoint per role (ADR 0049)

ADR 0049 lets a role be served by an endpoint other than the run's
engine, such as a cloud API, routed by the proxy. "One engine per run"
still holds for every local model: the other endpoints are never loaded,
unloaded, swapped or capped. The engine check leaves their models out;
before the first session each endpoint is asked to list its own. ADR 0049 takes
up the part of option D that needed an upstream per session.
