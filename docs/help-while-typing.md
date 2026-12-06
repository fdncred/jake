# Help while typing

## Signature Help

While the caret is in a command's arguments, Signature Help floats above the
Prompt Editor. It shows the command's signature as `nu`'s status line writes
it, with the parameter being typed marked, then what the command does and
what that parameter or flag takes.

<img src="images/signature-help.png" width="800" alt="Signature Help for sort-by above the Prompt Editor">

**Examples** lists up to six of the command's examples. Clicking one puts it
in the prompt in place of what is there.

## Parse errors

A parse error away from the caret is underlined in the editor, and its
message heads the Signature Help popup. jake doesn't report errors in the
token you are typing, or text left unfinished by an open bracket or quote,
until you move on.

Esc hides the popup until your next edit. **Settings > Signature Help** turns
the popup and the underline off together.

## Command Search

**View > Search Commands** (cmd-shift-p) lists every command the Session
knows, your own included, with its description and category. Typing narrows
the list by fuzzy matching on the name. Up and Down move, and Enter or a
click puts the command's name in the prompt at the caret.

<img src="images/command-search.png" width="700" alt="Command Search narrowed to the split commands">
