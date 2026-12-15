# jake

jake is a graphical Nushell REPL: a window with a menubar, toolbar, transcript
and status bar, where pipelines run as they do in `nu` but their output is
drawn as tables, text and program screens instead of terminal cells.

## The transcript

**Transcript**:
The scrolling record of everything run in a window, oldest at the top.
_Avoid_: Scrollback, history, console

**Entry**:
One submitted pipeline in the Transcript: the prompt it ran under, its source,
its Blocks, and how it ended.
_Avoid_: Command, cell, run

**Block**:
One piece of an Entry's output: a Table, Text, a Terminal Block, an Ask Block,
an error, or a Note.
_Avoid_: Output, result, cell

**Note**:
A muted one-line Block that stands in for output with nothing to draw, such as
an empty list.

**Ask Block**:
A Block that asks a question for a running pipeline, as `input` and `input
list` do, and waits for the answer. Once answered it shows the answer, or
`(hidden)` for a secret one.
_Avoid_: Prompt (the Prompt is where pipelines are typed), dialog

**Prompt Editor**:
The multi-line editor at the bottom of the window where pipelines are typed.
_Avoid_: Input box, line editor, command line

**Modal keymap**:
The vi or helix keys the Prompt Editor takes when `$env.config.edit_mode`
asks for them, read by reedline as `nu` reads them. It is in insert, normal
or visual state, and the prompt's indicator shows which.
_Avoid_: Vim mode, vi emulation

**Session**:
The one Nushell environment, variables and working directory that every Entry
in a window shares. Restart replaces it with a fresh one.
_Avoid_: Shell, engine, kernel

**Live Entry**:
An Entry that runs its pipeline again on its own, every few seconds or when a
file in its directory changes, on a copy of the Session as it was when the
Entry was submitted. Each result replaces the last, with the cells that
changed marked.
_Avoid_: Watch, auto-refresh, polling

**Agent Entry**:
An Entry a coding agent ran through `jake mcp`, marked Agent. Source that
could change something outside jake, define commands or set `$env` waits
first on a card, where the person runs, edits or declines it.
_Avoid_: tool call, bot entry

**Comparison**:
An Entry showing what differs between the results of two other Entries:
rows added, removed and changed, matched by a key column when there is one,
or lines added and removed. Nothing runs to make it, so it is not history.
_Avoid_: Diff, delta

**Structural Comparison**:
What `compare` finds between two values: each path whose value was added,
removed or changed, with records matched by key and list rows by a column
that tells them apart.
_Avoid_: diff

**Rerun**:
An Entry run again in its place, with its source as it was or edited there,
on the Session as it is now. Unlike a Live Entry's runs, it changes the
Session, as typing the pipeline again would, but it adds no history.
_Avoid_: Replay, re-execute

**Rewind**:
An Entry's last edit taken back: its source and the Session as they were
before the edit, then a Rerun of it and the Entries after it. On an Entry
never edited, the Session made as it was before the Entry ran, which the
Entry then says, with Undo. The Session comes from the copy each Entry keeps:
variables, `$env`, working directory and definitions. Files, `stor`,
background jobs and plugin processes don't rewind.
_Avoid_: Checkpoint, restore point, time travel

**Branch**:
A second window whose Session starts as another window's was before an
Entry ran, and runs apart from it after. Files, `stor` and plugin processes
are shared.
_Avoid_: Fork, clone

**Notebook**:
A Transcript saved to a file: each Entry's source and the output it showed.
Opening one shows that output without running anything, until its Entries
are rerun.
_Avoid_: Session file, workbook, cells

**Scope Panel**:
A panel beside the Transcript listing what the Session holds: its variables,
modules, overlays and environment, with what the last Entry added or changed
marked.
_Avoid_: Variables pane, inspector, sidebar

**Sources Panel**:
A panel beside the Transcript listing where data lives: the data files in the
Session's directory, SQLite files with their tables and columns, the `stor`
database and dataframes held in variables. A click inserts the code that opens
one.
_Avoid_: Data explorer, schema tree, database browser

**Loaded File**:
Source nushell has parsed and keeps in the Session: a config file, script or
module, an Entry, or a module of the standard library. One that changed on
disk and was loaded again is two Loaded Files.
_Avoid_: cached file, source file

**Loaded Files Panel**:
A panel beside the Transcript listing the Session's Loaded Files, as `view
files` does. A click shows one's source in the Code Pane, to read.
_Avoid_: inspector, file browser, editor

**Tutorial**:
The lessons that teach jake and Nushell together, in a window beside jake's.
A click on a lesson's code puts it in the Prompt Editor. It opens at the
lesson left last, and marks the lessons finished.
_Avoid_: Guide, walkthrough, tour

**Exercise**:
A task at the end of a lesson. jake checks it by comparing the result of
the user's Entry with what the exercise's answer gives on the same Session.
_Avoid_: quiz, challenge

**Practice Folder**:
The folder of sample files the Tutorial's lessons work in, which jake writes
and can put back as it was.
_Avoid_: Sandbox, playground

## Help while typing

**Signature Help**:
The popup above the Prompt Editor naming the command around the caret, its
parameters with the one being typed marked, and its examples, headed by the
first parse error when there is one.
_Avoid_: Tooltip, hint, intellisense

**Column Completion**:
Tab after a command that takes columns, such as `where`, offering the columns
of the data reaching it, or after `where column ==` the column's values. A
Probe of the pipeline before the caret's Stage finds them.
_Avoid_: schema completion

**Command Search**:
A searchable list of every command the Session knows, which puts the one
picked in the prompt.
_Avoid_: Palette, launcher

**History Hint**:
The rest of a command from history, drawn faintly after the caret as `nu`
draws its hints: the newest command that starts with what is typed, run in
this folder if one was. Right takes it.
_Avoid_: Autosuggestion, ghost text, Signature Help

**History Search**:
A searchable list of the commands in history, newest first, each once, that
can keep to this folder or to commands that succeeded. It puts the one picked
in the prompt.
_Avoid_: Reverse search, history menu

## Output

**Card**:
The default Table look: a rounded surface with a header band and alternating
row shades, in the interface font.

**Lines**:
The Table look drawn with the rules `$env.config.table.mode` names.

**Abbreviated Table**:
A Table that shows its first and last rows around a "... N more rows" divider,
as `$env.config.table.abbreviated_row_count` asks.

**Expand**:
Growing a Block past its usual height cap to the full height of the Transcript.
Not `table --expand`, which draws Nested Tables.
_Avoid_: Maximize, unfold

**Nested Value**:
A list or record inside a Table cell, shown as `[table N rows]`,
`[list N items]` or `{record N fields}`. It can be peeked at, drawn inside
its cell as a Nested Table, or opened as its own titled Block, or in an
Explorer in the Table's place.

**Nested Table**:
A Nested Value drawn as a Table inside its cell, as `table --expand` or the
Nested button asks.
_Avoid_: expanded table

**Explorer**:
A Table opened by `explore`, where one click opens a Nested Value in its
place and the Trail above it leads back.
_Avoid_: Pager

**Trail**:
The line above an Explorer naming each level opened, from `top` down, each a
link back to its level.
_Avoid_: Breadcrumbs, path

**Table View**:
How a table Block shows its value: Drawn, as a Card or in Lines, or Text,
exactly as `table` prints it. Every table Block can switch between the two,
and a setting picks which one it opens as. A switch on an Entry's result or a
Stage's output holds for every Stage picked after it.
_Avoid_: mode, render

**Table Width**:
The columns `table` may use for its text when not given `--width`. There is
no limit unless the setting names one, so no column is cut to `...`.

**Markdown Block**:
A text Block whose pipeline said its text is Markdown, drawn formatted. It
can switch to its Source, the Markdown as written, and back to its Preview.
_Avoid_: rendered Markdown, rich text

**Terminal Block**:
A Block showing the live screen of an external program that writes to the
screen. When the program exits it becomes Text.
_Avoid_: Terminal, console, PTY

**Screen-bound**:
Said of an external program whose output would reach the screen rather than a
pipe, a variable or a file. Only Screen-bound programs get a Terminal Block.

**Grid**:
The columns and rows the Transcript has room for, which programs see as their
terminal size.

**Column Profile**:
What one column of a table holds, shown when hovering its header: its rows,
distinct and empty cells, the kinds of value in it, its lowest and highest
values and how its numbers spread. For a column of text whose values all
read as one type under `detect type`, it says so and offers the conversion.
_Avoid_: stats, summary

**Data Bar**:
A bar behind a number, size or duration cell, as long as the value is
against the rest of its column.

**Chart**:
A table Block's rows drawn as bars, a line, a histogram or a scatter, from
one column of values and, except for a histogram, one along the bottom. It
can switch back to the table it was drawn from.
_Avoid_: plot, graph

## Working with a result

**Refinement**:
A command jake writes from a click on a result, such as
`where status == failed`, added to the end of the Entry's pipeline in the
Prompt Editor. It is never run until the user presses Enter.
_Avoid_: Filter, quick action

**Value Checklist**:
A column's distinct values with their counts, to check and uncheck, opened
from a result's header. Apply writes a Refinement: `where column in [...]`,
`not-in` when that is shorter, or a range.
_Avoid_: AutoFilter, filter dropdown

**Frequency**:
A column's values counted, most common first, as `histogram column` writes
them.
_Avoid_: value counts

**Pivot Builder**:
A panel below a result's table that picks columns to group by, one to spread
across, and what to work out over others. Apply writes a Refinement:
`group-by ... --to-table` and what follows, or `aggregate` when it is in
scope.
_Avoid_: pivot table, crosstab wizard

**Join Builder**:
A panel under the second of two Entries picked with **Join**, that picks a
key column on each side and which rows to keep. Apply writes a Refinement:
`join`, with `--left`, `--right` or `--outer`, or `where ... not-in` for
the rows with no match.
_Avoid_: merge, lookup, VLOOKUP

**Frame**:
A polars dataframe or lazyframe that a result comes from. jake shows a
dataframe's first 100 rows, and its Refinements are polars commands, such
as `polars filter`, so they run on every row.
_Avoid_: DataFrame view, preview

**String Builder**:
A panel below a result that holds text, in columns of nothing but strings,
a list of strings, one string or a program's output, with steps in rows:
Tidy, Edit, Filter, Split and Read as. It shows the step on the first few
values, and Apply writes a Refinement such as `str trim name` or
`parse "{first} {last}"`.
_Avoid_: string mode, text tools

**Bash Rewrite**:
The Nushell jake writes for an Entry that failed as bash, such as
`ls ; pwd` for `ls && pwd`, on a card under the error. It is offered only
when it parses, and runs only once the user puts it in the prompt and
presses Enter.
_Avoid_: translation, bash mode

**Cell Inspector**:
One cell of a drawn table opened under it: its cell path, type and whole
value, with ways to copy it, and on a result, Refinements that `get` or
`update` that cell.
_Avoid_: Cell editor, detail view

**Cell Origin**:
The code that made a cell's value, which jake marks in the Entry's source
while alt is held over the cell.
_Avoid_: lineage, blame

## Stages

**Stage**:
One command of a pipeline, between its pipes. Only the last pipeline of an
Entry's source has Stages. The statements before it are its prelude.
_Avoid_: Step, segment, part

**Stage Strip**:
A row of an Entry's Stages, each with what it passed on, such as "120 rows".
Under an Entry it opens from the Stages button. Above the Prompt Editor it
previews the pipeline being typed.
_Avoid_: Inspector, breadcrumb

**Probe**:
Running a pipeline's Stages again, one at a time, on a copy of the Session,
to see what each passed on. Nothing a Probe runs reaches the Transcript,
history or `$ans`.
_Avoid_: Preview run, dry run

**Safe Stage**:
A Stage whose commands only read and compute, so a Probe runs it without
asking. A custom command is judged by its body. A Stage that writes, prints,
waits, reaches the network or runs a plugin or external program isn't safe,
and neither is any Stage after it. Those run only when clicked, except that
a Stage that only writes can run as an Effect Probe.

**Effect Probe**:
A Probe in which the commands that change things outside jake, such as
`save`, `rm` and `http post`, record what they would change instead of
changing it. It stops at an external program, and does not start when the
source has something it cannot record, such as `exec` or a redirection.
_Avoid_: Dry run, simulation, what-if

**Effect**:
One change an Effect Probe recorded, such as writing `data.csv` or deleting
three paths.
_Avoid_: Side effect, action

**Row Trace**:
Following one row of a Stage's output through the Stages after it, to see
where it ends up or which Stage dropped it and why.
_Avoid_: lineage, provenance

**Scrub**:
Alt-dragging a number, size, duration or date literal in the Prompt Editor,
which steps it in its own unit and reruns the preview from its Stage.
_Avoid_: slider, spinner

**Pipeline Designer**:
A window that draws a pipeline's Stages as boxes joined from left to right,
to add, edit, reorder and run them, with what each passed on in its box. It
also draws a whole script as a graph of those boxes, to debug it and change
it.
_Avoid_: flow editor, node graph

**Pane**:
A part of a window the user can move, resize, hide or zoom, such as the
designer's Stage, the debugger's Variables or the Scope Panel. Each has a tab
with its name. The Transcript and the Prompt Editor are not Panes.
_Avoid_: dock, widget, view

**Layout**:
Where a window's Panes are and how big, which jake keeps from one run to the
next.
_Avoid_: workspace, perspective

**Junction**:
A point before, between or after the elements of a pipeline in a script
being debugged, where the Pipeline Designer records what passes and the run
can wait.
_Avoid_: tap, probe point

## Copying

**Text Layer**:
The selectable text beneath every Block's graphics. Copying always yields the
Text Layer, never pixels.

**Copy Format**:
The setting that decides how selected Table cells become text: as `table`
prints them, as aligned plain text, or as tab-separated values.

**Copy As**:
Converting the Result to table text, JSON, NUON, CSV, TSV or Markdown and
putting it on the clipboard.

**Result**:
The value Copy As and Export act on: the selected cells if there are any,
otherwise the newest Block that holds a value.
_Avoid_: Output, last value

**Picture**:
A PNG of one Block drawn whole, as the Transcript draws it, under the source
of the Entry it belongs to.
_Avoid_: Screenshot, image export
