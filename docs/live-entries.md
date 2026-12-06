# Live Entries

**Live** on an Entry reruns its pipeline on its own: every 1, 2, 5, 10 or 30
seconds, or whenever a file in its directory changes. Each result replaces
the last, and table cells that changed are marked until the next run.

<img src="images/live.png" width="1154" alt="A Live Entry rerunning every second, with the changed cells marked">

A line under the source says how often it runs, when it last ran and how many
cells changed. **Stop** there, or in the Live menu, ends it and keeps the
last result.

## What a rerun sees

A rerun runs on a copy of the Session as it was when the Entry was
submitted. It doesn't see definitions you made later or a later `cd`, and
nothing it does reaches the Session, history or `$ans`. Each rerun starts
from the same copy, so a variable or `$env` change made by one run doesn't
carry into the next.

That makes a Live Entry answer "what does this pipeline show now?" without
disturbing anything else. It runs on a background thread while you keep
working, so your next Entry doesn't wait for it. Runs of one Live Entry never
overlap; the next waits for the last to finish.

## Things to know

- A rerun repeats what the pipeline does, writes included. A Live `save`
  writes on every run.
- An Entry watching for file changes ignores changes made in the half second
  after each of its runs, so it doesn't wake itself.
- `print` output is dropped, and output that reached the screen in the first
  run, such as a program's terminal, isn't shown again.
- A failed run keeps the last result and shows the error in the line under
  the source.
- Pipelines that call `input` or `explore`, and Entries that ran a program in
  a terminal, have no **Live** button.

Live Entries differ from [Reruns](notebooks.md), which run on the Session
itself and change it. See
[ADR 0006](adr/0006-live-entries-rerun-a-copy.md).
