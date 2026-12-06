# Live Entries rerun on a copy of the Session as it was

A Live Entry runs its pipeline again on a timer or when files in its
directory change. Each rerun runs on a copy of the Session taken when the
Entry was submitted: the engine state and stack its first run saw, with the
pipeline parsed once into that copy. The Session's own engine thread is not
used, its state is never changed, and every rerun starts from the same
stack, so `$env` changes and variables set by one run do not leak into the
next.

## Considered options

- **Submit the pipeline again as a new Entry, on the Session.** That is what
  `watch` does in `nu`. It would fill the Transcript and history, change
  `$ans`, run hooks, and block the prompt for as long as each run takes.
- **Rerun on the Session as it is now.** Results would change with every
  `cd` or redefinition typed since, and a rerun would have to wait for the
  engine thread between the user's own Entries.
- **Rerun in a child `nu` process.** Definitions made in the Session, and
  anything not expressible as NUON, would be lost.

## Consequences

- A Live Entry keeps showing what its pipeline produces in the directory and
  with the definitions it was submitted with, even after the Session moves
  on.
- Reruns repeat side effects. Nothing stops a Live `save` from writing every
  second; a Live Entry that watches files ignores changes made within half a
  second after each of its runs, so it does not wake itself.
- Reruns run on a background thread while the user keeps typing, so two
  pipelines may run at once. Runs of one Live Entry never overlap: the next
  waits for the last to end.
- Output that reaches the screen in the first run, such as a program's
  terminal or `print`, is not shown again.
