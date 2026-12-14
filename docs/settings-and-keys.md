# Settings and keys

## Settings

![The window in the light theme](images/light.png)

The **Settings** menu sets:

- the appearance: match the system, light or dark;
- the Font for code, output, prompts and the Prompt Editor;
- the table style: Card, Lines of `table.mode`, or Card in monospace;
- whether tables open Drawn or as Text;
- whether drawn tables show Data Bars;
- the Table Width;
- the Copy Format for table cells;
- what a double-click on a nested list or record does: inspect it, as any
  other cell, or open it as its own Block;
- whether the Prompt Editor shows Signature Help and parse errors;
- whether an Entry opens its [Stages](stages.md) when it finishes.

**Settings > Open Settings** (cmd-,) or the settings button at the end of the
toolbar opens the same settings in a dialog, with a line on what each one
does. They are on six pages: Appearance, Tables, Cells, Prompt Editor,
Running and Advanced. The search above the pages finds a setting by its name
or description. Each change is saved as you make it. On a page with changed
settings, the arrow beside the close button puts the defaults back. Escape
or the close button closes the dialog.

**Settings > Features** turns off the parts of jake that act without being
asked:

- **Preview Past Writes**: Stages that write, delete or send run anyway,
  recording what they would change, as an [Effect Probe](effects.md) does.
- **rm Moves to Trash**: `rm` moves what it deletes to the Trash unless
  given `--permanent`, as `$env.config.rm.always_trash = true` makes it.
  Turned off, your config decides.
- **Column Funnels**: a result's headers show a funnel on hover, which opens
  the column's [Value Checklist](tables.md#value-checklists).
- **Column Completion**: Tab after `where`, `select` and other commands that
  take columns offers the columns of the data reaching them, which jake
  runs a Probe to find. See
  [Column Completion](help-while-typing.md#column-completion).
- **Scrub Literals**: alt-drag a number, size, duration or date in the
  Prompt Editor to step it. See
  [Scrubbing a literal](stages.md#scrubbing-a-literal).
- **Reload Opened Files**: a file jake opens from a file manager or its
  command line reloads when it changes. See
  [Files](copying-and-saving.md#files).
- **Cell Origin**: holding alt over a cell marks the code that made its
  value. See [Where a value came from](tables.md#where-a-value-came-from).
- **Agents**: a coding agent can run Nushell in the first window through
  `jake mcp`. Off until you turn it on. See [Agents](agents.md).

**Settings > Open Settings File** opens jake's own settings file:

- **In jake** runs `open` on it as an Entry, so the settings show as a
  record. Edit the Entry to change one and save it back, such as
  `open <path> | upsert theme light | save -f <path>`.
- **In Your Editor** runs the editor `config nu` uses as an Entry:
  `$env.config.buffer_editor`, else `$env.VISUAL` or `$env.EDITOR`. A
  terminal editor such as `vim` or `hx` opens in a
  [Terminal Block](terminals.md).
- **In Default App** opens it in the app the system picks for JSON files.
- **Show in Finder** shows it in its folder. On Windows it is **Show in
  File Explorer**, and on Linux **Show in File Manager**.

The **Open File** button on the Settings dialog's Advanced page opens it in
jake.

jake watches the file, so every window takes up a save as soon as it is
written, whether it comes from `save`, an editor or the menus. A save that
isn't valid JSON leaves the settings as they were, and a notification says
what is wrong with it.

**Session > Edit config.nu** and **Edit env.nu** open your Nushell config,
the same files `nu` loads.

The settings file is `settings.json` in jake's configuration directory:

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/jake/settings.json` |
| Windows | `%APPDATA%\jake\settings.json` |
| Linux | `~/.config/jake/settings.json` |

`layouts.json` beside it holds where the Pipeline Designer's
[panes](designer.md#arranging-the-panes) and the
[panels beside the Transcript](loaded-files-panel.md#arranging-the-panels)
are.

```json
{
  "theme": "system",
  "table_style": "card",
  "copy_format": "table",
  "table_view": "drawn",
  "table_width": 0,
  "font_size": 14.0,
  "mono_font": "",
  "block_max_height": 0.65,
  "data_bars": false,
  "nested_double_click": "inspect",
  "signature_help": true,
  "open_stages": false,
  "preview_effects": true,
  "rm_to_trash": true,
  "column_funnels": true,
  "column_completion": true,
  "scrub": true,
  "reload_opened_files": true,
  "cell_origin": true,
  "agents": false
}
```

A few settings exist only in the file, or take more values there than the
menu offers:

- `mono_font` takes any installed font. The **Font** menu offers jake's
  list and any monospace Nerd Font installed. Left empty, as **Automatic**
  sets it, it picks the first installed Nerd Font build of JetBrains Mono,
  Fira Code or Cascadia, then JetBrains Mono, Fira Code, Cascadia,
  Monaspace, SF Mono, Menlo, Consolas, DejaVu Sans Mono and Liberation
  Mono. Whatever the font, an installed Nerd Font draws the icons it lacks,
  so prompt glyphs don't show as boxes.
- `block_max_height` is the fraction of the Transcript a Block may take
  before it scrolls.
- `table_width` is the columns `table` may use, or 0 for no limit. The menu
  offers a few widths, and the file takes any.
- `font_size` is the base text size in points. cmd-= and cmd-- change it,
  and cmd-0 sets it back to 14.

## Keys

On Windows and Linux, read ctrl for cmd. Quit, close the window and open a new
one there with ctrl-shift-q, ctrl-shift-w and ctrl-shift-n, since ctrl-w
deletes a word in the Prompt Editor.

| Key | Action |
| --- | --- |
| Enter | Run the pipeline, or start a new line while a bracket or quote is open |
| Up, Down | History, from the first or last line of the prompt, keeping to the commands that start with what is typed |
| Right, End, cmd-right | Take the History Hint |
| alt-right (ctrl-right off macOS) | Take the History Hint's next word |
| ctrl-r | Search history |
| Tab, shift-Tab | Complete, and cycle through the menu |
| ctrl-c, cmd-. | Interrupt. Off macOS, ctrl-c copies instead when something is selected |
| cmd-k, ctrl-l | Clear the Transcript |
| cmd-n | Open a new window. See [More windows](the-window.md#more-windows) |
| cmd-o | Open data file |
| cmd-e | Export result |
| cmd-s | Save the Transcript to its notebook |
| cmd-shift-s | Save it as another notebook |
| cmd-shift-o | Open notebook |
| cmd-shift-c | Copy result as text |
| cmd-shift-x | Expand or collapse the last Block |
| cmd-shift-t | Show the last table Drawn or as Text |
| cmd-shift-e | Show or hide the Scope Panel |
| cmd-shift-b | Show or hide the Sources Panel |
| cmd-shift-f | Show or hide the Loaded Files Panel |
| cmd-shift-g | Open the Pipeline Designer |
| cmd-shift-p | Search commands |
| cmd-, | Open the Settings dialog |
| Esc | Close the completion menu, in every edit mode and whatever your keybindings bind Esc to. With no menu open, clear the prompt; cmd-z brings the text back. In an Entry you are editing, let the edit go. In vi or helix, leave insert mode instead; see [vi and helix](#vi-and-helix) |
| cmd-shift-d | Toggle light and dark |
| cmd-=, cmd--, cmd-0 | Bigger, smaller, actual-size text |
| cmd-l (ctrl-shift-l off macOS) | Focus the Prompt Editor |
| cmd-shift-r | Restart Nushell, loading everything |

### vi and helix

Set `$env.config.edit_mode` to `vi` or `helix`, in your config or at the
prompt, and the Prompt Editor takes that mode's keys from reedline, the
line editor `nu` uses. Motions, counts, operators, text objects, visual or
select mode and the cut buffer work as they do in `nu`. Each prompt starts
in insert mode. The indicator shows the mode: `$env.config.prompt.vi_insert`,
`vi_normal` and `vi_visual`, or `> `, `: ` and `+ ` when they are unset.
helix's select mode uses the visual indicator.

In normal mode, `k` and `j` walk history from the first or last line, as Up
and Down do, and `u` undoes through the same history as cmd-z. Esc never
clears the prompt; in vi, `dd` or `cc` does. Keys that jake binds keep
jake's meaning in every mode: ctrl-r searches history, and the cmd shortcuts
do what the table above says. Tab and the arrows do too, unless your
keybindings bind them; see [Your keybindings](#your-keybindings).

### Your keybindings

jake reads `$env.config.keybindings` with nushell's own reader, in every
edit mode. A key your config adds, or binds to something other than
nushell's default, does what the config says in the Prompt Editor. Keys
left at nushell's defaults behave as the sections above say. jake's own
shortcuts, such as ctrl-r, ctrl-l and the cmd keys, win over the config.
So does Esc while a menu is open: it closes the menu and does nothing else.
A binding for Esc, such as `{edit: clear}`, runs when no menu is open.

A binding's events run as they do in `nu`:

- `edit` events change the line, and `until` moves on to its next event
  when one can't run. `until [{send: menu name: completion_menu} {send:
  menunext}]` opens the menu on the first press and moves through it after.
- `executehostcommand` runs its command on the Session with the prompt's
  line and caret. `commandline` reads them, and `commandline edit` and
  `commandline set-cursor` change them, so a key can put `sudo ` in front of
  the line. The command isn't added to history. It shows in the Transcript
  only when it prints something or fails. Events after it in a `multiple`
  don't run. Keys you press while it runs wait for it, so typing right
  after the key adds to the line it leaves. See
  [Running a key's host command](how-jake-runs-nushell.md#running-a-keys-host-command).
- `menu` opens the completion menu for `completion_menu` and
  `ide_completion_menu`, History Search for `history_menu`, and Search
  Commands for `help_menu`. A menu of yours with a `source` closure lists
  what the closure returns in the completion menu; see
  [Menus with a source](#menus-with-a-source). `menunext` and
  `menuprevious` move through the open menu.
- `searchhistory` opens History Search. `clearscreen` and `clearscrollback`
  clear the Transcript.

A change to the keybindings takes effect at the next prompt, so a key bound
to `source` your config picks up a binding you just edited. If nushell can't
read a binding, a notification says what is wrong, and the Prompt Editor
uses nushell's default keys until you fix it.

A binding with `event: null`, which removes a default key in `nu`, doesn't
work yet. The key keeps its default.

#### Menus with a source

A menu in `$env.config.menus` with a `source` closure opens when a key's
`menu` event names it. jake runs the closure and lists what it returns in
the completion menu, with each item's description. It reads the closure as
`nu` does:

- A parameter named `buffer` gets the line up to the caret. The second
  parameter of `|buffer, position|` gets the caret.
- The closure returns a list, one value, or `{completions: [...]}`. An item
  is a string, or a record of `value` with any of `description`,
  `display_override`, `span: {start, end}` and `append_whitespace`.
- `input_mode` decides what an item without a span replaces. `cursor_prefix`,
  which `only_buffer_difference: false` means, replaces the line up to the
  caret. `diff`, which `only_buffer_difference: true` means, puts the item in
  at the caret. `full_buffer` replaces the whole line. `output_mode` widens
  that as it does in `nu`.
- A columnar or ide menu takes a lone item at once and types the prefix its
  items share. A list or description menu waits for you to pick.
- The closure reads the line as the events before the `menu` event left it.
  With `[{send: menu name: vars_menu} {edit: insertchar value: ' '}]`, it
  doesn't see the space, and the space follows the item you take.

Some things differ from `nu`:

- Typing closes the menu, as it closes the completion menu, so the closure
  doesn't run again to narrow the list. With a `cursor_prefix` menu, type
  what to look for first, then press the key. A `diff` menu puts the item
  you take in at the caret, after anything you typed, as `nu` does when you
  take one before typing. Open it on an empty line or after a space, and
  pick from everything it lists.
- `token` and `place`, the other inputs nushell hands a source by name, get
  nothing.
- `!` row selectors, the menu's `style` and `marker`, and a source that runs
  an interactive program such as `fzf` or `input list` aren't supported. A
  closure that fails is logged, and no menu opens.

While a Terminal Block has focus, keys go to its program instead. See
[Programs in a terminal](terminals.md#while-it-runs).

While the Pipeline Designer debugs a script, F5 debugs or continues, F10
steps over, F11 steps, shift-F11 steps out and shift-F5 stops. F9 sets or
clears a breakpoint on the pipeline of the picked box. See
[Debugging a script](designer.md#debugging-a-script).
