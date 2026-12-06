# Probes run Stages again, and only Safe Stages on their own

The Stage Strip shows what each Stage of a pipeline passed on. Nushell keeps
none of that while a pipeline runs, and its values may be streams that are
gone once read. So a Probe runs the Stages again, one at a time, on a copy of
the Session as it was when the Entry was submitted. The Entry's own result
stands for its last Stage.

Running a Stage again repeats what it does. A Stage runs without asking only
when every command in it, closures included, is on a list of commands that
only read and compute. Built-in commands are on that list by category
(filters, strings, math and so on) or by name (`ls`, `open`, `sys`). Writes,
`print`, `input`, `sleep`, network requests, plugins, custom commands, aliases
and externals are not, nor is any Stage after one of them. Those run only
when the user clicks them.

## Considered options

- **Record each Stage's output while the Entry runs.** That needs a hook
  between pipeline elements, which nushell's evaluator does not have. It
  would also hold every intermediate value of every Entry in memory.
- **Run every Stage again without asking.** `save`, `rm` and `http post`
  would repeat whenever the strip opened, or as the user typed.
- **An allowlist of safe commands only, without categories.** It would
  have to name hundreds of filters and conversions, and would miss new ones.
  Categories that only compute pass; the rest must be named.

## Consequences

- A Stage shows what it passes on now, not what it passed on then. `ls`
  after a file changed shows the change. The last Stage is the exception,
  since it is the Entry's own result.
- A Probe keeps at most 10,000 items of a list and 1 MiB of a byte stream.
  Stages after a cut list see only what was kept.
- Previews of the pipeline being typed stop after two seconds.
- `print` in a Probe sends nothing to the Transcript, even when the user
  runs that Stage on purpose.
