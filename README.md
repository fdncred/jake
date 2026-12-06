# jake

A graphical Nushell REPL: a data workbench with no terminal underneath. It
is built for macOS, Windows and Linux; see [Not yet](#not-yet) for how far
each has been tried.

jake runs the Nushell you already use, including `env.nu`, `config.nu`,
autoload files, plugins, hooks, prompts and history. Its output is drawn
rather than printed. Tables are tables, text is text, and a program that
wants a terminal gets one painted inside the transcript. Copying always gives
you text.

The words this README uses (Entry, Block, Card, Terminal Block, and so on) are
defined in [GLOSSARY.md](GLOSSARY.md). The decisions behind the design are in
[docs/adr](docs/adr).

## The window

- **Toolbar**, in the title bar: Open data file, Export result, Copy result
  as, Stop, Clear, the light and dark toggle, and Settings.
- **Transcript**: one Entry per pipeline. Each Entry shows the prompt it ran
  under, the highlighted source, and its Blocks. A rail on the left is green
  for a running Entry and red for a failed one. A chip on the right shows the
  running time, then the duration and any non-zero exit code.
- **Prompt editor**: your `$env.config.prompt` (left, right and indicator),
  above a multi-line editor with Nushell highlighting. A background job's
  `commandline set-prompt` repaints it, as in `nu`.
- **Status bar**: state, working directory, the selected cells, the last exit
  code and duration, the table style and copy format, and the Nushell version.

## Output

| What the pipeline returns | How it is drawn |
| --- | --- |
| A list of records, or a record | A Table in the chosen style, with `color_config` colors |
| A string, number, date and so on | Text, styled as `table` would |
| Markdown: text whose content type is `text/markdown` | Formatted, as a Markdown viewer shows it |
| A streaming list or byte stream | Rows and lines appear as they arrive |
| An error | Nushell's own report, on a red wash |
| An external program writing to the screen | A live Terminal Block, frozen to text when it exits |

Blocks taller than about two thirds of the transcript scroll inside a cap.
**Expand**, under the Block, or cmd-shift-x for the last one, grows it to the
transcript's height. When `$env.config.table.abbreviated_row_count` is set,
tables show the first and last rows around "... N more rows", as `nu` does.

Double-click (or cmd-click) a `[table N rows]` cell to open the nested value
as its own Block.

Hover a column's header for its profile: how many rows, distinct and empty
cells it has, the kinds of value in it (`filesize 40 · string 2`), its lowest
and highest values, and for numbers, sizes, durations and dates a histogram
of how they spread. With **Data bars** on in Settings, number, size and
duration cells get a bar as long as their value, scaled to their column.

### Markdown

Text whose pipeline metadata names a Markdown content type is drawn
formatted: headings, emphasis, lists and task lists, quotes, code blocks
and tables. `to md` makes such text, and so does `open --raw` on a `.md`
file; plain `open` parses the file into a table instead. Any string can be
marked: `$text | metadata set --content-type text/markdown`. **Source**,
under the Block, shows the Markdown as written, and **Preview** formats it
again. Images written into the Markdown as `data:` URLs are shown, though
not in Pictures; images from files or the web are not, and nothing is
fetched from the network. A Picture draws it as it is shown; notebooks and
Markdown exports keep it as Markdown.

### Refining a result

Right-click a header or cell of an Entry's result for a menu that writes
nushell for you. A header offers `sort-by`, `reject`, `select` and `get`. A
cell adds `where` to keep or drop rows equal to it, and above or below it
for numbers, sizes, durations and dates. The pipeline, with the new command
on the end, goes into the prompt editor, where you can read it, change it and
press Enter: `ls | where size > 1kb` becomes
`ls | where size > 1kb | where type == file`. Picking another item while the
editor still holds that pipeline adds to it. A trailing `table` is dropped
first, as is a trailing `chart`, and values are written as NUON literals. The output of a Stage shown
from the Stage Strip refines the same way, from that Stage.

### Charts

End a pipeline with `chart` to draw its rows as a chart instead of a table:
`ls | chart`, `ls | chart bar --x name --y size`, `history | chart line`.
The kinds are `bar`, `line`, `histogram` and `scatter`. Left out, the kind
and columns come from the data: a column of dates makes a line, a column of
names makes bars and two columns of numbers make a scatter. The menus along
the chart's top change the kind and columns, and its **Table** button shows
the rows as a table again. Every table has a **Chart** button too. A chart of
a stream grows as rows arrive. A bar chart draws its first 200 rows; a
histogram counts every row. Sizes, durations and dates on the axes read as
they do in the table. Anywhere but the end of a pipeline, `chart` passes its
input on unchanged.

### Stages

An Entry whose pipeline has more than one Stage gets a **Stages** button.
It opens a Stage Strip: each command between the pipes, with what it passed
on, such as `ls 42 rows > where size > 1kb 7 rows > first 3 3 rows`. Click a
Stage to see its output as a Block above the result; click it again to hide
it.

The Stages run again on a copy of the Session, so nothing they do reaches the
transcript, history or `$ans`. Only Stages that read and compute run on
their own. A Stage that writes, prints, waits, uses the network or runs a
custom command or external program shows **run** instead, and runs, with
whatever it does, only when clicked. The last Stage shows the Entry's own
result. The others show what they pass on now: `ls` after a file changed
shows the change. See
[ADR 0005](docs/adr/0005-probes-run-stages-again.md).

While you type a pipeline, a strip above the prompt previews the same counts
for its Stages that are safe to run.

### Live Entries

The **Live** button on an Entry runs its pipeline again on its own: every 1,
2, 5, 10 or 30 seconds, or whenever a file in its directory changes. Each
result replaces the last, and table cells that changed are marked until the
next run. A line under the source says when it last ran and how much
changed; **Stop** there, or in the menu, ends it and keeps the last result.

A rerun repeats what the pipeline does, writes included. It runs on a copy
of the Session as it was when the Entry was submitted, so it sees neither
later definitions nor a later `cd`, and nothing it does reaches the
Session, history or `$ans`. Its `print` output is dropped, and a failed run
keeps the last result and shows the error in the line. Pipelines that call
`input` or `explore`, and Entries that ran a program in a terminal, have no
**Live** button. See
[ADR 0006](docs/adr/0006-live-entries-rerun-a-copy.md).

### Comparing results

**Compare** on one Entry, then **Compare with** on another, adds a
Comparison Entry that shows what differs between their results. A line above
the prompt names the result picked first; pick it again, or **Cancel**, to
let it go. Each side is taken as it is when picked, so a Live Entry can be
compared with how it was a moment ago.

Two tables are compared row by row. Rows are matched by the leftmost column
both have whose values are all different and none empty, such as `name` for
`ls` or the keys of two records; without one, by position. Only rows that
differ are shown, after a `change` column: `added`, `removed`, or a pair of
`was` and `now` rows with the cells that changed marked. A line above says
how rows were matched, how many changed, were added, were removed or are the
same, and which columns only one side has.

Anything else is compared line by line, a table as its aligned text: lines
only the first has are marked `-`, lines only the second has `+`, with three
lines of context around each change.

### Questions

`input` shows its prompt and a field in the Entry, and the pipeline waits
for Enter. With `--default`, an empty answer gives the default; with
`--suppress-output` or `--numchar` the field hides what is typed, and the
answered Block shows `(hidden)` rather than the text. `--numchar N` answers
as soon as N characters are typed.

`input list` shows its choices, a table's in aligned columns. Click a choice
or press Enter to pick the highlighted one; Up and Down move, and Esc or
**Pick nothing** returns nothing. With `--multi`, a click or Space toggles a
choice, `a` toggles them all and Enter or **Answer** returns the picks.
`--fuzzy` adds a filter field that narrows the choices as you type, best
match first, honoring `--case-sensitive` and `--per-column`. `--index`,
`--display` and `--no-table` work as in `nu`.

The keyboard moves to the question when it was in the prompt, and back once
it is answered. **Stop** ends the wait. A question cannot be answered in a
Stage preview or a Live rerun, so there `input` fails at once.

### Exploring

`explore` opens its input as a table whose nested values open in its place
at one click. A line above it leads back: `top > .a > [3]`, each level a link.
`--head false` hides the column names, `--index` numbers a list's rows and
`--tail` starts at the last row. The Entry ends at once, so the prompt stays
free while you explore; `--peek` is not supported yet. Anywhere but the end
of a pipeline, `explore` passes its input on unchanged. See
[ADR 0007](docs/adr/0007-explore-does-not-wait.md).

### Notebooks

The Transcript works as a notebook. Each finished Entry has two buttons
beside its time: **Rerun** runs it again in its place, and **Edit** puts its
source in the prompt, where Enter runs the edited pipeline in its place and
then reruns every Entry after it, top to bottom, so later results follow the
change. A line above the prompt says what Enter will do; **Cancel** lets the
edit go. **Session > Run Every Entry Again** reruns them all from the first.

Reruns run on the Session as it is now, as typing the pipeline again would:
they change variables, `$env`, the directory and `$ans`, and run hooks, but
add nothing to history. If one fails or is stopped, the Entries after it
keep their old output and say `not run again`. Comparisons are not rerun.
See [ADR 0008](docs/adr/0008-reruns-change-the-session.md).

**File > Save Notebook As** (cmd-shift-s) writes the Transcript to a
`.jakenb` file: each source, and its output as NUON values where it can and
as text where it cannot. **File > Open Notebook** (cmd-shift-o) replaces the
Transcript with a saved one. Nothing runs: each Entry shows its saved output,
marked `from notebook`, until it is rerun. Opened Entries have no Stages or
Live button until then, and colors from `ls`, as well as Charts and the
Explorer, come back as plain Tables. **File > Export as Nushell Script**
writes the sources alone as a `.nu` file, and **File > Export as Markdown**
writes each source as a code block with its output under it, tables as
Markdown tables and Markdown as it is.

### The Scope Panel

The panel button in the toolbar, **View > Show or Hide Scope Panel** or
cmd-shift-e opens the Scope Panel beside the Transcript. It lists what the
Session holds: variables, modules, active overlays and `$env`, each with its
type, or a module's description, and its value on one line. A colored bar
marks what the last Entry added or changed, such as a new `let` or the
`PWD` a `cd` moved; `CMD_DURATION_MS`, which every Entry sets, is never
marked. Each heading counts its section and what changed, and a click folds
it. The filter field lists only names containing what you type. Click a row
to insert it into the prompt: `$x` for a variable, `$env.NAME` for an
environment variable, or the name of a module or overlay.

### Help while typing

While the caret is in a command's arguments, Signature Help floats above the
prompt: the command's signature as `nu`'s status line writes it, with the
parameter being typed marked, what the command does, and what that
parameter or flag takes. **Examples** lists up to six of the command's
examples; clicking one puts it in the prompt in place of what is there.

A parse error away from the caret is underlined, and its message heads the
popup. Errors in the token being typed, and text left unfinished by an open
bracket or quote, are not reported until you move on. Esc hides the popup
until the next edit, and **Settings > Signature Help** turns both the popup
and the underline off.

**View > Search Commands** (cmd-shift-p) lists every command the Session
knows, with its description and category, narrowed as you type by fuzzy
matching on the name. Up and Down move, and Enter or a click puts the
command's name in the prompt at the caret.

### Drawn or Text

Every table Block has two views:
- **Drawn**: as a Card or in Lines, as the table style says.
- **Text**: exactly what `table` prints, colors and theme included.

**Text** and **Drawn**, under the Block, or cmd-shift-t for the last one,
switch between them. Settings > Show Tables picks which view a Block opens
as.

Ending a pipeline with `table` keeps both views. Its flags shape each view:
- `-e` draws nested lists and records as tables inside their cells (to
  `-d` levels).
- `-i`, `--no-headers`, `-a` and `--flatten` apply to both views.
- Flags only text can show (`-t`, `-w`, `-c`, `-o`) open the Block as
  Text.

Elsewhere `table` returns text as usual: `ls | table | save ls.txt`.

`$ans` after `ls | table` is the list, not its text. See
[ADR 0004](docs/adr/0004-table-passes-screen-bound-data-on.md).

Text tables never cut columns to `...` for lack of room: `table` gets as many
columns as the content needs, as if called with `--width`. To wrap them like
a terminal would, set Settings > Table Width; `--width` on the call still
wins.

External programs run in a pseudo-terminal only when their output would
reach the screen, so `vim`, `htop`, `less`, colored `ls` and progress bars
work. While a program runs, its block has the keyboard. Piped, captured and
redirected externals run exactly as in `nu`. `PAGER` and `GIT_PAGER` default
to `cat`, so output stays in the transcript. Windows has no `cat`, so there
only `GIT_PAGER` is set.

## Copying and data

- **Drag across text** and press cmd-c (ctrl-c on Windows and Linux) to copy
  exactly the characters shown.
- **Drag across table cells**, or click a header to take its column, and
  copy the same way. Cells copy in the Copy Format from Settings: as `table` prints
  them (the default), as aligned plain text, or as TSV.
- **Edit > Copy Result As** and the toolbar's copy menu convert the Result to
  table text, JSON, NUON, CSV, TSV or Markdown.
- **File > Open Data File** runs `open` on a file you pick.
  **File > Export Result As** writes the Result with `save`, in the format
  the file's extension names; a `.png` name saves a Picture instead, and is
  what it suggests for a chart.
- **File > Save Result as PNG** saves a Picture: the table you selected
  cells in, or else the last Block, drawn whole under the pipeline that made
  it, in the current theme. A table or text too long for one picture keeps
  its first rows or lines, formatted Markdown too long for one is cut at the
  bottom edge, and anything too wide is cut at the right edge; the
  notification says so. Terminal
  Blocks and questions cannot be saved this way, and on Linux, where GPUI
  cannot read a window back, nothing can.
- **File > Save Transcript As** writes the whole transcript as text.
- **File > Save Notebook As**, **Open Notebook** and the two **Export as**
  items save and open the Transcript as a notebook, a script or Markdown;
  see [Notebooks](#notebooks).

## Keys

On Windows and Linux, read ctrl for cmd. Quit and close the window there
with ctrl-shift-q and ctrl-shift-w, since ctrl-w deletes a word in the prompt
editor.

| Key | Action |
| --- | --- |
| Enter | Run the pipeline; an unfinished one (an open bracket or quote) continues on a new line |
| Up, Down | History, from the first or last line of the editor |
| Tab, shift-Tab | Complete; cycle through the menu |
| ctrl-c, cmd-. | Interrupt; off macOS, ctrl-c copies instead when something is selected |
| cmd-k, ctrl-l | Clear the transcript |
| cmd-o | Open data file |
| cmd-e | Export result |
| cmd-s | Save transcript |
| cmd-shift-s | Save notebook |
| cmd-shift-o | Open notebook |
| cmd-shift-c | Copy result as text |
| cmd-shift-x | Expand or collapse the last block |
| cmd-shift-t | Show the last table Drawn or as Text |
| cmd-shift-e | Show or hide the Scope Panel |
| cmd-shift-p | Search commands |
| Esc | Close the completion menu, or hide Signature Help |
| cmd-shift-d | Toggle light and dark |
| cmd-=, cmd--, cmd-0 | Bigger, smaller, actual-size text |
| cmd-l (ctrl-shift-l off macOS) | Focus the prompt editor |
| cmd-shift-r | Restart Nushell |

While a Terminal Block has focus, keys go to its program, including ctrl-c,
ctrl-l and Tab. cmd-v pastes into the program, and other cmd shortcuts stay
jake's. On Windows and Linux every ctrl shortcut goes to the program, as
`vim` and `emacs` want; ctrl-shift-v pastes, and the ctrl-shift shortcuts
stay jake's.

## Settings

The **Settings** menu sets:
- appearance (system, light or dark);
- the table style (Card, Lines of `table.mode`, or Card in monospace);
- whether tables open Drawn or as Text;
- whether drawn tables show data bars;
- the Table Width;
- the Copy Format;
- whether the prompt shows Signature Help and parse errors.

It also opens `config.nu`, `env.nu` and jake's own settings file. That file lives
at `~/Library/Application Support/jake/settings.json` on macOS,
`%APPDATA%\jake\settings.json` on Windows and `~/.config/jake/settings.json`
on Linux:

```json
{
  "theme": "system",
  "table_style": "card",
  "copy_format": "table",
  "table_view": "drawn",
  "table_width": 0,
  "font_size": 14.0,
  "mono_font": "",
  "block_max_height": 0.65,
  "data_bars": false,
  "signature_help": true
}
```

An empty or missing `mono_font` picks the first installed of JetBrains Mono,
Fira Code, Cascadia, Monaspace, SF Mono, Menlo, Consolas, DejaVu Sans Mono and
Liberation Mono, preferring their Nerd Font builds.
`block_max_height` is the fraction of the transcript a Block may take before
it scrolls. `table_view` is `drawn` or `text`. `table_width` is the columns
`table` may use, or 0 for no limit; the menu offers a few widths, and the file
takes any.

## Building

```sh
cargo run --release
cargo test --workspace
```

Linux builds need the development packages GPUI links against. On Debian and
Ubuntu:

```sh
sudo apt install clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libfontconfig-dev libfreetype-dev libx11-xcb-dev
```

A release build on Windows is a GUI program, so it opens no console window.
The console programs it starts share one hidden console instead of each
opening a window. A debug build keeps its console, for logs.

jake logs warnings and errors to the terminal it was started from, except
those of Nushell's parser. That parser logs an error for some unfinished
input, which the prompt editor parses as you type, and `nu` shows none of its
logs unless asked. `RUST_LOG` changes this as usual; `RUST_LOG=nu_parser=error`
brings the parser's back.

jake builds against Nushell's `main` branch through `[patch.crates-io]`, so
it runs the same Nushell as a `nu` built from main, and loads the same
config. To move to the latest main, update, then pin reedline to the revision
that Nushell commit locks, since reedline's own main may have moved past it:

```nu
cargo update
let nushell = open Cargo.lock | from toml | get package
    | where name == nu-cli | first | get source | split row '#' | last
let reedline = http get $"https://raw.githubusercontent.com/nushell/nushell/($nushell)/Cargo.lock"
    | from toml | get package | where name == reedline | first | get source
    | split row '#' | last
cargo update -p reedline --precise $reedline
```

When Nushell main changes its version, change the `nu-*` versions in
`Cargo.toml` to match.

`crates/jake-term` is the pseudo-terminal and screen emulator behind Terminal
Blocks: `openpty` on macOS and Linux, ConPTY on Windows.

For development, `--features snapshot` adds a mode that runs pipelines and
saves the window as a PNG without taking focus. Snapshot runs neither read
nor write your Nushell history:

```sh
cargo build --features snapshot
JAKE_SNAPSHOT=out.png JAKE_SNAPSHOT_RUN=$'ls\nsys host' ./target/debug/jake
```

`JAKE_SNAPSHOT_AFTER=ms` takes the picture while the last pipeline is still
running. After the pipelines, `JAKE_SNAPSHOT_SCROLL=x,y,dx,dy` scrolls the
wheel, `JAKE_SNAPSHOT_DRAG=x1,y1,x2,y2` drags the mouse,
`JAKE_SNAPSHOT_CLICKS='x,y;x,y'` clicks (`x,y,right` with the right button,
`x,y,hover` only moving there), and `JAKE_SNAPSHOT_KEYS='h i enter'` types
keys, in that order. With
`JAKE_SNAPSHOT_CLIPBOARD=1`, whatever was copied is saved next to the PNG and
your clipboard is restored afterwards.

## Not yet

- `input listen` and `input --bytes-until-any` need the process's own
  terminal, which jake does not have. `explore --peek` does not return a
  cell.
- The `display_output` hook is not run, and `print -n` does not hold its line
  open.
- Past entries keep the full prompt; the transient prompt is not used.
- Terminal Blocks do not report the mouse to programs, so mouse scrolling in
  `vim` or `less` scrolls the transcript instead.
- A command that ignores interrupts cannot be stopped. Restart starts a fresh
  session but leaves the old one running.
- On Windows a Terminal Block draws a synchronized update a program never
  ends only once more output arrives, not after a timeout.
- Windows and Linux were last built and tested with jake's first version;
  everything since (Stages and later) has been tried on macOS only. On
  Windows the window has not been used at a keyboard yet: the menu bar, the
  ctrl keys and the hidden console are untried by hand. On Linux (Ubuntu
  under WSL) the window has not been opened yet.
