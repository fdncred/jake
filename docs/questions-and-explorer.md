# Questions and the Explorer

`input`, `input list` and `explore` read the terminal in `nu`. jake has no
terminal, so it has its own versions of all three. `input` and `input list`
keep `nu`'s signatures and help. `explore` is jake's own command with its own
help, but it takes `nu`'s flags. Either way, scripts and config written for
`nu` parse the same.

## `input`

`input` shows its prompt and a text field in the Entry as an Ask Block, and
the pipeline waits for Enter.

- With `--default`, an empty answer gives the default.
- With `--suppress-output` or `--numchar`, the field hides what you type, and
  the answered Block shows `(hidden)` instead of your text.
- `--numchar N` answers as soon as you have typed N characters.

## `input list`

`input list` shows its choices, a table's rows in aligned columns. Click a
choice, or press Enter to pick the highlighted one. Up and Down move the
highlight, and Esc or **Pick nothing** returns nothing.

<img src="images/input-list.png" width="1154" alt="input list --fuzzy narrowing the files of src to src/model.rs">

With `--multi`, a click or Space toggles a choice, `a` toggles them all, and
Enter or **Answer** returns what you picked. `--fuzzy` adds a filter field
that narrows the choices as you type, best match first, and honors
`--case-sensitive` and `--per-column`. `--index`, `--display` and
`--no-table` work as in `nu`.

The keyboard moves to the question when it was in the Prompt Editor, and goes
back once you answer. **Stop** in the toolbar ends the wait.

A question can't be answered in a [Stage](stages.md) preview or a
[Live](live-entries.md) rerun, so there `input` fails at once.

## The Explorer

`explore` opens its input as a table whose nested values open in its place
with one click. The Trail above it leads back up, as `top > .dependencies`,
each level a link.

<img src="images/explorer.png" width="604" alt="The Explorer showing the dependencies of Cargo.toml, with the Trail above">

`--head false` hides the column names, `--index` numbers a list's rows and
`--tail` starts at the last row.

Unlike `nu`'s, jake's `explore` doesn't wait. The Entry ends at once, so the
prompt stays free while you explore, and the Entry has a result like any
other: Compare, copy, export and the Text view all see the level shown. For
the same reason `explore --peek`, which returns the cell under the cursor,
isn't supported yet. Anywhere but the end of a pipeline, `explore` passes its
input on unchanged. See [ADR 0007](adr/0007-explore-does-not-wait.md).
