# Stages

A Stage is one command of a pipeline, between its pipes. An Entry whose
pipeline has more than one Stage gets a **Stages** button. It opens the Stage
Strip, a row of chips naming each Stage with what it passed on, such as
`where size > 20kb` and `5 rows`.

With **Settings > Open Stages After Running** on, each such Entry opens its
strip when it finishes. It's off by default because opening the strip runs
the Safe Stages again, which doubles the work of a slow pipeline.

An Entry you edit or run again keeps its strip open if it was open, and
closed if you closed it, whatever the setting says.

Click a chip to see that Stage's output in place of the Entry's result.
Clicking another chip swaps in that Stage's output, in the same place.
Clicking the shown chip again, clicking the last chip, or closing the strip
brings the result back. The output refines like any result. Right-click it,
and the code jake writes builds on that Stage. See
[Refining a result](tables.md#refining-a-result).

<img src="images/stages.png" width="644" alt="The Stage Strip with the second Stage's six rows shown in place of the result">

## Tracing a row

Right-click a row of a Stage's output and choose **Trace Row** to follow it
through the Stages after it. A panel under the pipeline lists each Stage
with the row number it has there, until a Stage drops it. Then it says why:

- A `where` has each part of its condition tried on the row, so you see
  which part was false and what the row held, such as `size > 1kb` is false
  because size is 300 B.
- A `first`, `skip` or other Stage that keeps rows by place says which row
  it was going in, such as row 1 of 2.
- A `group-by` puts the row into a group. The trace says which, and follows
  that group from there.
- A Stage that makes one value of all the rows, such as `length`, ends the
  trace with that value.

<img src="images/row-trace.png" width="700" alt="A Row Trace showing which part of a where condition dropped the row">

A row is found again by its own values, so a Stage that changes some of
its columns, such as `update`, doesn't lose it. The trace runs the Stages
the same way the strip does, and stops at the first one that isn't safe to
run again.

## How jake knows what each Stage passed on

Nushell keeps nothing of a pipeline's middle once it has run, and some
values are streams that are gone once read. So jake runs the Stages again,
one at a time, on a copy of the Session as it was when the Entry was
submitted. That rerun is a Probe. Nothing a Probe does reaches the
Transcript, history or `$ans`. The last Stage is the exception, since its
chip shows the Entry's own result.

So a Stage shows what it passes on now, not what it passed on then. `ls`
after a file changed shows the change.

## Safe Stages

Running a Stage again repeats whatever it does, so only Safe Stages run on
their own. A Stage is safe when every command in it, closures included, only
reads and computes. Built-in commands count by category, such as filters,
strings and math, or by name, such as `ls`, `open` and `sys`.

A custom command is safe when everything in its body is, including the
custom commands it calls. An alias is checked as the command it stands for.
A Stage that writes, prints, waits, uses the network, or runs a plugin or an
external program isn't safe, and neither is any Stage after it. Neither is
`history --clear`, nor a Stage that runs a closure it didn't write, such as
`each $env.config.hooks.pre_prompt.0`, since that closure's code isn't there
to check. Their chips say **run** instead of a count, and they run, with
whatever they do, only when you click them.

With **Settings > Features > Preview Past Writes** on, the default, a Stage
whose only unsafe commands are ones like `save`, `rm` and `http post` runs
anyway, as an [Effect Probe](effects.md) runs it. It records what it would
change and changes nothing. Its chip says what that is, such as **would
write data.csv (replaces it)**, and the Stages after it run too. Any other
unsafe Stage, such as one with an external program, `sleep` or `http get`,
still waits for a click, and once clicked runs for real. `print` in a Probe
sends nothing to the Transcript, even when you run that Stage on purpose.

A Probe keeps at most 10,000 items of a list and 1 MiB of a byte stream.
Stages after a list that was cut see only what was kept.

## While you type

Above the Prompt Editor, a strip previews the same counts for the pipeline
you are typing, once you pause. Only Safe Stages run here, and a preview
stops after two seconds.

The first Stage the preview won't run says why, such as **external** for a
program, and its tooltip names the command. For a custom command it also
names what in the body stops the preview, such as `save`. The Stages after
it say **not previewed**, since they would run on its output.

The preview's chips don't open anything. To see what a Stage passed on, run
the pipeline and click its chip under **Stages** on the Entry.

<img src="images/stage-preview.png" width="660" alt="The strip above the Prompt Editor previewing each Stage of the pipeline being typed">

When you change a later Stage, the preview keeps what the Stages before it
passed on and runs only from the Stage that changed, as long as the
statements before the pipeline and the Session are the same.

## Scrubbing a literal

Hold alt and drag a number, size, duration or date in the Prompt Editor
sideways. It steps in its own unit, eight points of drag a step, and the
preview reruns from its Stage at each one, so the counts change as you
drag:

- Sizes climb round values: 100b, 200b, 500b, 1kb, 2kb, 5kb and on. One
  written in binary units, such as `1kib`, doubles instead.
- Durations climb 1sec, 2sec, 5sec, 10sec, 15sec, 30sec, 1min, 2min and on
  through hours, days and weeks.
- Dates step a day at a time. Whole numbers step by one, and other numbers
  by their last decimal place.

<img src="images/scrub.png" width="550" alt="The preview after scrubbing 100b up to 1kb in where size > 1kb, with 2 rows left">

Alt without a drag still adds a cursor, as it does anywhere else in the
editor. Scrubbing can't make the preview write a file, since the preview
stops at the first Stage that isn't safe, as it always does.
**Settings > Features > Scrub Literals** turns it off.
