# ADR 0051: Stop what was left in a group whose leader is gone

Status: accepted, 2026-12-10. Amends ADR 0031 and ADR 0039, which left
such a process alone.

## Context

ADR 0031 and ADR 0039 stop what `verify`, a heavy job or an agent
session leaves running, if, among other rules, it leads a process group
of its own. They left alone "an orphaned `&` job of another shell, in
that shell's group": a job of a shell stays in the shell's group after
the shell exits, and that was taken as the user's or the driving
agent's, not the run's.

In the Pocket Roads run of 2026-12-09 (Tenaz `b5acbfc`, Pi 1.8.0), the
agent ran model-written checks such as `checks/T012.stage.cjs` from
Pi's bash tool. The project's `verify` does not run `.cjs` files, so
only the agent ran them. Each check started headless Chrome
(`--headless=new --no-sandbox --remote-debugging-port=NNNN`, no
`--user-data-dir`) and stopped it with `child.kill()` on success, but
its failure path called `process.exit` first. 11 Chrome processes were
left, adopted by `launchd`. Chrome without `--user-data-dir` uses the
user's default profile, so the operator's Chrome would not open until
they were killed by hand.

Pi's bash tool runs each command with Node's `detached: true`, so in a
session and group of its own whose leader is the shell. The check, and
Chrome under it, stayed in that group. Once the check and the shell
exited, Chrome's parent was pid 1 and its group's leader was gone.
Checked on this Mac with Chrome 158 and a temporary profile: the main
process had parent 1, the dead shell's group, no terminal, and the
project as its working directory; its helpers were its children. It
does not lead its group, so the sweep missed it.

## Options

### A. Kill the group of each command the agent runs

- Exact for what stays in the group. Tenaz does not start these
  commands: Pi does, and an ACP agent does in its own way. Tenaz would
  have to replace Pi's shell with a wrapper that records each group, and
  could not do so for other harnesses.

### B. A private `HOME` or temporary directory for checks and the agent

- A browser started without `--user-data-dir` would then use a profile
  under that directory. It changes nothing for the left processes,
  which still hold memory and ports. Pi, `git`, `npm` and other tools
  read their configuration and caches from `HOME`, so the agent's tools
  would change. Chrome on macOS finds its profile through the system's
  user directory APIs, and whether those follow `HOME` was not checked.

### C. Record survivors in the journal

- Says what was left; stops nothing. The profile stays locked.

### D. Take a process left in a group whose leader is gone

- In the sweep of ADR 0031 and ADR 0039, a process counts as cut loose
  when it leads its group, as now, or when no process in the table has
  its group's id as its pid. All the other rules stay: born in the
  window, adopted by pid 1 or a `systemd` above Tenaz (or, for
  `verify` and heavy jobs, its parent still in the command's group), no
  terminal, Tenaz's user, not `git`, working directory inside the
  project, not born while an engine command ran. Its descendants go
  with it.
- Never a process in Tenaz's own group: its leader started Tenaz, and
  the agent's harness and the engine may run in it.
- Covers every harness whose shell tool runs a command in a group of its
  own (Pi, and Node's `detached: true` in general). Needs no new system
  call: `ps` already gives the group.

## Decision

D. It reuses the sweep, works for any harness, and stops the process
rather than only naming it. B would not stop anything, and changes the
agent's tools.

## Consequences

- What a check leaves in the group of a shell that has exited, such as
  a browser it never stopped, is stopped after `verify` or after the
  agent's session, with its descendants. A warning on Tenaz's stderr
  names the pids, as before; the journal does not record them.
- A plain `&` job, started without a terminal from inside the project
  during a session by a shell that has since exited, is now stopped
  too: for example `npm run dev &` from the shell tool of an agent
  driving Tenaz, with the project as its directory. ADR 0031 left that
  alone. It is the same kind of process as the `nohup setsid ...`
  daemon that ADR 0039 already stops, and the README and the skill
  already say not to start background processes from inside the project
  while a run goes. A job of a shell that still runs, and a job with a
  terminal, are still left alone.
- The sweep runs when the session ends. A browser left during a long
  session still holds the default profile until then. A check that
  starts a browser should pass `--user-data-dir` with a temporary
  directory; Tenaz does not enforce this.
- A leader missing from the table counts as gone. Before, a row `ps`
  did not list, or a line Tenaz could not parse, only left that one
  process out; now it can also make the members of its group
  candidates. `ps -A` lists every process on macOS and on Linux without
  `hidepid`; with `hidepid`, another user's leader is hidden. Such a
  member must still meet every other rule, its working directory in the
  project included.
- A process whose group's leader pid has been given to a new process
  looks as if its leader runs, and is missed. Pids are handed out in
  order on macOS and Linux, so this needs them to wrap around during the
  session.
- Tested with the scripted process table, and with a real `sleep`
  forked by a `perl` that made a session of its own and exited, as Pi's
  shell does, started from `verify` and from an agent session of a test
  harness. Both tests fail without this change. They pass on macOS; not
  yet run in CI on Linux, and not yet seen in a real run with Pi and
  Chrome.
