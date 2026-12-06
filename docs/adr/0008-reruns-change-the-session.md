# Reruns change the Session; Live Entries do not

An Entry can be rerun in its place, alone or after an edit with the
Entries below it. A Rerun runs on the Session as it is now, on the engine
thread, the same way a typed pipeline does: hooks run, and `$ans`,
`LAST_EXIT_CODE`, `CMD_DURATION_MS`, variables, `$env` and the directory
change. Only history is left alone. A Live Entry's runs, by contrast, use a
copy of the Session as it was when the Entry was submitted and change
nothing (ADR 0006).

The two answer different questions. A Live Entry asks "what does this
pipeline show now?", so it must not disturb anything. A Rerun asks "what
would this Transcript show if I had typed this instead?", which only holds
if each Entry sees what the ones above it left behind.

## Considered options

- **Rerun on a copy of the Session, as Live Entries do.** An edited `let`
  or `cd` could not reach the Entries below it, and rerunning them would
  show nothing new.
- **Rerun on a copy of the Session as it was when the Entry first ran.**
  Closer to the original order, but Entries rerun after it would see a
  Session that never existed: the old state up to the edit, then the new.
- **Add each Rerun to history.** History would fill with repeats; the
  pipeline was typed once.

## Consequences

- Rerunning an Entry repeats its side effects, writes included, as typing
  it again would.
- The Session after a Rerun reflects the Rerun, not the Transcript's order:
  rerunning an Entry halfway up leaves what it set in place for the next
  Entry typed.
- Entries rerun one at a time, each after the one above finishes, so each
  sees what the last left behind. One that fails or is stopped ends the
  chain, and the rest keep their old output, marked as not run again.
- Opening a Notebook runs nothing, so a Notebook from someone else cannot
  run code until each Entry is rerun.
