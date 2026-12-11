# The Pipeline Designer

The Pipeline Designer draws a pipeline as boxes on a canvas, one for each
Stage, joined in order from left to right. Build or rearrange a pipeline
there, run it to watch the data move from box to box, then put it back in
the Prompt Editor.

![The Pipeline Designer after a run: a palette of commands on the left, four boxes with the rows each passed on, and below them the second box's Stage and its output as a table](images/designer.png)

Open it with the waypoints button in the toolbar, **Session > Open Pipeline
Designer** or cmd-shift-g. It starts with the pipeline in the Prompt
Editor, or in the [Entry you are editing](notebooks.md#rerunning-and-editing),
or an empty canvas when there is none. It opens in a window of its own, on
the Session as it was when you opened it.

## Building a pipeline

- **Add** a command by clicking it in the **Commands** pane, which adds a
  box after the last one, or by dragging it onto the canvas, which puts it
  where you drop it. The pane lists every command the Session knows, the
  common ones first, and hovering one shows what it does. Type in its
  search to narrow it to the commands whose names match, and press Enter
  to add the first.
- **Edit** a box by clicking it and typing in the **Stage** pane, which
  also says what its command does. Enter keeps the change, as does doing
  anything else in the designer, and shift-Enter starts a new line. Text
  with pipes in it becomes a box for each Stage, and an empty box goes
  away.
- **Move** a box by dragging it. The pipeline runs from left to right, so
  dragging a box past another changes their order.
- **Remove** a box with its close button, or the trash button in the Stage
  pane.

A box's colored stripe says what it runs: a command, a custom command, an
external program or an expression.

Statements before the pipeline, such as `let x = 1;`, stay as they were.

## Running it

**Run** runs the Stages one at a time on a copy of the Session, as
[Stages](stages.md) do, so nothing you have changes. A dot carries the data
along each line while the Stage it feeds runs, and each box says what it
passed on, such as `6 rows`. Each Stage shows for at least a moment, even
when it takes no time, so the flow can be followed.

Click a box that ran to see what it passed on in the **Data** pane, drawn
as the Transcript draws it. A box that failed says why, in red.

A Stage that changes things outside jake stops the run, in amber, with the
reason. With **Settings > Features > Preview Past Writes** on, Stages that
write files run anyway, recording what they would write, as an
[Effect Probe](effects.md) does. **Run Held Stage** runs the Stage that
stopped, and the rest, for real.

**Apply to Prompt** puts the pipeline in the Prompt Editor of the window
that opened the designer, or in the Entry you are editing there. Enter then
runs it.

## Arranging the panes

Everything in the window is a pane, in the designer and in the script
debugger alike, and each of the two keeps a layout of its own.

- **Move** a pane by dragging its tab. Drop it on another pane's tab or in
  its middle to put the two in tabs together, or near one of its edges to
  split the space there.
- **Resize** panes by dragging the border between them.
- **Zoom In**, in the menu at the right of a pane's tabs, fills the window
  with that pane, and **Zoom Out** puts it back.
- **Hide** a pane from the same menu. The button at the right of the title
  bar lists every pane, checks the ones showing, and shows or hides each.
  The canvas and the graph always show.
- **Reset Layout**, in that list and in a pane's menu, puts everything back
  where it started.

jake keeps the layouts in `layouts.json`, beside the
[settings file](settings-and-keys.md#settings), and the window opens as you
left it. Panes keep their share of the window when it changes size.

## Debugging a script

**Open Script...** in the title bar opens a Nushell script to step through,
in place of the canvas, and the arrow beside the script's name goes back.
Opening the designer
while the Prompt Editor holds a script, such as `run build.nu --release`,
opens that script with those arguments. The `examples` folder of jake's
repository has scripts to try it on. From jake's folder, type
`run examples/find-the-bug.nu` in the prompt and press cmd-shift-g. See
[Trying it out](README.md#trying-it-out) for the others.

![The script debugger waiting in find-the-bug.nu before its insert: the graph of main's pipelines above, the Code pane with line 28 marked, the three rows that reached the insert in the Data pane, and the Variables pane with $shipped opened to its rows](images/script-debugger.png)

The script is drawn as a graph. Each pipeline is a row of boxes, one for
each element, joined from left to right through dots. The dots are
junctions, where the debugger sees what passes. A box's colored stripe
says what it runs: a command, a custom command, an external program or an
expression.

- A `def`, and each branch of an `if`, `for`, `while` or `try`, draws the
  pipelines inside it in a frame titled with its first line.
- A closure's frame sits below the box that runs it, such as an `each`,
  with a dotted arrow down to it.
- A `let` or `mut` ends its pipeline in a tag with the variable's name,
  wired to each box that reads the variable.
- A box that calls a custom command has a dashed wire to that command's
  `def`.

The wires of the picked box are bright, and the others faint.

**Debug** runs the script for real, as `nu` runs it, on a copy of the
Session. It runs the script, then its `main` with the arguments in the
field beside **main**. Files it writes are written and programs it starts
run. A box outlined in amber changes things outside jake. The run waits at
the first junction it reaches, and Debug becomes **Continue**. Hover over
the buttons beside it for their names and keys.

- **Step** (F11) waits at the next junction reached, inside a closure or
  custom command when the next box calls one.
- **Step Over** (F10) runs the next box whole, with the closures and
  commands it calls, and waits after it.
- **Step Out** (shift-F11) runs to the end of the closure or command the
  run is in.
- **Continue** (F5) runs to the next breakpoint, or to the end, when the
  **Output** pane comes forward.
- **Stop** (shift-F5) ends the run, and **Restart** starts it again.

Debug and Restart read the script again, so changes made in an editor
since show in the run, unless it was changed in the debugger.

**Pause when this pipeline starts** in the Properties pane, or F9, sets a
breakpoint on the picked box's pipeline, and its first dot turns red.
Continue then waits each time that pipeline starts, as on every pass of a
loop. Breakpoints last from one run to the next, until a change adds or
removes a pipeline.

The **Code** pane shows the script's text, highlighted as the prompt
highlights Nushell. While the run waits, the box about to run is
highlighted on the graph, and its lines are marked in the Code pane and
kept in view. A picked box has its lines shaded there too, and the pane
scrolls to them.

The **Data** pane shows what reached the box the run waits at. Click a dot,
or a box to pick the dot after it, to see the last data that passed there.
A dot fills in once data has passed it, and each box says how much it
passed on, and how many times when a closure ran it more than once.

**Variables** lists the script's variables where the run waits, as a tree.
A chevron opens a list or record to its items or fields, the first 100 of
them, and what is open stays open from one step to the next. Click any row
to see its value in the Data pane.

The **Output** pane holds what the script printed, its errors and its
result. It fills in once the run ends. The last dot, after the last box of
`main`, or of the script when it has no `main` and no `main` subcommands,
brings it forward too.

### Inspecting and changing a box

Click a box to see it in the **Properties** pane: the kind of element it
is, its line, what reached it and what it passed on, its arguments and
flags under the names its command gives them, such as `rows` for the `2`
of `first 2`, and its source.

Change an argument or the source and press Enter, or click elsewhere, to
take the edit in. The graph is drawn again from the changed script and the
title bar marks it **edited**. Debug then runs it as changed. **Save** writes
it over the script's file, and nothing else does. Going back to the
pipeline, opening another script or closing the window with edits not
saved asks whether to save them first. An edit that doesn't parse stays in
its field with the parser's error under it. The script can't change while
it runs, so Stop first.

A flag that takes no value, such as `--reverse`, and an argument that
spans lines show without a field. Change those in the source.

A junction keeps a copy of the first 1,000 rows of a list, or the first
megabyte of a stream, and passes everything on as it comes. Where the run
waits, the junction reads those rows first, to show them, so an `each`
before it can run its closure for up to 1,000 rows where the script would
have needed fewer, as with a `first 3` after it. Elsewhere it copies them
as they pass, and the script runs as it does in `nu`.

A dot that stays dim and empty is a junction that never waits, because
watching there would change what the script does. That is the dot after an
external program, after a redirection such as `o> out.txt`, and before
`complete` and the other commands that take a program's output. An `if`
condition runs without junctions.

## Limits

The boxes make one pipeline, in a line. A box can't feed two others, and
two can't join into one.

A script being debugged can't be answered when it asks for input with
`input`. The run stops there.
