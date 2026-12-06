# ADR 0048: Send a refused word for no reasoning again with the other word

Status: accepted, 2026-12-06.

## Context

Engines do not agree on the `reasoning_effort` that turns reasoning
off. Splash 1.7.6 takes OpenAI's `none` and refuses `off` with a 400
"invalid reasoning_effort". Sushi offers `off`, and its effort table has
no `none`.

Tenaz asks for no effort for a session at `off` and leaves what the
harness sends alone. Pi sends, at `off`, what the model's
`thinkingLevelMap` in `models.json` gives for `off`, and Tenaz copies
that map from the user's own file. Maps written for Sushi say
`"off": "off"`. In the Raycaster run of 2026-12-06 (Qwen4-35B-A3B on
Splash 1.7.6, Pi 1.6.0, builders at `off`), every builder request would
have been refused, and the harness ends a session on the error. The run
worked only because the user changed the map by hand to `"off": "none"`.

## Options

### A. The proxy sends a refused word again with the other one

- On a 400 that names the effort, for a request at `off` or `none`, the
  proxy sends it once more with the other word, as it already does for
  an output limit (ADR 0046). The harness never sees the refusal.
- Once the engine takes the other word, the proxy uses it for the rest
  of the run, so only one request is refused.
- Needs no knowledge of the engine, and covers any harness that sends
  one of the two words, whichever the user's map says.

### B. The proxy reads the engine's word from `/v1/models` first

- No refused request at all.
- Each engine lists it differently, or not at all. Splash lists
  `reasoning.efforts` without `none` (only the levels that think) and
  Sushi `reasoning_efforts`. A new probe and a parser per engine, and
  an engine that lists nothing still needs A.

### C. Tenaz's Pi `models.json` writer maps `off` to the engine's word

- Fixed before the session starts, without a refused request.
- Pi only, and Tenaz would have to know the engine's word: B again. It
  would also overwrite a map the user wrote on purpose.

### D. `tenaz doctor` or the preflight detects the 400 and says how to fix it

- No change to what is sent.
- The run still fails until the user edits the map, and the preflight
  runs at `--thinking` only: a role at `off` with the run at another
  level is never tried there.

## Decision

A. On a 400 whose message names the effort ("effort" in any case), the
proxy sends a request whose `reasoning_effort` is `off` once more with
`none`, and one at `none` once more with `off`. When the engine takes
it, the proxy puts that word in place of the other in every later
request before sending it. A second refusal is passed on as it came, and
nothing is learned. A refused thinking level, such as `high`, is passed
on as before.

## Consequences

- A role at `off` works on Splash with a map written for Sushi. The
  other way round only if Sushi refuses `none` with a message that names
  the effort, which was not tried.
- The first request at `off` of a run makes one more round trip; its
  time and time to first byte include the refused one.
- The journal shows the word the engine took in the request's `sent`
  settings. The refusal itself is not journaled.
- A request is sent again once. A refusal that names both the effort
  and a limit that fits gets the limit fixed. A request refused for its
  word, then for its limit when sent again, has the limit refusal reach
  the harness. Either way nothing is learned. Neither engine seen does both:
  Sushi takes `off`, and Splash names no limit that fits.
- An engine that takes neither word costs one more round trip at every
  request at `off`, and so does one that later refuses the word it took:
  only the first word it took is kept.
- Any 400 that names the effort counts, also one that only echoes the
  request back: such a refusal costs one more round trip, and nothing is
  learned unless the engine takes the other word.
- Only the top-level `reasoning_effort` of a chat completion is renamed.
  The Responses API's `reasoning.effort` is passed on as before.
- A harness that sends no effort at `off` (fx, OpenCode, Qwen Code) gets
  the engine's default, which may think: this does not change that.
- Tested with a fake engine that refuses as Splash 1.7.6 does, and with
  Splash's source; not yet in a real run.
