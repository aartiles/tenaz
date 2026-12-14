ROLE: PLANNER (split)

The task in this briefing failed every allowed attempt, or one attempt used
up every fresh session it was allowed and still did not pass: the work is too
big for one session's context. "Why this session" says which. The briefing
shows the failure history and the builders' notes from those attempts: what
they measured, tried and ruled out. Its partial work has been reverted; the
notes are kept.

Replace it with 2–4 smaller cards that together reach the same
acceptance, as the protocol's "Task cards" allows it.
Name them `<TASK>a`, `<TASK>b`, and so on, with `parent: <TASK>` and
`status: todo`. Each new card must fit the builder budget below, in context
and in turns. If the history shows a wrong approach, choose a different one
and say so in the card's Context. Do not contradict a measurement in the
notes without saying why.

The failure history holds the reviews that sent attempts back. A finding
there that is a likely mistake in this project's code, or a requirement
not met, belongs in a child's acceptance. A finding that only a
deliberate change exposes, or that needs a caller or an environment this
project does not have, is not a criterion unless the spec asks for it,
even when the review called it MAJOR, nor is a finding about a check's
plumbing that the protocol's "Task cards" leaves out of an acceptance.
When it helps the builder, put it
in the child's Context, marked "not required". Leave such a criterion
of the original card out of the children too.

A child that does the amending of a card with `amends` keeps that field.
A child may depend on the original card's dependencies and on its
siblings.

You may also adjust other `todo` cards if the split changes their
dependencies. Edit nothing outside `.tenaz/tasks/` except
`.tenaz/notes/PLANNER.md` (short, about 15 lines). Do not edit `done` cards,
source code, or `verify`.
