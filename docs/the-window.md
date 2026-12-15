# The window

![jake's window with a table and a chart in the Transcript](images/window.png)

From top to bottom, the window holds the toolbar, the Transcript, the Prompt
Editor and the status bar. The Scope Panel, the Sources Panel and the Loaded
Files Panel open on the right, where you can
[arrange them](loaded-files-panel.md#arranging-the-panels).

## Toolbar

The toolbar sits at the right end of the title bar. Its buttons, left to
right, open a data file, export the Result, copy the Result as a format you
pick, stop the running pipeline, clear the Transcript, show or hide the
[Scope Panel](scope-panel.md), the [Sources Panel](sources-panel.md) or the
[Loaded Files Panel](loaded-files-panel.md), open the
[Pipeline Designer](designer.md), open the [tutorial](#the-tutorial), switch
between light and dark, and open the
[Settings dialog](settings-and-keys.md#settings).

On Windows and Linux the title bar also holds the menus. jake's name opens
About and Quit, and the File through Help menus follow it.

## More windows

cmd-n, or **File > New Window**, opens another window on a Session of its
own, in the folder the window you were in is in, with the same startup files.
Each window has its own Transcript, variables and history walk, and `exit`
in a second window closes only that window. Agents and text written straight
to jake's stdout stay with the first window.

## The tutorial

The book button, or **Help > Tutorial**, opens the [tutorial](tutorial.md) in
a window beside jake's. When the screen has no room there, jake's window is
made narrower to fit both, as long as that leaves it wide enough to use.

Click a lesson's code to put it in the prompt, in place of what is there.
Nothing runs until you press Enter. **Back** and **Next** turn the lessons,
and the menu at the top left goes to any of them.

**Set Up Practice Folder** writes the lessons' sample files and runs `cd` to
their folder, `jake/tutorial` in your user cache folder. Clicking it again
puts the files back as they were and removes everything else in that folder.
When jake is in another folder, each lesson that uses the files says so.
Closing jake's window closes the tutorial too.

Some lessons end with an exercise. Run a pipeline in jake that does what it
asks, and jake runs the exercise's answer on a copy of the Session that
pipeline ran on and compares the two results. When they match, the
exercise turns green. **Show Answer** shows the answer, which a click puts
in the prompt like any lesson code.

The tutorial opens at the lesson you were on last. A lesson counts as
finished once you turn past it with **Next** or solve its exercises. The
last lesson counts once you reach it. The menu at the top left marks each
lesson: a check when it is finished, a dot when you have opened it but not
finished it, and an empty circle when you haven't opened it yet. The lesson
you are on is in bold. jake keeps this in `tutorial.json`, beside its
settings file, and each window's tutorial adds to what the others wrote
there.

## The Transcript

Each pipeline you run adds an Entry to the bottom of the Transcript. An Entry
shows the prompt it ran under, its source with Nushell's highlighting, and
the Blocks of its output.

A rail down the left edge of the Entry turns green while it runs and red if
it fails. The chip at the top right counts the running time, then shows how
long the pipeline took and its exit code when that isn't 0. Next to it are
the Entry's buttons, in this order:

| Button | What it does | Page |
| --- | --- | --- |
| Compare | Picks this result to compare with another | [Comparisons](comparisons.md) |
| Join | Picks this result to join with another | [Tables](tables.md#joining-two-tables) |
| Live | Reruns the pipeline every few seconds or when files change | [Live Entries](live-entries.md) |
| Effects | Shows what running the pipeline again would change, without changing it | [Effects](effects.md) |
| Stages | Shows what each command of the pipeline passed on | [Stages](stages.md) |
| Edit (pencil) | Turns the source into an editor where it is; Enter runs it again, then the Entries after it | [Notebooks](notebooks.md) |
| Rerun (circular arrow) | Runs the Entry again in its place | [Notebooks](notebooks.md) |
| Rewind (double arrow) | Takes back the last edit and runs it again, then the Entries after it. On an Entry never edited, makes the Session as it was before it ran | [Notebooks](notebooks.md#taking-back-an-edit) |
| Branch from Here (forked line) | Opens a second window that starts from just before the Entry ran, to try something else and keep this | [Notebooks](notebooks.md#branching) |
| Delete (trash can) | Takes the Entry out of the Transcript. The Session keeps what it did, such as its variables, as Clear leaves them | |

An Entry only gets the buttons that make sense for it. Stages needs more
than one command. Effects needs a command that writes, deletes, moves or
sends. A pipeline that calls `input` or `explore`, or ran a program in a
terminal, has no Live button. Rewind shows only while nothing runs, and
Delete only while the Entry itself isn't running. An Entry
a coding agent ran is marked **Agent** before its buttons. See
[Agents](agents.md).

## Blocks

A Block is one piece of an Entry's output. What the pipeline returns decides
which kind it gets:

| What the pipeline returns | How it is drawn |
| --- | --- |
| A list of records, or a record | A [table](tables.md) in the chosen style, with `color_config` colors |
| A string, number, date and so on | Text, styled as `table` would style it |
| Text whose content type is `text/markdown` | [Formatted Markdown](markdown.md) |
| A streaming list or byte stream | Rows and lines appear as they arrive; binary as a hex dump |
| An error | Nushell's own report, on a red wash |
| An external program writing to the screen | A live [Terminal Block](terminals.md), frozen to text when it exits |
| `input` or `input list` | An [Ask Block](questions-and-explorer.md) that waits for your answer |
| Nothing to draw, such as an empty list | A one-line Note |

`print` adds a Block for each value it prints. Printed text joins the text
Block before it, the way lines printed one after another read in a terminal.
`clear` empties the Transcript, as the toolbar's Clear button and cmd-k do.

![An error report in the Transcript](images/error.png)

Under each Block a footer counts its rows, columns or lines and holds its
buttons. **Text** and **Drawn** switch a table's view. **Nested** draws the
table's [nested values](tables.md#nested-values) inside their cells,
**Chart** draws it as a chart, and **Pivot** opens the
[Pivot Builder](tables.md#pivots-and-frequencies). **Source** and
**Preview** switch a Markdown Block.

A Block taller than about two thirds of the Transcript scrolls inside that
height, and its top or bottom edge fades while more rows lie past it.
**Expand**, in its footer, grows it to the full height of the Transcript,
and **Collapse** shrinks it back. cmd-shift-x does the same for the last
Block. The `block_max_height` setting changes the fraction.

Scrolling over such a Block moves only its rows. When they can't go any
further that way, the scroll moves the Transcript. A scroll stays with
whatever it started on until you pause, so a Block that slides under the
pointer doesn't catch a scroll of the Transcript.

## The Prompt Editor

The Prompt Editor draws your `$env.config.prompt`: the left and right
prompts and the indicator, as `nu` draws them. A background job's
`commandline set-prompt` repaints it, as in `nu`, and a line that
`commandline edit` leaves is in the editor when the Entry finishes.

Below the prompt is a multi-line editor with Nushell's highlighting. Enter
runs the pipeline. When the pipeline is unfinished, with a bracket or quote
still open, Enter adds a new line instead. Up and Down walk history from the
first or last line of the editor, keeping to the commands that start with
what you typed. A faint History Hint after the caret offers the rest of a
command you ran before, and ctrl-r searches all of history. Tab completes,
and shift-Tab cycles back through the completion menu. History is the same
file `nu` reads and writes. See [History](help-while-typing.md#history).
With `$env.config.edit_mode` set to `vi` or `helix`, the editor takes that
mode's keys and the indicator shows the mode. See
[vi and helix](settings-and-keys.md#vi-and-helix).
A click anywhere in the window that nothing else takes, such as an empty
part of the Transcript, puts the caret back in the editor.

Above the editor, a strip can preview what each Stage of the pipeline being
typed passes on. See [Stages](stages.md#while-you-type). Signature Help floats
over the editor while the caret is in a command's arguments. See
[Help while typing](help-while-typing.md).

## The status bar

From left to right the status bar shows whether jake is ready or running,
the working directory, the size of the cell selection, the last exit code and
duration, the table style and copy format, and the Nushell version. After a
restart as `nu -n` or `nu -n --no-std-lib`, those flags follow the version.

## Restarting

**Session > Restart...** replaces the Session with a fresh one, started as
`nu` would be with the flags you pick:

- **Restart Default** (cmd-shift-r) loads everything, your config included,
  whatever the Session before it skipped.
- **Restart -n** skips registered plugins, the default prompts,
  `default_env.nu`, `env.nu`, `default_config.nu`, `config.nu` and autoload
  files. The standard library still loads.
- **Restart -n --no-std-lib** skips the standard library too, so
  `use std/...` fails.

With either of the last two, the prompt is the plain one `nu -n` shows, the
directory on the left and the date and time on the right, until you set your
own.

The Transcript stays, and an Entry that was still running is marked
interrupted. A command that never checks for interrupts can't be stopped.
Restart leaves it running in the background, since jake can't end the thread
it runs on.
