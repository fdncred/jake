# jake documentation

These pages describe what jake does with your pipelines and what you can do
with its window. The [tutorial](tutorial.md) teaches jake and Nushell
together. The other pages don't teach Nushell. Where jake behaves as `nu`
does, they say so and move on.

The capitalized words, such as Entry, Block, Stage and Session, have exact
meanings, defined in [GLOSSARY.md](../GLOSSARY.md).

## Using jake

- [Tutorial](tutorial.md): short lessons to follow in jake, with
  exercises, which **Help > Tutorial** opens in a window beside it.
- [The window](the-window.md): the Transcript, Entries and Blocks, the Prompt
  Editor and the status bar.
- [Tables](tables.md): Drawn and Text views, `table` flags, nested values,
  Value Checklists, pivots, joins, column conversions, the String Builder,
  the Cell Inspector, Cell Origin, column profiles, data bars,
  right-click refinements and dataframes.
- [Charts](charts.md): `chart`, the Chart button and Switch axes.
- [Markdown](markdown.md): text drawn formatted, with its source a click away.
- [Programs in a terminal](terminals.md): `vim`, `htop`, `less` and progress
  bars inside the Transcript.
- [Stages](stages.md): what each command of a pipeline passed on, a row
  traced through them, and literals scrubbed while the preview reruns.
- [The Pipeline Designer](designer.md): a pipeline as boxes on a canvas, to
  build, reorder and run with the data moving between them, and a script's
  pipelines to step through.
- [Effects](effects.md): what a pipeline would write, delete or send,
  without doing it.
- [Live Entries](live-entries.md): a pipeline that reruns on a timer or when
  files change.
- [Comparisons](comparisons.md): what differs between two results, and
  `compare` for two files of any formats.
- [Questions and the Explorer](questions-and-explorer.md): `input`,
  `input list` and `explore`.
- [Notebooks](notebooks.md): rerunning and editing Entries in place, taking
  edits back, rewinding the Session, branching a second window, and saving
  the Transcript.
- [The Scope Panel](scope-panel.md): the Session's variables, modules and
  environment.
- [The Sources Panel](sources-panel.md): data files, SQLite tables, `stor`
  and dataframes, and the code that opens them.
- [The Loaded Files Panel](loaded-files-panel.md): the config files, modules
  and Entries Nushell has loaded, their source, and how to arrange the panels.
- [Help while typing](help-while-typing.md): Signature Help, Column Completion,
  parse errors and Command Search.
- [Copying and saving](copying-and-saving.md): the clipboard, Copy As,
  opening files from a shell, exports and Pictures.
- [Agents](agents.md): a coding agent running Nushell in jake, with what
  changes things waiting for you.
- [Settings and keys](settings-and-keys.md).

## Trying it out

The [`examples`](../examples) folder has scripts that set up data to try
features on. Each says at its top how to start it and what to try.

| Script | What it sets up | Try |
| --- | --- | --- |
| [`shop.nu`](../examples/shop.nu) | A month of orders and a list of customers | Value Checklists, Frequency, pivots, Column Completion, the Cell Inspector, Cell Origin, joins, nested values, Rewind and Branch |
| [`requests.nu`](../examples/requests.nu) | Four days of a web shop's request log | The Stage Strip, Row Trace, Scrub and the Pipeline Designer |
| [`tidy-up.nu`](../examples/tidy-up.nu) | A folder of logs, reports and prices, with commands that change them | Effects |
| [`data-sources.nu`](../examples/data-sources.nu) | CSV, JSON lines, NUON, a SQLite database and a `stor` table | The Sources Panel and `jake FILE` |
| [`config-drift.nu`](../examples/config-drift.nu) | A deploy config in YAML and the JSON it drifted to | `compare` and `jake compare` |
| [`live-sensor.nu`](../examples/live-sensor.nu) | A JSON file that gains a reading every two seconds | `jake FILE` reloading a table |
| [`find-the-bug.nu`](../examples/find-the-bug.nu) | A report with two bugs | Script debugging |
| [`number-games.nu`](../examples/number-games.nu) | FizzBuzz, primes and Collatz | Closures, branches and a breakpoint in a loop |
| [`restock.nu`](../examples/restock.nu) | A shop's stock and restock costs | Stepping into custom commands, `main` arguments and editing a box |
| [`git-activity.nu`](../examples/git-activity.nu) | Commits in the git checkout it runs in | An external program, `try` and `catch`, and the script's output |

Run the first five with `source` in jake, from jake's folder.
`live-sensor.nu` runs in a terminal beside jake. The last four are for the
debugger. Type `run examples/<script>.nu` in the prompt and press
cmd-shift-g instead of Enter.

## Inside jake

- [How jake runs Nushell](how-jake-runs-nushell.md): the Session thread, how
  values become Blocks, terminals, and which features run on a copy of the
  Session.
- [Development](development.md): building, tracking Nushell's main branch,
  logs and the snapshot mode the images here were made with.
