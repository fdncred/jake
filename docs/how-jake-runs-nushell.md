# How jake runs Nushell

jake is one process. It links Nushell's crates and runs a full Nushell
Session inside itself, on its own thread, and draws what that Session returns
with GPUI. There is no `nu` subprocess and no terminal emulator around it.
This page follows a pipeline from Enter to the screen.

```
Prompt Editor --source--> Session thread --events--> UI thread --> Blocks
      ^                                                  |
      +---- completions, highlighting, help <-- read-only copy of the Session
```

## One Session, one thread

The Session is one Nushell `EngineState` and `Stack`, owned by a dedicated
thread, the Session thread. The UI sends it requests to run, interrupt or rerun, and
receives events back on a channel: a Block to add, a Block that grew, the
Entry finished, the prompt changed. Evaluation never blocks drawing.

After each Entry the Session thread sends the UI a read-only copy of the
Session, cheap to clone because Nushell's tables are shared. The UI works from
that copy for everything it needs without waiting on the Session thread:
completions, highlighting, Signature Help, Command Search, the Scope Panel,
opening nested values, and turning values into text for copying. See
[ADR 0001](adr/0001-nushell-runs-in-process.md).

## Starting up

jake boots the Session the way `nu` starts its REPL. It loads the default env
and config, then your `env.nu`, `config.nu`, autoload files and registered
plugins, from the same directories `nu` uses. History is the same file `nu`
reads and writes, SQLite or plain text, whichever your config names.

A few things differ because jake is a GUI app:

- Launched from Finder, a desktop launcher or the Start menu, a GUI app
  starts in the file system root. jake starts in your home directory then,
  as a new terminal window would.
- jake's stdin reads from the null device, `/dev/null` or `NUL`, so a Nushell
  command that reads stdin can't hang on the terminal jake was launched
  from.
- Whatever Nushell or a plugin writes to stdout or stderr is collected and
  shown in the Transcript, and copied to the original stderr for whoever
  launched jake.
- `PAGER` and `GIT_PAGER` default to `cat` unless set. Windows has no `cat`,
  so there only `GIT_PAGER` does.
- On Windows a release build has no console. jake keeps a hidden one, an
  idle `cmd.exe` holding a pseudo console, which every console program it
  starts shares, so none of them pops up a window.

## Running an Entry

Pressing Enter runs one turn of `nu`'s REPL loop on the Session thread. jake
records the pipeline in history, runs `pre_execution` hooks, parses and
evaluates it, and sends its output to the UI as it comes. Then it sets
`$ans`, `LAST_EXIT_CODE` and `CMD_DURATION_MS`, keeps `cd` and `$env`
changes, runs the `env_change` and `pre_prompt` hooks, and draws the next
prompt. A parse error, or an error while running, comes back as Nushell's
own report.

## Commands jake replaces

Some Nushell commands assume a terminal. jake swaps in its own versions of
`print`, `clear`, `term size`, `table`, `run-external`, `input` and
`input list`, and adds `chart` and `explore`. Each wrapper keeps the
original's signature and help, so `help print`, completions and existing
scripts read as they do in `nu`. Only what reaches the screen changes.

| Command | In jake |
| --- | --- |
| `print` | Each value becomes a Block; printed text joins the text before it |
| `clear` | Empties the Transcript |
| `term size` | The Grid: the columns and rows the Transcript has room for |
| `table` | At the end of a Screen-bound pipeline, keeps its flags and passes the value on to be drawn; elsewhere, Nushell's `table` at the Table Width |
| `run-external` | Screen-bound programs get a pseudo-terminal; others run as in `nu` |
| `input`, `input list` | Ask the UI with an Ask Block and wait for the answer |
| `explore` | Marks its input for the Explorer and returns at once |
| `chart` | At the end of a Screen-bound pipeline, marks the value to be drawn as a chart; elsewhere passes it on |

## From value to Block

The value at the end of the pipeline becomes a Block. A formatter lays it out
the way `table` would, cell by cell, with the text `table` prints for each
value and colors from `color_config` and `LS_COLORS`. The result is a typed
Block body: a table, text, Markdown text, an error, a live terminal, or a
Note. Every body also knows its plain text, which is what copying yields.

The Block keeps the value it shows, so Copy As, Export, Compare and
refinements work on data, not on the text drawn.

Streams are shown as they arrive. A list stream shows its first rows at
once, then the rest in batches of up to 1,000 items, or whatever arrived
within 50 ms. A byte stream shows text line by line, and binary as a hex
dump. A list that opens as Text waits until it ends, since `table` lays out
the whole list, unless it takes long enough that its rows are worth drawing
first.

Text with ANSI escapes, from `ansi`, a prompt, an error report or a
program's captured output, keeps its colors. jake drops every other escape,
as a terminal that only drew text would.

## Programs in a pseudo-terminal

When an external program's stdout and stderr would both reach the screen,
`run-external` starts it in a pseudo-terminal from the `jake-term` crate:
`openpty` on macOS and Linux, ConPTY on Windows. A reader thread feeds the
program's output through an `alacritty_terminal` emulator, and the UI paints
the emulated screen as a Terminal Block at the size of the Grid. Keys go
back to the program as an xterm would send them. When the program exits, the
Block becomes its final screen as text. See
[ADR 0002](adr/0002-a-terminal-per-screen-bound-program.md) and
[Programs in a terminal](terminals.md).

## Copies of the Session

Three features run a pipeline again, and they differ in where:

| Feature | Runs on | Changes the Session | Adds history |
| --- | --- | --- | --- |
| [Rerun](notebooks.md) | The Session itself, on its own thread | Yes, as typing it would | No |
| [Live Entry](live-entries.md) | A copy taken when the Entry was submitted, on a background thread | No | No |
| [Probe](stages.md) | A copy taken when the Entry was submitted, one Stage at a time; only Safe Stages run unasked | No | No |

The copies are why a Live Entry can tick while you type, and why opening the
Stage Strip can't delete a file. The cost is that they repeat side effects
when you do let them run. See ADRs [0005](adr/0005-probes-run-stages-again.md),
[0006](adr/0006-live-entries-rerun-a-copy.md) and
[0008](adr/0008-reruns-change-the-session.md).

## Pictures

To save a Picture, jake puts a copy of the Block, without its height cap, in
a window that is never shown, and reads that window back from the GPU with
GPUI's `render_to_image`. So a Picture matches what the Transcript draws,
data bars, charts and theme included. See
[ADR 0009](adr/0009-pictures-are-read-back-from-the-gpu.md).

## Where the code is

| Path | What it holds |
| --- | --- |
| `src/engine` | The Session thread: boot, running Entries, the replaced commands, terminals, questions |
| `src/model.rs` | Entries and Block bodies, before anything is measured or painted |
| `src/format.rs` | Values laid out the way `table` lays them out |
| `src/ui` | The window: Transcript, tables, text, charts, Stage Strip, Scope Panel, Prompt Editor |
| `src/stages.rs`, `src/live.rs` | Probes and Live Entries |
| `src/diff.rs` | Comparisons and the cells a Live rerun changed |
| `src/copy.rs` | The text under the graphics, and Copy As |
| `src/notebook.rs` | The notebook file format |
| `crates/jake-term` | The pseudo-terminal and screen emulator |
