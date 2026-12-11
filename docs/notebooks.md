# Notebooks

The Transcript works as a notebook. You can run an Entry again where it is,
change one and rerun everything after it, and save the whole thing to open
later.

## Rerunning and editing

Each finished Entry has four buttons beside its time: Edit, Rerun, Rewind
and Branch from Here. **Rerun**, the circular arrow, runs it again in its
place. **Edit**, the pencil, turns its source into an editor right where it
is. Press Enter there and jake runs the edited pipeline in the Entry's place,
then reruns every Entry after it, top to bottom, so later results follow the
change.

![Editing the first of three Entries where it stands; its header says Enter will rerun the two after it](images/notebook-edit.png)

The editor highlights, completes and shows Signature Help as the Prompt
Editor does, and shift-Enter starts a new line. While you edit, the Entry's
header says what Enter will do. Esc or **Cancel** puts the Entry back as it
was. The Prompt Editor keeps what you were typing, and you can use it without
losing the edit.

**Session > Run Every Entry Again** reruns the whole Transcript from the
first Entry.

## What a Rerun changes

A Rerun runs on the Session as it is now, the way typing the pipeline again
would. It runs hooks and changes variables, `$env`, the working directory
and `$ans`. It adds nothing to history, since you typed the pipeline once.

Entries rerun one at a time, each after the one above finishes, so each sees
what the last one left behind. If one fails or is stopped, the chain ends
there, and the Entries after it keep their old output, marked
`not run again`. Comparisons aren't rerun.

A Rerun repeats whatever the pipeline does, writes included. Afterwards the
Session reflects the Rerun, not the Transcript's order. Rerun an Entry
halfway up, and what it set is still in place for the next Entry you type.

This is the opposite choice from [Live Entries](live-entries.md), which run
on a copy and change nothing.

## Taking back an edit

**Rewind**, the double arrow beside Rerun, takes back an Entry's last edit.
The source it had before returns to its line, and jake runs it again in its
place, then every Entry after it. So if an edit fills the Entries below with
errors, one click puts the line and the results right. What the edit did to
the Session, such as a `cd` or a change to `$env`, goes too.

You can also click Rewind on an Entry the edit broke, where the error is.
Hover over the button to see which source comes back. Each click takes back
one more edit, and the button is grey once the first source is back. After
you restart Nushell, the earlier source runs on the new Session.

## Rewinding the Session

On an Entry you never edited, **Rewind** makes the Session as it was before
the Entry ran: its variables, `$env`, working directory, custom commands,
modules and overlays. It undoes a `let` that shadowed a table you still
needed, or a broken `$env.PATH`, without restarting and loading your config
again.

![Rewinding to before let users = 5, after which $users is the table again](images/rewind.png)

A box under the Entry's source then says what went back. It lists each
variable that is different, with the value it has now and the one it had,
then modules, overlays and commands, then the names of what changed in
`$env`. Nothing in the Transcript is removed or run. The Entries after the
one you rewound to keep their output, and the next pipeline you type runs on
the Session as it was. **Undo** in the box puts the Session back as it was
before the rewind. The box goes away then, or when the Entry runs again. One
Entry has it at a time, so a rewind to another Entry moves it there.

Only the Session rewinds. Files an Entry wrote, `stor` tables, background
jobs and plugin processes stay as they are. Rewind and Undo wait while
anything runs.

## Branching

Branch when you want to try a second idea and keep the first. **Branch from
Here**, the forked line beside Rewind, opens a second window that starts as
this one was just before the Entry ran, with the same variables, `$env`,
definitions and directory. Run something different there, and compare the two
windows. Each has its own Session, Transcript and Stop button from then on,
so what you set in one doesn't reach the other.

![A branch's window, started from before let users = $users | where name != bo, where $users is still all three rows](images/branch.png)

The branch's first Entry names the pipeline it started before. The two
Sessions share what lives outside them: files, `stor` tables, plugin
processes and the history file. Text a plugin writes straight to jake's own
output, rather than returning it, shows in the first window. `exit` in a
branch closes its window and leaves the others open.

## Saving and opening

**File > Save Notebook** (cmd-s) saves the Transcript to a `.jakenb` file,
called a notebook. The first save asks for a name, which the title bar then
shows beside the directory. After that, cmd-s writes to the same file without
asking. **Save Notebook As** (cmd-shift-s) asks for another file and carries
on in that one.

Clearing the Transcript lets go of the file, so the next cmd-s asks for a
name and the notebook keeps what you saved.

The file holds each Entry's source and its output: values as NUON where NUON
can write them, Markdown as Markdown, and the shown text for everything else,
errors and Notes included. Comparisons are left out. The file itself is JSON
with a format version, so a newer jake's notebook is refused with a message
rather than misread.

**File > Open Notebook** (cmd-shift-o) replaces the Transcript with a saved
one. Nothing runs. Each Entry shows its saved output, marked
`from notebook`, until you rerun it. That makes it safe to open a notebook
someone sent you, since none of its code runs until you ask. cmd-s saves back
to the file you opened.

An opened Entry has no **Stages** or **Live** button until it is rerun.
Colors from `ls`, charts and the Explorer come back as plain tables, since
the file keeps values, not how they were drawn.

## Exporting

**File > Export Transcript As** writes a copy for use outside jake, which
can't open it again as a notebook:

- **Plain Text** writes the whole Transcript as it reads, Comparisons and what
  a rewind changed included.
- **Markdown** writes each source as a code block with its output under it.
  Tables become Markdown tables, and Markdown Blocks are written as they are.
- **Nushell Script** writes the sources alone, as a `.nu` file.
