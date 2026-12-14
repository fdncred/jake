# Help while typing

## Signature Help

While the caret is in a command's arguments, Signature Help floats above the
Prompt Editor. It shows the command's signature as `nu`'s status line writes
it, with the parameter being typed marked, then what the command does and
what that parameter or flag takes.

<img src="images/signature-help.png" width="800" alt="Signature Help for sort-by above the Prompt Editor">

**Examples** lists up to six of the command's examples. Clicking one puts it
in the prompt in place of what is there.

## Column Completion

Tab after a command that takes columns offers the columns of the data
reaching it, nested paths included, with each one's type: `where`,
`select`, `get`, `reject`, `sort-by`, `group-by`, `uniq-by`, `compact`,
`flatten`, `move` and `aggregate`, and the first argument of `update`,
`upsert` and `histogram`.

```nu
open Cargo.toml | get package.ver<Tab>
ls | where ty<Tab>
```

After `where column ==` or `!=`, Tab offers that column's values instead,
most common first, written as Nushell code, with how many rows hold each.

<img src="images/column-completion.png" width="700" alt="Tab after where type == offering file, dir and symlink with their row counts">

To find the columns, jake runs a Probe of the pipeline before the caret's
Stage, as the [Stage Strip](stages.md) does. When something before it is
held, such as an external program, `http get` or a command that writes,
Tab offers only Nushell's own completions. **Settings > Features > Column
Completion** turns the Probe off.

## Parse errors

A parse error away from the caret is underlined in the editor, and its
message heads the Signature Help popup. jake doesn't report errors in the
token you are typing, or text left unfinished by an open bracket or quote,
until you move on.

Esc clears the prompt, and the popup with it. cmd-z brings the text back.
**Settings > Signature Help** turns the popup and the underline off
together.

## Bash

When an Entry fails because it is written as bash, a card under the error
gives the Nushell for it, and **Put in Prompt** puts that in the prompt to
run. jake writes these:

| Bash | Nushell |
| --- | --- |
| `ls && pwd` | `ls ; pwd` |
| `make \|\| echo failed` | `try { make } catch { echo failed }` |
| `cmd 2> err.txt` | `cmd err> err.txt` |
| `cmd 2>&1 \| less`, `cmd > out.txt 2>&1` | `cmd o+e>\| less`, `cmd o+e> out.txt` |
| `echo $HOME`, `${HOME}`, `$?` | `echo $env.HOME`, `$env.HOME`, `$env.LAST_EXIT_CODE` |
| `echo $(date)` | `echo (date)` |
| `export NAME=value`, `NAME=value` | `$env.NAME = 'value'` |
| `for f in *.md; do echo $f; done` | `for f in (ls *.md \| get name) { print $f }` |
| `if [ -f x ]; then a; else b; fi` | `if (('x' \| path type) == file) { a } else { b }` |

A redirected command that Nushell has a command of its own for, such as
`ls`, gets `^` in front, which runs the program as bash did. jake offers
code only when it parses. A line with a mistake that isn't bash gets no
card.

## History

Up and Down walk the history file `nu` uses, from the first or last line of
the prompt. When you have typed something first, they bring back only the
commands that start with it, as `nu` does. Typing again starts the next walk
from what the prompt holds then.

As you type, the rest of the newest command that starts with your text is
drawn faintly after the caret, as `nu` draws its hints. It comes from a
command run in this folder when there is one, otherwise from any folder.
Right, End or cmd-right takes the whole hint, and alt-right (ctrl-right off
macOS) takes its next word. `$env.config.show_hints = false` turns hints off,
and a `$env.config.hinter.closure` makes them, as it does in `nu`.

<img src="images/history-search.png" width="760" alt="History Search narrowed to the commands holding ver, with each one's folder and how long ago it ran">

ctrl-r, or **View > Search History**, opens History Search on what the
prompt holds. It lists every command in history that holds all the words
you type, in any order, newest first and each once. A word in lower case
matches either case. Each row says where the command ran, how long ago, and
its exit code when it failed. **This folder** (cmd-1) keeps to the commands
run in the current directory, and **Succeeded** (cmd-2) to those that exited
with 0. Up and Down move, and Enter or a click puts the command in the
prompt, to run or change. A history file in plain text records no folders or
exit codes, so those two find only what ran since jake started.

## Command Search

**View > Search Commands** (cmd-shift-p) lists every command the Session
knows, your own included, with its description and category. Typing narrows
the list by fuzzy matching on the name. Up and Down move, and Enter or a
click puts the command's name in the prompt at the caret.

<img src="images/command-search.png" width="700" alt="Command Search narrowed to the split commands">
