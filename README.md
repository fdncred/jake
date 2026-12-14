# jake

A graphical Nushell REPL: a data workbench with no terminal underneath.

![A tour of jake: tables, column profiles, refinements, Stages, Live Entries, Comparisons, Markdown, notebooks, Signature Help, the Scope Panel and vim in the Transcript](docs/images/tour.gif)

jake runs the Nushell you already use, with your `env.nu`, `config.nu`,
plugins, hooks, prompt and history, and draws the output instead of printing
it. A table is drawn as a table whose cells you can select, chart and filter
with a click. A program that wants a terminal gets one inside its Entry.
Copying always gives you text.

![jake's window with a table and a bar chart in the Transcript](docs/images/window.png)

New to jake or to Nushell? Pick **Help > Tutorial** and follow its lessons in
a window beside jake, or [read them here](docs/tutorial.md). It keeps your
place, checks its exercises against what you run, and has lessons for
people coming from bash and for large data. Type bash out of habit, and
jake [writes the Nushell for it](docs/help-while-typing.md#bash).

## What it does

- [Tables](docs/tables.md) are drawn as Cards or in Lines, or exactly as
  `table` prints them. Hover a header for a profile of the column. A dot
  on the header of a column of text means its values read as numbers,
  dates or another type, and its profile offers the conversion.
- Right-click a cell or header, and jake
  [writes a `where`, `sort-by` or `select`](docs/tables.md#refining-a-result)
  into the prompt for you to run. A
  [Value Checklist](docs/tables.md#value-checklists), a
  [pivot](docs/tables.md#pivots-and-frequencies), a
  [join](docs/tables.md#joining-two-tables), a
  [conversion](docs/tables.md#converting-a-column) or an
  [edited cell](docs/tables.md#inspecting-a-cell) writes its code the same
  way.
- A polars [dataframe](docs/tables.md#dataframes) shows its first 100 rows
  with its size and column types, and the menus, the Pivot Builder and the
  Join Builder write polars commands for it, so the work runs in polars.
- The [String Builder](docs/tables.md#working-with-text) writes `str`,
  `split`, `parse` and `detect columns` steps for a column of text, a list
  of strings or a program's output, and shows each step on the first few
  values before you run it.
- Hold alt over a cell to mark
  [the code that made it](docs/tables.md#where-a-value-came-from).
- [`chart`](docs/charts.md) draws a pipeline's rows as bars, a line, a
  histogram or a scatter, and **Switch axes** trades the columns along the
  bottom and up the side.
- Text marked as [Markdown](docs/markdown.md) is drawn formatted.
- `vim`, `htop`, `less` and progress bars run in a
  [terminal inside their Entry](docs/terminals.md).
- The [Stage Strip](docs/stages.md) shows what each command of a pipeline
  passed on, and a [Row Trace](docs/stages.md#tracing-a-row) follows one row
  through it. Alt-drag a number in the prompt to
  [scrub](docs/stages.md#scrubbing-a-literal) it and watch the counts change.
- [Effects](docs/effects.md) shows what a pipeline would write, delete, move
  or send, without doing it.
- The [Pipeline Designer](docs/designer.md) draws a pipeline as boxes on a
  canvas, to add, edit and reorder Stages, and runs it with the data moving
  from box to box. It also steps through a whole script, element by
  element.
- [Live Entries](docs/live-entries.md) rerun on a timer or when files change,
  and mark the cells that changed.
- [Comparisons](docs/comparisons.md) show what differs between two results,
  row by row, and [`compare`](docs/comparisons.md#comparing-two-files)
  compares two files whatever their formats.
- [`input`, `input list` and `explore`](docs/questions-and-explorer.md) work
  in the window.
- Entries can be rerun or edited in place, and the Transcript saves as a
  [notebook](docs/notebooks.md).
  [Rewind](docs/notebooks.md#taking-back-an-edit) takes an edit back and
  recalculates, or puts the Session back to before an Entry ran, and
  [Branch from Here](docs/notebooks.md#branching) tries another approach in a
  second window.
- The [Scope Panel](docs/scope-panel.md) lists variables, modules and `$env`,
  marking what the last Entry changed.
- The [Sources Panel](docs/sources-panel.md) lists the data files, SQLite
  tables, `stor` tables and dataframes at hand, and writes the code that opens
  one.
- The [Loaded Files Panel](docs/loaded-files-panel.md) lists the config files,
  modules and Entries Nushell has loaded, and shows the source of any of them.
- [Signature Help](docs/help-while-typing.md) shows the signature and
  examples of the command you are typing, and Command Search finds any
  command by name.
- [History](docs/help-while-typing.md#history) works as in `nu`: Up brings
  back the commands that start with what you typed, and a faint hint offers
  the rest of one you ran before. ctrl-r searches all of history, in this
  folder or everywhere.
- [vi and helix](docs/settings-and-keys.md#vi-and-helix) editing follows
  `$env.config.edit_mode`, with reedline's own keys, so the prompt edits as
  it does in `nu`.
- [Agents](docs/agents.md) such as Claude Code can run Nushell in jake through
  `jake mcp`. Their calls show as Entries, and anything that changes files
  waits for you on a card that shows what it would change.
- Results [copy and export](docs/copying-and-saving.md) as JSON, NUON, CSV,
  TSV or Markdown, and most Blocks save as PNG pictures.
- `jake orders.csv` [opens a data file](docs/copying-and-saving.md#files) as
  a table that reloads when the file changes.

<img src="docs/images/refine-menu.png" width="604" alt="The right-click menu for a cell of ls, offering where, sort-by, reject, select and get">

<img src="docs/images/stages.png" width="644" alt="The Stage Strip showing what the second Stage of a pipeline passed on">

The [documentation](docs/README.md) covers each of these, and
[how jake runs Nushell](docs/how-jake-runs-nushell.md) inside itself.
[GLOSSARY.md](GLOSSARY.md) defines the words jake uses. The
[`examples`](examples) folder has scripts to try the table tools, Stages,
Effects, the Sources Panel, `compare` and the script debugger on, each with
its steps at the top. See [Trying it out](docs/README.md#trying-it-out).

## Install

Each [release](https://github.com/fdncred/jake/releases) has binaries for
macOS, Linux and Windows, on x86_64 and ARM64. The installer scripts put
`jake` in `~/.cargo/bin`. On macOS and Linux:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/fdncred/jake/releases/latest/download/jake-installer.sh | sh
```

On Windows:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/fdncred/jake/releases/latest/download/jake-installer.ps1 | iex"
```

[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) downloads the
same binaries. jake isn't on crates.io, and a different crate there has the
name, so give binstall this repository:

```sh
cargo binstall --git https://github.com/fdncred/jake jake
```

binstall looks for the release that matches the version in `Cargo.toml` on
`main`. If there is none, it builds from source, as below.

On Linux, jake adds itself to your app launcher when it starts. It writes
`jake.desktop` to `~/.local/share/applications` and its icon to
`~/.local/share/icons/hicolor`, under `$XDG_DATA_HOME` when that is set.
Wayland shows jake's icon only through that entry. jake rewrites the entry
if you run it from somewhere else. To uninstall, delete those files too.

## Building

```sh
cargo run --release
```

Linux needs a few development packages first. See
[Development](docs/development.md). jake builds against Nushell's `main`
branch, so it runs and loads config the same way a `nu` built from main does.

## Status

jake is written for macOS, Windows and Linux. Windows and Linux were last
built and tested with jake's first version. Everything since, from Stages
on, has been tried on macOS only. On Windows the window has not been used at
a keyboard yet, so the menu bar, the ctrl keys and the hidden console are
untried by hand. On Linux, tried as Ubuntu under WSL, the window has not been
opened yet.

Not done yet:

- `input listen` and `input --bytes-until-any` need a terminal jake doesn't
  have, and `explore --peek` doesn't return a cell.
- The `display_output` hook doesn't run, and `print -n` doesn't hold its line
  open.
- Past Entries keep the full prompt. The transient prompt isn't used.
- Terminal Blocks don't report the mouse to programs, so scrolling in `vim`
  or `less` scrolls the Transcript.
- A command that ignores interrupts can't be stopped. Restart starts a fresh
  Session but leaves the old one running.
- On Windows, a Terminal Block draws a synchronized update that a program
  never ends only when more output arrives, not after a timeout.
- Saving PNGs doesn't work on Linux, where GPUI can't read a window back.
