# `explore` does not wait

In `nu`, `explore` takes over the terminal and the pipeline waits until it
quits. jake's `explore` marks its input for the Explorer and returns at
once: the Entry ends, its result is drawn as a Table whose Nested Values
open in its place, and the Trail above it leads back. `input` and `input
list` still wait, because their answer is the pipeline's result.

## Considered options

- **Wait until the Explorer is closed, as `nu` does.** The prompt would be
  blocked while the user reads, and nothing would mark when exploring ends:
  the Table stays in the Transcript either way.
- **Open each Nested Value as its own Block, as a plain Table does.**
  Drilling several levels would fill the Entry with Tables, each wider and
  further from the one it came from.

## Consequences

- `explore` needs no answer, so the prompt stays free and the Entry has a
  result like any other: Compare, Copy, Export and Text see the level shown.
- `explore --peek`, which returns the cell under the cursor, would need the
  pipeline to wait; it fails with an error until an Explorer can answer.
- `explore` keeps the flags of `nu`'s (`--head`, `--index`, `--tail`), so
  scripts written for `nu` parse; the first two become `table` flags.
