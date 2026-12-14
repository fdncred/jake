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
thread, the Session thread. The UI sends it requests to run, interrupt or
rerun, and receives events back on a channel: a Block to add, a Block that
grew, the Entry finished, the prompt changed. Evaluation never blocks
drawing.

After each Entry the Session thread sends the UI a read-only copy of the
Session, cheap to clone because Nushell's tables are shared. The UI works from
that copy for everything it needs without waiting on the Session thread:
completions, highlighting, Signature Help, Command Search, the Scope Panel,
the Loaded Files Panel, opening nested values, and turning values into text
for copying.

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
- No output is a terminal, but jake draws colors itself, so
  `use_ansi_coloring: auto` means on. jake sets
  `$env.config.use_ansi_coloring` to `true`, which stays when a hook or
  Entry changes `$env.config`. An explicit `false` stays off.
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

A `pre_execution` hook's `commandline` reads the Entry's source. While the
Entry runs, `commandline` reads an empty line, as in `nu`, whose line editor
empties when you press Enter. When the Entry or a hook fills that
line with `commandline edit`, or moves its caret with `commandline
set-cursor`, the Prompt Editor starts with that line and caret.
`commandline edit --accept` runs it as a new Entry.

## Running a key's host command

A keybinding whose event is `executehostcommand` runs its command the way
`nu` does. The command runs on the Session like an Entry, with the
`pre_execution` and `pre_prompt` hooks and `$ans` and `CMD_DURATION_MS` set
after it. History doesn't record it. While it runs, `commandline` reads
the prompt's line and caret, not an empty line. The line and caret it
leaves go back into the prompt, unless the prompt changed while it ran.

Keys you press while it runs wait until it finishes, then type into the
line it left, as `nu` reads them only after the command. jake's own
shortcuts, such as ctrl-c to interrupt it, act at once. The command gets an
Entry only when it prints something or fails. See
[Your keybindings](settings-and-keys.md#your-keybindings).

## Commands jake replaces

Some Nushell commands assume a terminal. jake swaps in its own versions of
`print`, `clear`, `term size`, `table`, `run-external`, `input` and
`input list`, and adds `chart`, `explore` and `compare`. Each wrapper keeps
the original's signature and help, so `help print`, completions and existing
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
| `compare` | jake's own: two values compared by structure, as a table of differences |

jake also wraps each command an [Effect Probe](effects.md) records, such as
`save`, `rm` and `http post`. Outside an Effect Probe the wrapper runs the
command as it is. Inside one, it records what the command would do and
passes on nothing. All of these go in before the standard library, plugins
and `config.nu` load, so custom commands, closures and std modules call
jake's versions too.

jake also runs each Entry with `$env.config.rm.always_trash` on, so `rm`
moves what it deletes to the Trash unless given `--permanent`. With
[rm Moves to Trash](settings-and-keys.md#settings) off, your config
decides.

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
`openpty` on macOS and Linux, ConPTY on Windows. A reader thread hands the
program's output to libghostty-vt, Ghostty's terminal emulator, which runs on
a thread of its own. The UI paints the emulated screen as a Terminal Block at
the size of the Grid. Keys go back to the program as an xterm would send
them. When the program exits, the Block becomes its final screen as text. See
[Programs in a terminal](terminals.md).

## Copies of the Session

Besides an Entry's own run, these features run a pipeline or a script, and
they differ in where:

| Feature | Runs on | Changes the Session | Adds history |
| --- | --- | --- | --- |
| [Rerun](notebooks.md) | The Session itself, on its own thread | Yes, as typing it would | No |
| [Live Entry](live-entries.md) | A copy taken when the Entry was submitted, on a background thread | No | No |
| [Probe](stages.md) | A copy taken when the Entry was submitted, one Stage at a time; only Safe Stages run unasked | No | No |
| [Effect Probe](effects.md) | A copy, where the commands that change things record what they would do | No | No |
| [Pipeline Designer](designer.md) Run | A copy taken when the designer opened, one Stage at a time, as a Probe | No | No |
| [Script debugging](designer.md#debugging-a-script) | A copy taken when the designer opened, running the whole script for real | No | No |

A Row Trace is a Probe on its Entry's copy, as the Stage Strip is. Stage
previews and Column Completion probe the copy of the Session the UI holds
from the last Entry.

The copies are why a Live Entry can tick while you type, and why opening the
Stage Strip can't delete a file. The cost is that they repeat side effects
when you do let them run. Script debugging is the exception. It runs the
whole script as `nu` would, so files it writes are written.

Each Entry also keeps a copy of the Session as it was before it ran.
[Rewind](notebooks.md#rewinding-the-session) makes that copy the Session
again, and after an edit it then reruns the source from before.
[Branch from Here](notebooks.md#branching) starts a second Session thread
from it, in a window of its own.

## Pictures

To save a Picture, jake puts a copy of the Block, without its height cap, in
a window that is never shown, and reads that window back from the GPU with
GPUI's `render_to_image`. So a Picture matches what the Transcript draws,
data bars, charts and theme included.

## Where the code is

| Path | What it holds |
| --- | --- |
| `src/engine` | The Session thread: boot, running Entries, the replaced commands, `compare`, terminals, questions |
| `src/model.rs` | Entries and Block bodies, before anything is measured or painted |
| `src/format.rs` | Values laid out the way `table` lays them out |
| `src/ui` | The window and what it draws: Transcript, tables, charts, panels, builders, Prompt Editor, Pipeline Designer |
| `src/stages.rs`, `src/live.rs` | Probes and Live Entries |
| `src/effects.rs` | Effect Probes and the commands they record |
| `src/trace.rs`, `src/origin.rs`, `src/scrub.rs` | Row Trace, Cell Origin and Scrub |
| `src/refine.rs`, `src/checklist.rs`, `src/pivot.rs`, `src/join.rs` | Refinements, and the Value Checklist, Pivot Builder and Join Builder that write them |
| `src/profile.rs`, `src/chart.rs` | Column profiles, and which columns a chart plots |
| `src/completion.rs`, `src/help.rs` | Column Completion and Signature Help |
| `src/scope.rs`, `src/sources.rs`, `src/loaded.rs` | What the Scope Panel, the Sources Panel and the Loaded Files Panel list |
| `src/diff.rs`, `src/structure.rs` | Comparisons, the cells a Live rerun changed, and Structural Comparisons |
| `src/script.rs` | Script debugging: a script's pipelines as a graph, run with Junctions between their elements |
| `src/agent.rs` | The MCP server behind `jake mcp` |
| `src/launch.rs` | What `jake FILE` and `jake compare` run |
| `src/copy.rs` | The text under the graphics, and Copy As |
| `src/notebook.rs` | The notebook file format |
| `src/settings.rs` | jake's settings and the settings file |
| `src/tutorial.rs` | The tutorial's lessons, read from `docs/tutorial.md`, and its practice folder |
| `crates/jake-term` | The pseudo-terminal and screen emulator |
