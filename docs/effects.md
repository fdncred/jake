# Effects

Some pipelines change things outside jake: `save` writes a file, `rm`
deletes one, `http post` sends a request. Before you run one, the
**Effects** button shows what it would change, and changes nothing.

The button appears above the Prompt Editor when the pipeline you're typing
uses one of these commands, and on any Entry that used one. On an Entry it
shows what running it again would change now.

<img src="images/effects.png" width="860" alt="The Effects panel for a pipeline that deletes notes.txt and rewrites data.csv, with the Stage Strip above it">

The panel's first line sums it up, such as **Would write 1 file and delete 1
path**. Under it, each command says what it would do, to which paths:

- a write says whether it **replaces** the file, **adds to it** with
  `--append`, or makes a **new file**;
- a delete, move or copy lists its paths, at most eight, and counts the
  files and directories among them;
- a `save` over a file that holds a table, such as CSV or JSON, shows the
  rows that would change, each **was** above **now**. Over a text file it
  shows the lines that would change. A new file shows nothing to compare.

## How jake finds out

jake runs the pipeline on a copy of the Session, as a Stage Probe would.
This run is an Effect Probe. The commands that would change something run
up to the point of changing it, then record what they would do and pass on
nothing. Everything else runs as usual, so a `save` sees the value it would
really be given, and an `rm` sees the paths its glob really matches. Nothing
reaches the Transcript, history or `$ans`, and `print` prints nothing.

The commands it records are `save`, `rm`, `mv`, `cp`, `mkdir`, `touch`,
`http post`, `http put`, `http patch`, `http delete`, `into sqlite`, and
`stor create`, `insert`, `update`, `delete`, `reset`, `import` and `export`.
They fail where they would fail for real: `save` over a file without
`--force`, `rm` of a path that isn't there without `--force`, or of a
directory with something in it without `--recursive`. The panel shows that
error, since the run would stop there too. An `rm` that would move its paths
to the Trash, as one does with `--trash` or under
[rm Moves to Trash](settings-and-keys.md#settings), says it would trash them
rather than delete them.

`cd`, `load-env`, `hide-env` and `sleep` run, on the copy. `http get`,
`http head` and `http options` run too, since they only read.

Since nothing is written, a command that depends on an earlier change
sees the world without it. `mkdir out; cd out` fails in the probe, and so
does `save x.json; open x.json`, though both work for real.

## What stops it

An external program could do anything, so the probe stops at the first one
it reaches and says which. What came before it is still listed.

Some things can't be run at all, and the probe doesn't start when the
pipeline has one anywhere in it: `exec`, a plugin command, a redirection
such as `o> file.txt`, a closure held in a variable, or a custom command
whose body has one of those.

## With Stages

With **Settings > Features > Preview Past Writes** on, as it is unless you
turn it off, the [Stage Strip](stages.md) runs past a Stage that uses only
the commands listed above, recording what it would change. The Stage's chip
says what that is, such as **would write data.csv (replaces it)**, and the
Stages after it run on what it passed on.

Anything else that isn't safe still waits for a click: an external
program, `sleep`, `http get`, `exec`. Clicking it runs it for real, as it
always has, and from then on that strip records nothing, so a `save` after
it writes. With the setting off, every Stage from the first one that writes
waits for a click.
