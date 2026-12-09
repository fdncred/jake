# The Pipeline Designer

The Pipeline Designer draws a pipeline as boxes on a canvas, one for each
Stage, joined in order from left to right. Build or rearrange a pipeline
there, run it to watch the data move from box to box, then put it back in
the Prompt Editor.

![The Pipeline Designer after a run: four boxes with row counts on the lines between them, and the second box's output below as a table](images/designer.png)

Open it with the waypoints button in the toolbar, **Session > Open Pipeline
Designer** or cmd-shift-g. It starts with the pipeline in the Prompt
Editor, or an empty canvas when there is none. It opens in a window of its
own, on the Session as it was when you opened it.

## Building a pipeline

- **Add** a command by clicking it in the palette on the left, which adds a
  box after the last one, or by dragging it onto the canvas, which puts it
  where you drop it.
- **Edit** a box by clicking it and typing: its text is in the field under
  the canvas. Enter keeps the change, as does doing anything else in the
  designer. Text with pipes in it becomes a box for each Stage, and an
  empty box goes away.
- **Move** a box by dragging it. The pipeline runs from left to right, so
  dragging a box past another changes their order, and the numbers on the
  boxes follow.
- **Remove** a box with its close button.

Statements before the pipeline, such as `let x = 1;`, stay as they were.

## Running it

**Run** runs the Stages one at a time on a copy of the Session, as
[Stages](stages.md) do, so nothing you have changes. A dot carries the data
along each line while the Stage it feeds runs, and the line out of each box
says what that box passed on, such as `6 rows`. Each Stage shows for at
least a moment, even when it takes no time, so the flow can be followed.

Click a box that ran to see what it passed on below the canvas, drawn as
the Transcript draws it. A box that failed says why, in red.

A Stage that changes things outside jake stops the run, in amber, with the
reason. With **Settings > Features > Preview Past Writes** on, Stages that
write files run anyway, recording what they would write, as an
[Effect Probe](effects.md) does. **Run Held Stage** runs the Stage that
stopped, and the rest, for real.

**Apply to Prompt** puts the pipeline in the Prompt Editor of the window
that opened the designer, where Enter runs it.

## Debugging a script

**Open Script...** in the toolbar opens a Nushell script to step through,
in place of the canvas; **Pipeline** goes back. Opening the designer while
the Prompt Editor holds a script, such as `nu build.nu --release`, opens
that script with those arguments.

![The script debugger waiting before an each: rows of boxes for each pipeline of the script, indented under def main, with row counts under the boxes that ran, the table that reached the each in the Data pane, and the script's variables beside it](images/script-debugger.png)

Each pipeline of the script is a row of boxes, one for each element, with
the line it starts on at the left. Rows sit indented under the `def`,
`for`, `if` or closure that holds them, and a `let` shows its name before
the boxes of the pipeline it binds. The dots between boxes are junctions,
where the debugger sees what passes.

**Debug** runs the script for real, as `nu` runs it, on a copy of the
Session: the script, then its `main` with the arguments in the field
beside **main**. Files it writes are written and programs it starts run;
a box outlined in amber changes things outside jake. The run waits at the
first junction it reaches.

- **Step** (F11) waits at the next junction reached, inside a closure or
  custom command when the next box calls one.
- **Step Over** (F10) runs the next box whole, with the closures and
  commands it calls, and waits after it.
- **Step Out** (shift-F11) runs to the end of the closure or command the
  run is in.
- **Continue** (F5) runs to the next breakpoint, or to the end.
- **Stop** (shift-F5) ends the run, and **Restart** starts it again.

Debug and Restart read the script again, so changes made in an editor
since show in the run.

Click the dot beside a row's line number to set a breakpoint there:
Continue then waits each time that pipeline starts. Breakpoints last from
one run to the next, until the script changes.

While the run waits, the box about to run is highlighted and the **Data**
pane shows what reached it. Click a junction, or a box to pick the junction
after it, to see the last data that passed there. Each box says how much
it passed on, and how many times when a closure ran it more than once.
**Variables** lists the script's variables where the run waits; click one
to see its value. **Output** has what the script printed, its errors and
its result.

A junction keeps a copy of the first 1,000 rows of a list, or the first
megabyte of a stream, and passes everything on as it comes. Where the run
waits, the junction reads those rows first, to show them, so an `each`
before it can run its closure for up to 1,000 rows where the script would
have needed fewer, as with a `first 3` after it. Elsewhere it copies them
as they pass, and the script runs as it does in `nu`.

A hollow dot is a junction that never waits, because watching there would
change what the script does: after an external program, after a
redirection such as `o> out.txt`, and before `complete` and the other
commands that take a program's output. An `if` condition runs without
junctions.

## Limits

The boxes make one pipeline, in a line. A box can't feed two others, and
two can't join into one.

A script being debugged can't be answered when it asks for input with
`input`; the run stops there.
