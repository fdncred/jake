# Stages

A Stage is one command of a pipeline, between its pipes. An Entry whose
pipeline has more than one Stage gets a **Stages** button. It opens the Stage
Strip, a row of chips naming each Stage with what it passed on, such as
`where size > 20kb` and `5 rows`.

Click a chip to see that Stage's output as a Block above the Entry's result.
Click it again to hide it. The output refines like any result. Right-click
it, and the code jake writes builds on that Stage. See
[Refining a result](tables.md#refining-a-result).

<img src="images/stages.png" width="644" alt="The Stage Strip with the second Stage's five rows shown above the result">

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

A Stage that writes, prints, waits, uses the network, or runs a plugin, a
custom command, an alias or an external program isn't safe, and neither is
any Stage after it. Their chips say **run** instead of a count, and they run,
with whatever they do, only when you click them. `print` in a Probe sends
nothing to the Transcript, even when you run that Stage on purpose.

A Probe keeps at most 10,000 items of a list and 1 MiB of a byte stream.
Stages after a list that was cut see only what was kept.

See [ADR 0005](adr/0005-probes-run-stages-again.md) for why Stages work this
way.

## While you type

Above the Prompt Editor, a strip previews the same counts for the pipeline
you are typing, once you pause. Only Safe Stages run here, and a preview
stops after two seconds.

<img src="images/stage-preview.png" width="660" alt="The strip above the Prompt Editor previewing each Stage of the pipeline being typed">
