# ADR 0049: An endpoint per role

Status: accepted, 2026-12-06. Amends ADR 0011, where every role's model
is served by the run's one engine.

## Context

ADR 0011 gave each role a model of its own, and gave two reasons to
review with another model: a reviewer of another family does not share
the builder's blind spots, and the reviews are short sessions, where a
slow model is affordable. It kept one engine per run, and rejected two
engines (its option D), partly because the proxy would then need an
upstream per session.

The strongest reviewer the maintainer can reach is often not local: a
frontier model behind a cloud API. Today Tenaz cannot use one as a role:

- A `RoleModel` is "served by the run's engine, at the run's base URL,
  through the run's provider". The proxy has one upstream, the origin of
  the run's `base_url`, and forwards each path as it came.
- No harness is given a real key. fx, OpenCode and the generic ACP agent
  are given no key, Qwen Code the key `none` and dsh the key `local`.
  Only Pi copies the user's own `apiKey` from `~/.pi/agent/models.json`,
  for the run's provider.
- Tenaz's HTTP client is built without TLS (`reqwest` with its default
  features off). Neither the proxy nor the engine adapter can reach an
  `https://` URL.
- The engine check asks the engine to list each model of the run as
  loaded: before the first session, and again after an engine error or a
  job. With `--swap-models`, the lease loads each session's model before
  the session (ADR 0015). The lease unloads every model of the map for a
  media or heavy job (ADR 0010). None of this means anything for a cloud
  API.
- The capacity cap (`context_cap`) applies to every role's budget, and
  any session's context peak can raise it (ADRs 0014, 0026, 0043).

A frontier agent can already prepare the bootstrap outside the run, and
Tenaz validates it (README, "Delegate from another agent"). That covers
work whose result is files and that happens before the run, not a review
in the middle of an unattended run.

## Options

### A. Keep one engine; the frontier agent works outside the run

- No change to Tenaz. A frontier agent reviews the finished run, as the
  README already says, or writes new cards and resumes the run.
- No cloud review between builder sessions: the run is either unattended
  or reviewed by a frontier model, not both.

### B. An endpoint per role, routed by the proxy

- `tenaz init --endpoint NAME=URL` declares an endpoint other than the
  run's, with `--endpoint-key NAME=ENV` naming the environment variable
  that holds its key. `--endpoint-for ROLE=NAME` gives a role to it,
  `--model-for ROLE=ID` names the model there, as now, and
  `--context-window-for ROLE=N` is required for it. `init` and `run`
  both refuse a run with endpoints and no proxy (`--no-proxy`).
- `run.json` pins the endpoints and their variable names, never a key.
  `tenaz run` reads each variable once as it starts and stops before the
  first session if one is missing. Every process Tenaz starts goes
  through one helper that leaves the variables out of its environment.
  That keeps the key out of the children's environments, not off the
  machine (see Out of scope).
- The helper is `tenaz_core::child_env`, in core because every crate
  that starts a process depends on it; it builds commands and starts
  none. A run holds its guard from the moment it reads `run.json`;
  no other command, which starts no session, holds one. The
  ACP library starts the agent itself and can only add variables, so
  the agent starts through `/usr/bin/env -u NAME --`, which replaces
  itself with the agent and keeps its pid. Removing the variables from
  Tenaz's own environment once read would need `unsafe` (`set_var`),
  which the workspace forbids; a patched ACP library is a fork to keep
  up; re-executing Tenaz without them would need another way to hand
  the keys to the proxy. Tenaz's own `sandbox-exec` launcher could
  remove them too, and fail closed on an agent it cannot find, but it
  would put one more Tenaz process in front of every agent; `env -u`
  leaves an agent that is not found unwrapped, where it starts nothing.
- The proxy sends `Authorization: Bearer <key>` to the endpoint, in place
  of whatever the harness sent. Other schemes (`x-api-key`, `api-key`)
  are not supported.
- The orchestrator sets the session's endpoint on a dial as it starts the
  session, from the session's role, where it sets its effort (ADR 0042).
  It clears the dial before it closes the harness. A request while no
  endpoint is set goes to the run's engine, without the key, so a request
  from a harness being stopped (ADR 0039) never spends it.
- The proxy sends a request to the endpoint's base URL: it takes off the
  `/v1` the harness was given and puts on the endpoint's own path, so an
  API at `/api/v1` works.
- `reqwest` gains TLS (rustls), for the proxy and the endpoint check.
- The proxy keeps per endpoint what it learns: the word for no reasoning
  (ADR 0048). The cache share in `tenaz status` counts only the run's
  engine. The session's record in `journal.jsonl` and each request's in
  `requests.jsonl` get a new field, `endpoint`. For a session on another
  endpoint, the request recorder reads no engine counters and does not
  wait for them, and the engine match, the memory window and the engine
  line of `tenaz status` leave its requests out.
- The lease's gate holds a request to another endpoint as it holds every
  request. No session runs during a job or a swap, so it costs nothing.
- What the proxy already does (usage, refused compaction, tool-call
  repair, the effort dial, the output limit fix of ADR 0046) applies to
  every endpoint. ADR 0046 reads Sushi's wording, so on a cloud API it
  never fires.
- A cloud model is sent requests shaped for the run's engine: the pinned
  temperature, the default output limit, the effort levels, and with Pi
  the run provider's compat (the user's, or Tenaz's default:
  `max_tokens`, no developer role). Some APIs
  refuse `max_tokens` or a temperature for their reasoning models.
  Anthropic accepted `max_tokens` and the effort in the first real run,
  which pinned no temperature; a pinned one is untried.
- A session on another endpoint is not capped by `context_cap`, does not
  raise or lower it, and does not count toward raising it. The largest
  budget the cap aims at counts only models on the run's engine.
- An endpoint other than the run's is never loaded or unloaded. The
  engine check, the lease and `--swap-models` leave its models out: a
  session on it is not swapped for, and leaves the resident model as it
  is, and `init` and `run` count only local models when they decide
  whether a run can swap. Before the first session Tenaz asks each
  endpoint to list its models, with its key, through a new port with a
  fake, and stops the run when one does not list its role's model. That
  request also carries `anthropic-version`, which Anthropic's model list
  needs, and it goes to every endpoint rather than to Anthropic's host
  alone: a host test would single out one vendor, and a server is
  expected to ignore a header it does not know.

### C. Give each harness the cloud provider directly

- The harness's configuration names the cloud API and its key; the
  proxy is bypassed for that role.
- Loses what the proxy does: usage, the journal of requests, the effort
  dial, the refused compaction. Each harness needs its own way to carry a
  key, the key ends up in a file in the run's private folder, and fx has
  none today.

### D. Two local engines

- ADR 0011's option D, which it rejected for three costs: two local
  processes sharing memory without knowing of each other, an upstream
  per session, and a compatibility surface that doubles.
- B takes the upstream per session and a new compatibility surface, not
  the shared memory: a cloud endpoint uses no local memory.

### E. Route by the request's `model`, with no dial

- Each harness names the session's model, so the proxy could pick the
  endpoint from it and keep no shared state.
- The same model id can be served by two endpoints, and a harness may
  rename it. The dial is set from the session's role, where the effort's
  is set.

## Decision

B, built in steps:

1. `init` pins the endpoints and `status` shows them.
2. TLS in `reqwest`; the proxy routes by the dial, adds the key and
   keeps its learned state per endpoint, tested with a fake second
   upstream; the helper every process starts through, with a test that a
   session's environment lacks the variable.
3. The cap, the engine check, the lease and swapping leave other
   endpoints out; the endpoint check before the first session.
4. A real run with a cloud reviewer, written up in COMPATIBILITY.

## Out of scope

- A run with no local engine. The run's own engine would need a key, and
  every piece that reads the run's base URL (the engine adapter, the
  engine metrics, the memory probe, a media API on the same origin) would
  have to work with a cloud API. B does not get in its way.
- Hiding the key from the rest of the machine. Any process of the same
  user, the model's shell included, can read the environment Tenaz
  started with: `/proc/<pid>/environ` on Linux, `ps -E` on macOS
  (checked on Darwin 27). The key may also be in the user's shell files,
  which an unsandboxed model can read. Hiding it means reading it from
  somewhere else, such as a file only Tenaz reads or the keychain.
- A token for the proxy itself. While a cloud session runs, any process
  on the machine that finds the proxy's port can spend the key through
  it, a command of the model's included.
- Prompt caching on a cloud API. Anthropic's OpenAI-compatible API has
  none; its own `/v1/messages` has it, and the proxy would have to
  translate each request, its stream, tool calls, errors and usage to
  reach it. The first real run would have cost about half with a cache
  (`docs/COMPATIBILITY.md`): cents with Haiku 5.5, more with a larger
  model. Anthropic also says that API is meant to test and compare
  models, not as a long-term or production-ready solution, which a
  native route would answer too. Worth its own ADR when a costly model
  reviews.
- A spending cap per endpoint. The journal gives the tokens per endpoint,
  which is enough to price a run; a cap that stops a run is a separate
  change.
- Endpoints for the media jobs (images, 3D). They have their own flags.
- A frontier agent taking a review session through files while the run
  waits. It makes the run wait for something outside it.
- Retries that differ per endpoint. A cloud API's rate limit gets
  whatever an engine error gets today. The first real run met no rate
  limit, so whether that is right is still open.

## Consequences

- An unattended run can review with a frontier model while a local model
  builds, with any harness.
- No key is written to `run.json`, the journal or a harness's
  configuration, and none is in the environment of a process a run
  starts. The model can still read it from Tenaz's own environment. No
  log prints request headers; one that does must leave `Authorization`
  out.
- The binary grows by a TLS stack. It trusts the system's certificates
  (the keychain on macOS, the CA bundle on Linux), not a bundle of its
  own: a Linux system without a CA bundle reaches no `https://` server.
- A cloud role costs money at every review, and a run can last hours.
  Nothing stops it yet but the run's own limits.
- The project's code and prompts leave the machine for a cloud role. The
  README says so where it shows the flags.
- `run.json` files without endpoints load as before: every role is
  served by the run's engine. `journal.jsonl` and `requests.jsonl` gain
  a field and lose none.
- Built through step 4. On 2026-12-07 a run reviewed with Haiku 5.5 on
  Anthropic's API while Qwen3.8-Flash-Next built on Sushi; its results
  are in `docs/COMPATIBILITY.md`.
