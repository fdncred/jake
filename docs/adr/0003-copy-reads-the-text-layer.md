# Copying reads a text layer, and cells copy through Nushell's `table`

Every Block is drawn over selectable text, so a drag across output copies
exactly the characters shown, the way a terminal does. Selected Table cells
are different: by default they copy as Nushell's own `table` command prints
that slice of the value, so pasting into a terminal, an issue or a chat looks
the way `nu` users expect. Aligned text and TSV are the other Copy Formats,
and Copy As converts the value itself (JSON, NUON, CSV, TSV, Markdown).

## Considered options

- **Copy only what is drawn.** A Card has no box-drawing characters, so its
  cells would paste as a ragged run of words.
- **Always copy TSV.** Good for spreadsheets, but not what a Nushell user
  pastes into a terminal or an issue.
