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

## Limits

The boxes make one pipeline, in a line. A box can't feed two others, and
two can't join into one.
