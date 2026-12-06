# Notebooks

The Transcript works as a notebook. You can run an Entry again where it is,
change one and rerun everything after it, and save the whole thing to open
later.

## Rerunning and editing

Each finished Entry has two buttons beside its time. **Rerun**, the circular
arrow, runs it again in its place. **Edit**, the pencil, puts its source in
the Prompt Editor. Press Enter there and jake runs the edited pipeline in the
Entry's place, then reruns every Entry after it, top to bottom, so later
results follow the change.

![Editing the first of three Entries; the line above the prompt says Enter will rerun the two after it](images/notebook-edit.png)

While you edit, a line above the prompt names the Entry and says what Enter
will do. **Cancel** lets the edit go. **Session > Run Every Entry Again**
reruns the whole Transcript from the first Entry.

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
on a copy and change nothing. See
[ADR 0008](adr/0008-reruns-change-the-session.md).

## Saving and opening

**File > Save Notebook As** (cmd-shift-s) writes the Transcript to a
`.jakenb` file. It holds each Entry's source and its output: values as NUON
where NUON can write them, Markdown as Markdown, and the shown text for
everything else, errors and Notes included. The file itself is JSON with a
format version, so a newer jake's notebook is refused with a message rather
than misread.

**File > Open Notebook** (cmd-shift-o) replaces the Transcript with a saved
one. Nothing runs. Each Entry shows its saved output, marked
`from notebook`, until you rerun it. That makes it safe to open a notebook
someone sent you, since none of its code runs until you ask.

An opened Entry has no **Stages** or **Live** button until it is rerun.
Colors from `ls`, charts and the Explorer come back as plain tables, since
the file keeps values, not how they were drawn.

## Exporting

- **File > Export as Nushell Script** writes the sources alone, as a `.nu`
  file.
- **File > Export as Markdown** writes each source as a code block with its
  output under it. Tables become Markdown tables, and Markdown Blocks are
  written as they are.
