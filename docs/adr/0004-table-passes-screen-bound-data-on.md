# `table` at the end of a Screen-bound pipeline passes its data on

When `table` is the last command and its output would reach the screen, jake
does not run nushell's `table`. It notes the flags on the data's pipeline
metadata and passes the data on. The Block then honors those flags in both of
its Table Views:
- Drawn, as a Card or in Lines, with `--expand` drawing Nested Tables.
- Text, which runs nushell's `table` with the same flags.

Each table Block can switch views, and Settings picks which view a Block opens
as. Anywhere else, such as in a pipe, a variable or a closure, `table` is
nushell's own and returns text.

## Considered options

- **`table` always prints text**, as in `nu`. Typing `| table -e` to see
  nested data would then always lose the drawn table.
- **`table` at the end always draws.** The text, with its themes, would then
  be unreachable from the same pipeline.

## Consequences

- `$ans` after `ls | table` holds the list, not the text.
- Flags only text can show (`--theme`, `--width`, `--collapse`, `--icons`)
  open the Block as Text, whatever the default.
- A streamed list that opens as Text is shown once it ends, since `table`
  lays out the whole list. A slow stream shows its rows drawn while it runs.
- jake has no terminal width, so text tables use the Table Width setting
  (no limit by default) instead of the terminal's, and no column is cut to
  `...`.
