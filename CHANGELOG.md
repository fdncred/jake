# Changelog

Notable changes to jake, newest first. Version numbers follow [Semantic Versioning](https://semver.org/). Binaries for each release are on its [GitHub release](https://github.com/fdncred/jake/releases).

## [Unreleased]

### Added

- History Search. ctrl-r, or **View > Search History**, lists the commands in history that hold the words you type, newest first and each once, with where each ran, how long ago and its exit code when it failed. **This folder** (cmd-1) and **Succeeded** (cmd-2) narrow the list. Enter puts the command in the prompt. See [History](https://github.com/fdncred/jake/blob/main/docs/help-while-typing.md#history).
- History Hints. As you type, the rest of the newest command that starts with your text is drawn faintly after the caret, preferring one run in the current folder, as `nu` hints. Right, End or cmd-right takes it, and alt-right takes one word. jake follows `$env.config.show_hints` and runs `$env.config.hinter.closure` when the config sets one.
- New Window. cmd-n (ctrl-shift-n off macOS), or **File > New Window**, opens another window on a Session of its own, starting in the folder of the window you were in, with the same startup files. `exit` there closes only that window. See [More windows](https://github.com/fdncred/jake/blob/main/docs/the-window.md#more-windows).
- vi and helix editing. With `$env.config.edit_mode` set to `vi` or `helix`, the Prompt Editor reads keys with reedline's vi or helix keymap and edits with reedline's line editor, so motions, counts, operators, text objects, visual or select mode and the cut buffer behave as in `nu`. The indicator shows the mode, from `$env.config.prompt`'s `vi_insert`, `vi_normal` and `vi_visual`. `u` undoes through the editor's own history, and `k` and `j` walk history. See [vi and helix](https://github.com/fdncred/jake/blob/main/docs/settings-and-keys.md#vi-and-helix).
- Your keybindings. jake reads `$env.config.keybindings` in every edit mode, so a key your config binds does in the Prompt Editor what it does in `nu`. That covers edits, `until`, menus, and `executehostcommand`, whose command can read and change the line with `commandline`, as a key that puts `sudo ` in front of it does. Keys pressed while such a command runs wait for it, as in `nu`. jake's own shortcuts, such as ctrl-r and the cmd keys, still win, and Esc with a menu open only closes the menu. A binding nushell can't read gets a notification, and nushell's default keys stand in. A menu of yours with a `source` closure, such as a commands or variables menu, lists what the closure returns in the completion menu. Typing closes that menu rather than narrowing it. See [Your keybindings](https://github.com/fdncred/jake/blob/main/docs/settings-and-keys.md#your-keybindings).
- A column of text whose values all read as one type, such as numbers or dates from a CSV file, gets a dot on its header. Its profile says what the values read as and has a button that writes the conversion, `update cells { detect type } column`. jake reads the column with `detect type` in the background, so the dot agrees with what the conversion does. See [Column profiles](https://github.com/fdncred/jake/blob/main/docs/tables.md#column-profiles).

- jake watches its settings file, so a save takes effect in every window at once. That save can be `open settings.json | upsert theme light | save -f settings.json` in the Transcript, or one from an editor. A save that isn't valid JSON leaves the settings as they were, and a notification says what is wrong. See [Settings](https://github.com/fdncred/jake/blob/main/docs/settings-and-keys.md#settings).

- A card under an Entry that failed as bash gives the Nushell for it, such as `ls ; pwd` for `ls && pwd`, `$env.HOME` for `$HOME`, `$env.NAME = 'value'` for `export NAME=value`, and `for f in (ls *.md | get name) { print $f }` for a one-line `for` loop. **Put in Prompt** puts it in the prompt to run. jake offers only code that parses. See [Bash](https://github.com/fdncred/jake/blob/main/docs/help-while-typing.md#bash).
- Tutorial lessons for people coming from bash, for big files, and for dataframes with polars, with measured figures for what holding and showing a large table costs.
- Tutorial exercises. Some lessons end with a task; jake checks what you run against the exercise's answer, on the same Session, and marks it solved. **Show Answer** shows one way to do it. The tutorial opens at the lesson you were on, and its menu marks each lesson finished, in progress or not started. See [The tutorial](https://github.com/fdncred/jake/blob/main/docs/the-window.md#the-tutorial).
- Polars dataframes in the builders. A dataframe shows its first 100 rows, with its size and column types in the footer and its polars type in each column's profile, instead of the first and last ten rows. The right-click menus, Value Checklists, the Pivot Builder and the Join Builder write polars commands for it, such as `polars filter`, `polars group-by` and `polars join`, so the work runs in polars on every row. A lazyframe shows its plan, and **Collect** writes `polars collect`. **Export Result As** saves a dataframe whole with `polars save`. See [Dataframes](https://github.com/fdncred/jake/blob/main/docs/tables.md#dataframes).
- `commandline edit` and `commandline set-cursor` work in an Entry: the Prompt Editor starts with the line and caret they leave, and `commandline edit --accept` runs the line, as in `nu`. See [Running an Entry](https://github.com/fdncred/jake/blob/main/docs/how-jake-runs-nushell.md#running-an-entry).

### Changed

- Large results show sooner. jake formats a result's rows on every core, makes one filesize formatter per result instead of looking up the system locale for every cell, reads the clock for "3 hours ago" without looking up the time zone each time, and leaves text with no escapes as it is. A color closure in `color_config` runs once for each value it hasn't colored yet rather than once a cell, so a column of text that repeats costs a run per distinct value: a million rows colored by four closures show in 1.5 s instead of 6.9 s. The footer no longer reads every row on every frame to decide whether to offer **Strings**.
- Up and Down in a prompt that holds text bring back only the commands that start with it, as in `nu`. jake now reads the whole history file, up to the config's `max_size`, instead of the last 2,000 commands, and reads it after the window is ready, so a large history doesn't hold up startup.
- **Settings > Open Settings File** is now a submenu. **In jake** runs `open` on the file as an Entry, where Nushell can change it. **In Your Editor** runs the editor `config nu` uses, in a Terminal Block when it needs a terminal. **In Default App** does what the item did before, and **Show in Finder** shows the file in its folder. The Settings dialog's **Open File** button now opens the file in jake and closes the dialog. Before, the file opened only in the system's app for JSON files, which could be Xcode.

### Fixed

- A long pipeline at the top of an Entry wraps onto more lines. Before, it ran past the edge of the window and was cut off.
- Clicking from Stage to Stage keeps the Table View. A Stage's output used to open Drawn every time, even with **Show Tables** set to Text or after you switched the last one to Text. Now it opens the way you last switched the Entry's result or a Stage's output, or as the setting says until you switch one. The result follows that pick too, so the last Stage shows it the same way.
- Opening the settings file while it held edits that weren't valid JSON wrote jake's settings over those edits. jake now leaves the file alone and says what is wrong with it.

## [0.4.0] - 2026-12-12

### Added

- The Loaded Files Panel. The file button in the toolbar, or cmd-shift-f, lists every file Nushell has loaded, as `view files` does: config files, scripts and modules with their folders, each Entry by its first line, and the standard library. Click one to read its source, highlighted, in a pane below. See [The Loaded Files Panel](https://github.com/fdncred/jake/blob/v0.4.0/docs/loaded-files-panel.md).
- A Delete button, a trash can at the end of each Entry's buttons, takes the Entry out of the Transcript. The Session keeps what it did, as Clear leaves it. See [The window](https://github.com/fdncred/jake/blob/v0.4.0/docs/the-window.md).
- **Convert to** in the menu of a column's header or cells, and of a record's field, writes the column's conversion for the Prompt Editor: **detected type**, with `update cells { detect type }`, or `into string`, `int`, `float`, `bool`, `datetime`, `duration` or `filesize`. **Detect every column's type** reads them all at once. See [Converting a column](https://github.com/fdncred/jake/blob/v0.4.0/docs/tables.md#converting-a-column).
- The String Builder. **Strings** below a table with text in it, a list of strings, a string or a program's output, or **Work on name's text** in a column's header menu, opens a panel of steps grouped as Tidy, Edit, Filter, Split and Read as: `str trim` and the cases, `str replace`, `str substring`, `where` with contains, starts-with, ends-with or a regular expression, `split column`, `split row`, `lines`, `parse`, `detect columns`, the conversions and `from csv`, `tsv` and `json`. When you stop typing, a preview shows the step on the first few values, starting with the column it works on and the columns it makes. The last preview stays, faded, until the next is ready, so the panel keeps its height as you type. **Apply** writes the step into the Prompt Editor. See [Working with text](https://github.com/fdncred/jake/blob/v0.4.0/docs/tables.md#working-with-text).

### Changed

- The Scope Panel and the Sources Panel can be open together. With the Loaded Files Panel they are panes beside the Transcript: drag their tabs to rearrange them and their border to make them wider. jake opens with the ones you left open, where you left them. See [Arranging the panels](https://github.com/fdncred/jake/blob/v0.4.0/docs/loaded-files-panel.md#arranging-the-panels).
- A new Settings dialog. Settings are on six pages in a sidebar, each with a line on what it does, and a search finds one by name or description. The theme, text size and font are in it too, and each page can be set back to its defaults. **Settings > Open Settings** (cmd-,) opens it, as does the toolbar button. In the dark theme, dropdown and right-click menus now have the same background as the rest of jake. See [Settings](https://github.com/fdncred/jake/blob/v0.4.0/docs/settings-and-keys.md#settings).
- cmd-s now saves the Transcript as a notebook, which jake can open again. It used to write plain text. The first save asks for a name, and later ones write to the same file, as they do for a notebook you opened. The title bar shows the file's name, and clearing the Transcript lets go of it. cmd-shift-s saves to another file. See [Saving and opening](https://github.com/fdncred/jake/blob/v0.4.0/docs/notebooks.md#saving-and-opening).
- **File > Export Transcript As** holds the formats jake can't open again: plain text, which was **Save Transcript As**, Markdown and a Nushell script.
- The three ways to restart Nushell are together under **Session > Restart...**.
- The Pipeline Designer and the script debugger are laid out in panes you can arrange. Drag a pane's tab to move it beside another or into its tabs, drag the borders to resize, and hide or zoom a pane from its menu. jake keeps each window's layout for next time, and **Reset Layout** puts it back. The boxes, toolbars and status bar are redrawn to match each other. See [Arranging the panes](https://github.com/fdncred/jake/blob/v0.4.0/docs/designer.md#arranging-the-panes).
- In the Pipeline Designer, a Stage has a pane of its own that says what its command does and takes more than one line, with shift-Enter. Row counts are in the boxes rather than on the lines between them.
- In the script debugger, the script's output has a pane of its own, the inspector is now the Properties pane, and one button starts a run and continues it, as F5 does.
- A bar chart of names too many to label side by side lies on its side, one bar under another, each with its name beside it, unless you named its columns. The chart grows taller to fit, up to 100 bars, and a name longer than 40 characters loses its middle; hover a bar to read it whole. Other charts write as many labels along the bottom as fit and leave out the rest. See [Charts](https://github.com/fdncred/jake/blob/v0.4.0/docs/charts.md).
- `chart`'s `--x` and `--y`, and the chart's menus, always name the columns along the bottom and up the side. Bars with their values on `x` lie down, so `ls | chart bar --x size --y name` draws lying bars, and **Switch axes** beside the menus trades the two columns of a bar chart or a scatter.
- The tutorial has a new lesson, Working with text, on `str`, `parse` and `lines` and the Strings panel. Its Charts lesson now shows **Switch axes**, a chart keeping its axes through an edit, and bars lying down when their names won't fit. See [Tutorial](https://github.com/fdncred/jake/blob/v0.4.0/docs/tutorial.md#working-with-text).

### Fixed

- A long directory path pushed the toolbar's buttons off a small window. The path is now cut short instead.
- After restarting Nushell as `nu -n`, with or without `--no-std-lib`, the prompt showed the full path of the directory, uncolored, and nothing on the right. It now matches `nu -n`: the directory with your home directory as `~`, and the date and time on the right, in the same colors. A prompt your config leaves unset or that fails to render falls back to the same.
- Quitting right after a save, an export or **Save Image** could lose the file, as jake didn't wait for it to be written. jake now finishes writing before it quits.
- A save cut short, by a full disk or a crash, could leave the file empty or half written, losing what it held before. jake now writes a new file beside it and puts it in place once it is whole, keeping the old file's permissions. Saves, exports, images, settings, pane layouts and scripts saved from the debugger are all written this way.
- In the script debugger, going back to the pipeline, opening another script or closing the window dropped edits that weren't saved, without asking. jake now asks whether to save them, drop them or stay.
- **Open Script...** did nothing when the script picked couldn't be read while another script was open. The debugger's status bar now says why.
- The labels along the bottom of a chart ran into each other when there were many of them or they were long.
- Editing an Entry shown as a chart, or running it again, showed its result as a table. It now stays a chart, with the kind, columns and axes picked above it, and an Entry whose `chart` you switched to **Table** stays a table, until the source asks for another chart.
- Editing an Entry, or running it again, showed its result in the view new Blocks open in and set its Stage Strip by the setting. A result you switched to Text, or to Drawn, now stays that way, and the strip stays open or closed as you left it.

## [0.3.0] - 2026-12-10

### Added

- A tutorial. **Help > Tutorial**, or the book button in the toolbar, opens 23 short lessons in a window beside jake that teach jake and Nushell together. Click a lesson's code to put it in the prompt, and **Set Up Practice Folder** gives the lessons sample files of their own to work on, one for each format they open. See [Tutorial](https://github.com/fdncred/jake/blob/v0.3.0/docs/tutorial.md).
- Effects. A pipeline that writes, deletes, moves or sends gets an **Effects** button, above the Prompt Editor as you type it and on its Entry once run. It runs the pipeline on a copy of the Session with `save`, `rm`, `mv`, `cp`, `mkdir`, `touch`, `http post` and the other commands that change things only recording what they would do, and lists that. A `save` over a CSV or JSON file shows the rows that would change, and over a text file the lines. It stops at an external program, and won't start on `exec`, a plugin or a redirection. See [Effects](https://github.com/fdncred/jake/blob/v0.3.0/docs/effects.md).
- Value Checklists. Click the funnel on a result's header, or pick **Value Checklist** from the header's menu, and a menu drops down from the funnel, as a spreadsheet's filter does, with the column's distinct values and their counts, **Select all**, a search, and sorts. Uncheck some and Apply writes `where type in [...]`, or `not-in` when that is shorter. Numbers, sizes, durations and dates also take a range. Escape or a click outside closes it. **Settings > Features > Column Funnels** hides the funnels. See [Value Checklists](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#value-checklists).
- Pivots. **Pivot** below a table, or **Pivot by** from a header's menu, groups the rows by some columns and counts them, works out `sum`, `avg`, `min`, `max` or `distinct` over others, and can spread a column's values across as columns. Apply writes plain Nushell, or `aggregate` once a Session has run `use std-rfc/tables aggregate`. **Frequency** in a header's menu writes `histogram column`. See [Pivots and frequencies](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#pivots-and-frequencies).
- Script debugging. **Open Script...** in the Pipeline Designer draws a Nushell script as a graph: each pipeline a row of boxes joined through dots, the pipelines of each `def`, branch and closure in a frame, each variable wired to the boxes that read it, and each call wired to its `def`. **Debug** runs the script for real on a copy of the Session, as `nu` runs it, `main` and its arguments included, and waits between boxes: Step, Step Over, Step Out, Continue to a breakpoint and Stop, with F11, F10, shift-F11, F5 and shift-F5, and F9 for a breakpoint. Below the graph, the Code pane marks the lines of the box the run waits at, the Data pane shows what passed the picked dot, and Variables opens the script's variables to their items and fields. The last dot holds what the script printed, its errors and its result. Click a box to inspect it: what reached it and what it passed on, its arguments and flags by name, and its source. Each can be changed, and **Save** writes the change to the script. Opening the designer on `run build.nu --release` opens that script, and the `examples` folder has scripts to try. See [Debugging a script](https://github.com/fdncred/jake/blob/v0.3.0/docs/designer.md#debugging-a-script).
- The Pipeline Designer. The waypoints button in the toolbar, or cmd-shift-g, opens the pipeline being typed as boxes on a canvas, one for each Stage. Add any command the Session knows from a palette with a search, by a click or a drag, edit a box's text, drag boxes to reorder them, and Run to watch a dot carry the data along each line, with row counts between boxes and the picked box's output below. **Apply to Prompt** puts the pipeline back in the Prompt Editor. Its panes resize by dragging the borders between them. See [The Pipeline Designer](https://github.com/fdncred/jake/blob/v0.3.0/docs/designer.md).
- Agents. With **Settings > Features > Agents** on, a coding agent started with `jake mcp` as its MCP server runs Nushell in jake's first window, each call an Entry marked Agent. Source that only reads runs at once. Anything that writes, runs programs, reaches the network, defines commands or sets `$env` waits on a card showing what it would change, to run, edit or decline. See [Agents](https://github.com/fdncred/jake/blob/v0.3.0/docs/agents.md).
- Branches. **Branch from Here**, beside Rewind, opens a second window whose Session starts as this one was before the Entry ran, to try another approach beside the first. The two run apart, though files, `stor` and plugin processes are shared, and `exit` in a branch closes only its window. See [Branching](https://github.com/fdncred/jake/blob/v0.3.0/docs/notebooks.md#branching).
- Rewind. The double-arrow button on an Entry you edited takes the last edit back: the source from before returns, and the Entry and the ones after it run again. An Entry the edit broke has the same button. See [Taking back an edit](https://github.com/fdncred/jake/blob/v0.3.0/docs/notebooks.md#taking-back-an-edit).
- Rewind on an Entry you never edited makes the Session as it was before the Entry ran, with its variables, `$env`, working directory and definitions, without restarting. The Entry then says what changed and has **Undo**. Files, `stor`, background jobs and plugin processes don't rewind. See [Rewinding the Session](https://github.com/fdncred/jake/blob/v0.3.0/docs/notebooks.md#rewinding-the-session).
- The Sources Panel. The database button in the toolbar, or cmd-shift-b, lists the data files in the Session's directory with their sizes, SQLite files with their tables and columns, the tables `stor` holds, and the variables that hold polars dataframes. A click inserts the code that opens one, such as `open app.db | get users`. SQLite files are read read-only, and again only once they change. A dataframe's columns are read only once you allow asking polars. See [The Sources Panel](https://github.com/fdncred/jake/blob/v0.3.0/docs/sources-panel.md).
- Joins. Click **Join** on one Entry and **Join with** on another to pair their rows. The Join Builder picks a key column on each side, starting with the pair most rows match under, keeps inner, left, right, outer or unmatched rows, and counts the rows that match. Apply writes `join` after the first Entry's pipeline, such as `join --left (open orders.csv) id user_id`, or `join $customers customer_id id` when the second Entry is a variable. A second table that took two seconds or more to make is kept in a variable first, such as `let orders = open orders.csv`. See [Joining two tables](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#joining-two-tables).
- Column Completion. Tab after `where`, `select`, `get` and other commands that take columns offers the columns of the data reaching them, nested paths included, and after `where column ==` that column's values, most common first. jake runs a Probe of the pipeline before the caret's Stage to find them, and offers only Nushell's completions when something there is held. **Settings > Features > Column Completion** turns it off. See [Column Completion](https://github.com/fdncred/jake/blob/v0.3.0/docs/help-while-typing.md#column-completion).
- `compare` compares two values by structure, so two files compare whatever their formats, such as a YAML config and the JSON it renders to. Each difference is a row with its change, path, and what was and is now there. `jake compare old new` starts jake on it. See [Comparing two files](https://github.com/fdncred/jake/blob/v0.3.0/docs/comparisons.md#comparing-two-files).
- `jake FILE` opens a data file as a table, from its folder, and the table reloads when the file changes. Linux file managers offer jake for data files. **Settings > Features > Reload Opened Files** turns the reloading off.
- Cell Origin. Hold alt over a cell of a result, and jake marks the code in the Entry that made its value, or names the custom command or file it came from. See [Where a value came from](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#where-a-value-came-from).
- Row Trace. Right-click a row of a Stage's output and choose **Trace Row** to follow it through the Stages after it. If a Stage drops it, the trace says why, such as which part of a `where` condition was false. See [Tracing a row](https://github.com/fdncred/jake/blob/v0.3.0/docs/stages.md#tracing-a-row).
- Scrubbing. Alt-drag a number, size, duration or date in the Prompt Editor to step it in its own unit, such as 1kb, 2kb, 5kb or 30sec, 1min, 2min, and the preview reruns as you drag. **Settings > Features > Scrub Literals** turns it off. See [Scrubbing a literal](https://github.com/fdncred/jake/blob/v0.3.0/docs/stages.md#scrubbing-a-literal).
- The preview above the Prompt Editor keeps what unchanged Stages passed on, so an edit to a later Stage reruns only from there.
- Refinements write sizes and durations in whole units, such as `1kb` and `90sec`, rather than in bytes and nanoseconds.
- The Cell Inspector. Double-click a cell of a drawn table, or right-click it and pick **Inspect Cell**, to see its cell path, type and whole value under the table, and copy the value, its NUON or its path. On a result it also writes `get 0.note`, or `update 0.note` with a value you edit, into the Prompt Editor. Every drawn table's right-click menu now has Inspect Cell and Copy Cell. See [Inspecting a cell](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#inspecting-a-cell).
- Nested values in their cells. Hold the pointer over a `[table N rows]`, `[list N items]` or `{record N fields}` cell to peek at its first 10 rows or fields. **Nested** under a table draws them inside their cells, cut at 10 with an "N more rows" line, and opens by itself when they would add 40 rows or fewer, as a `group-by` often does. Your choice holds for the Entry's tables as you pick its Stages. See [Nested values](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#nested-values).
- The `examples` folder has scripts to try all of these but Agents on, each with the steps to follow at its top.
- **Settings > Features** turns off the parts of jake that act without being asked. One is **Preview Past Writes**, on by default, which lets the Stage Strip run past a Stage that writes, deletes or sends, as an Effect Probe, and its chip says what it would change. See [Settings](https://github.com/fdncred/jake/blob/v0.3.0/docs/settings-and-keys.md#settings).

### Changed

- **Edit** on an Entry turns its source into an editor where it stands, and the prompt keeps what you were typing. It used to put the source in the prompt. Enter still runs the Entry again in its place, then the Entries after it, and Esc or **Cancel** lets the edit go. See [Rerunning and editing](https://github.com/fdncred/jake/blob/v0.3.0/docs/notebooks.md#rerunning-and-editing).
- Esc in the prompt clears it, after closing the completion menu if one is open, and cmd-z brings the text back. It used to hide Signature Help. See [Settings and keys](https://github.com/fdncred/jake/blob/v0.3.0/docs/settings-and-keys.md).
- The code jake writes for a path, from the Sources Panel, a dropped file, `jake <file>` and elsewhere, quotes it only when it must, as nushell's completions do: `open orders.csv`, `` open `sales 2024.csv` `` for a name with a space, and quotes only for a name with a glob character or a leading `~`. See [The Sources Panel](https://github.com/fdncred/jake/blob/v0.3.0/docs/sources-panel.md).
- `rm` moves what it deletes to the Trash unless given `--permanent`, as `$env.config.rm.always_trash = true` makes it, so a slip doesn't lose a file. **Settings > Features > rm Moves to Trash** turns that off and leaves it to your config. The Effects panel says an `rm` would trash its paths rather than delete them when it would. See [Settings](https://github.com/fdncred/jake/blob/v0.3.0/docs/settings-and-keys.md#settings).
- The toolbar's settings button opens a Settings dialog, with the settings side by side and a scrollbar when the window is short, in place of a menu that ran off the bottom of a short window. See [Settings](https://github.com/fdncred/jake/blob/v0.3.0/docs/settings-and-keys.md#settings).
- A double-click on a list or record in a drawn table opens the Cell Inspector, as on any other cell, where **Open** opens it as its own Block. Cmd-click still opens it straight away, and **Settings > Double-Click Nested Values > Open it as its own Block** makes a double-click open it, as it did before. See [Nested values](https://github.com/fdncred/jake/blob/v0.3.0/docs/tables.md#nested-values).

### Fixed

- `http get` and the other `http` commands failed on every `https` address with "tls crypto provider not found". jake now sets one up as it starts, as `nu` does.
- Scrolling the Command Search list also scrolled the Transcript under it.
- On Windows and Linux, ctrl-click on a list or record in a drawn table started a selection, and only the Windows or Super key opened the value. Ctrl-click now opens it as its own Block, as cmd-click does on macOS.
- `open` of a SQLite file and `stor open` showed one line of text. Like any custom value, a database now shows as `nu` prints it, a record of its tables, while `$ans.last` keeps the database itself for `query db`. A Stage, a Live Entry and `print` show one the same way.
- `rm` failed with "the current nu executable was not built with feature `trash_support`" when your config sets `rm.always_trash = true`, and `rm --trash` failed always. jake's Nushell now has trash support, as `nu` does.
- On macOS, closing a window by its close button printed `handling active status change for window ...: window not found` in the terminal jake started from. The window had closed before news of it losing focus arrived; nothing was wrong, and jake no longer prints it.
- An Entry typed while another was still running kept the Session from before that one, so its Stages ran without what the other had set. It now keeps the Session it ran on.
- `print` and `clear` in a Probe stayed out of the Transcript only on the thread that ran the Probe. In a `par-each` they printed to it.
- The Stage Strip ran `history --clear` as you typed it, since `history` only reads, and so deleted the history. It now waits for a click, as does a Stage that runs a closure from a variable or a path, such as `each $env.config.hooks.pre_prompt.0`, whose code isn't there to check.

## [0.2.1] - 2026-12-08

### Added

- jake has an icon, a mint prompt chevron over three data bars on a dark tile. It is the window icon on Windows, the Dock icon on macOS and the X11 window icon on Linux.
- On Linux, jake adds itself to the app launcher when it starts. It writes `jake.desktop` to `~/.local/share/applications` and its icon to `~/.local/share/icons/hicolor`, under `$XDG_DATA_HOME` when that is set, and rewrites them when they are out of date or jake runs from somewhere else. Wayland shows jake's icon only through that entry. To uninstall, delete those files too.
- Settings > Font lists Automatic, the known coding fonts that are installed, and any other monospace Nerd Font installed.

### Fixed

- Prompt glyphs could draw as boxes, most often on Windows. jake didn't know the short names Nerd Fonts uses there, such as `JetBrainsMono NFM`, and a plain JetBrains Mono came before a Nerd Font build of Fira Code or Cascadia. Automatic now tries the Nerd Font builds of JetBrains Mono, Fira Code and Cascadia before any plain font, and any installed Nerd Font draws the glyphs the chosen font lacks.
- A hook that assigns `$env.config.prompt` turned the prompt's colors off. Nushell rebuilt the config from the `$env.config` record, where `use_ansi_coloring` was still `"auto"`, and with no terminal behind jake that meant off. jake now sets it to `true` in that record as well.
- A click on an empty part of the window, such as the Transcript below the last Entry, now puts the caret in the Prompt Editor, so typing starts at once. Terminal Blocks and text fields keep their focus.
- On Windows and Linux the title bar showed jake's name and then a second jake menu. The name now opens About and Quit, and the second menu is gone.

## [0.2.0] - 2026-12-07

The first release with prebuilt binaries.

### Added

- Binaries for macOS, Linux and Windows on x86_64 and ARM64, with shell and PowerShell installer scripts. `cargo binstall --git https://github.com/fdncred/jake jake` downloads the same binaries.
- The Stage Strip. An Entry whose pipeline has several Stages gets a Stages button that shows what each Stage passed on, and clicking a Stage shows its output in place of the result. A strip above the prompt previews the pipeline as you type it. Previews run only the Stages that read and compute, judging a custom command by its body, and the first Stage a preview won't run says why. Settings > Open Stages After Running opens the strip when an Entry finishes.
- Refining from table clicks. Right-click a header or cell of a result, or of a Stage's output, to add `sort-by`, `reject`, `select`, `get` or a `where` to the pipeline in the Prompt Editor. jake writes the command and leaves running it to you.
- Charts. A pipeline ending in `chart` draws its rows as bars, a line, a histogram or a scatter, and every table has a Chart button. Menus on the chart change its kind and columns, and a stream's chart grows as rows arrive.
- Column profiles. Hover a header to see the column's rows, distinct and empty cells, kinds of value, lowest and highest values, and a histogram. Settings > Data Bars, off by default, shades number, size and duration cells with a bar scaled to their column.
- Live Entries rerun a pipeline every 1 to 30 seconds, or when a file in its directory changes, on a copy of the Session. Each result replaces the last, and jake marks the cells that changed.
- Comparisons show what differs between two results. Tables match rows by the leftmost column whose values are unique, or else by position, and show only the rows added, removed or changed. Anything else is compared line by line.
- `input` and `input list` ask their questions in the Transcript and take Nushell's flags, `--fuzzy`, `--multi` and hidden answers included. `explore` opens a table as an Explorer, where a click opens a nested value in place.
- Notebooks. Rerun an Entry in place, or edit it and rerun it along with the Entries after it. File > Save Notebook As writes a `.jakenb` file, Open Notebook shows one without running anything, and the sources export as a Nushell script or as Markdown.
- The Scope Panel (cmd-shift-e) lists the Session's variables, environment, modules and overlays, and marks what the last Entry changed. Clicking a row puts its name in the prompt.
- Signature Help. With the caret in a command's arguments, a popup shows the command's signature, the parameter being typed and up to six examples. Parse errors away from the caret are underlined. Search Commands (cmd-shift-p) finds any command by name.
- File > Save Result as PNG saves the last Block, or a table with selected cells, as a picture drawn the way the Transcript draws it.
- Markdown Blocks. Text whose metadata says it is Markdown, as `to md` and `open --raw` on a `.md` file give, draws formatted. Source shows it as written.
- Session > Restart Nushell as nu -n, and as nu -n --no-std-lib, start a Session without the startup files, plugins and, for the second, the standard library.
- A page per feature in `docs/`, with screenshots.

### Changed

- Terminal Blocks run on Ghostty's libghostty-vt in place of alacritty_terminal.
- Blocks that scroll fade at an edge with more content past it.
- The File menu groups its Open, Save and Export commands.
- Built on Nushell main at [`5f1e41ff`](https://github.com/nushell/nushell/commit/5f1e41ffb578bc1ad5da06195b169481b76177cb).

### Fixed

- The wheel over a Block that scrolls moved the Block and the Transcript together. It now scrolls the Block until the Block reaches its edge, and the next scroll after a pause moves the Transcript.
- Startup didn't match `nu`'s. `$env.config` and an empty `$env.ENV_CONVERSIONS` now exist before any startup file runs, so an `env.nu` that assigns into `ENV_CONVERSIONS` works.

## [0.1.0] - 2026-12-06

jake's first commit. It was never tagged or released, and `Cargo.toml` kept this version until 0.2.0.

### Added

- A window that runs Nushell in-process and draws its output: tables as tables, text as text, and errors as Nushell reports them.
- Your own `env.nu`, `config.nu`, plugins, hooks, prompts and history.
- A Prompt Editor with Nushell highlighting, validation, completion and history.
- Programs that need a terminal, such as `vim` and `htop`, run in a Terminal Block on a pseudo-terminal: openpty on macOS and Linux, ConPTY on Windows.
- Tables open Drawn, as Cards or in Lines, or as Text, and each Block can switch. A final `table` passes its data on and its flags shape both views. `-e` draws nested tables inside their cells.
- A Table Width setting in place of `...` column collapsing. Wide Blocks scroll sideways, and tall ones expand.
- Multi-line cells, streamed rows and abbreviated rows.
- Selected text and cells copy as text. Copy Result As gives table text, JSON, NUON, CSV, TSV or Markdown. File > Open Data File and Export Result As read and write data files.
- A menu bar, toolbar, status bar and settings file, and light and dark themes.

[0.4.0]: https://github.com/fdncred/jake/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/fdncred/jake/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/fdncred/jake/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/fdncred/jake/compare/41c8f69f6b52215a37698c1fc1b90c80a0b6ef4c...v0.2.0
[0.1.0]: https://github.com/fdncred/jake/tree/41c8f69f6b52215a37698c1fc1b90c80a0b6ef4c
