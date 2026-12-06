# Copying and saving

## Copying what you see

Every Block is drawn over a layer of plain text. Drag across output and press
cmd-c, or ctrl-c on Windows and Linux, to copy exactly the characters shown,
the way a terminal copies. You get text, never pixels.

Table cells work differently. Drag across cells, or click a header to take
its column, and cmd-c copies them in the Copy Format picked under
**Settings > Copy Table Cells As**:

- as `table` prints that slice of the value, the default, so it pastes into a
  terminal, an issue or a chat the way `nu` users expect;
- as aligned plain text;
- as TSV, for spreadsheets.

See [ADR 0003](adr/0003-copy-reads-the-text-layer.md).

## The Result

Copy As and Export act on the Result: the selected cells if there are any,
otherwise the newest Block that holds a value.

**Edit > Copy Result As**, or the toolbar's copy menu, converts the Result
to table text, JSON, NUON, CSV, TSV or Markdown and puts it on the clipboard.
cmd-shift-c copies it as table text.

## Files

- **File > Open Data File** (cmd-o) runs `open` on a file you pick, as an
  Entry like any other.
- **File > Export Result As** (cmd-e) writes the Result with `save`, in the
  format the file's extension names. A `.png` name saves a Picture instead.
- **File > Save Transcript As** (cmd-s) writes the whole Transcript as text.
- **File > Save Notebook As**, **Open Notebook** and the two **Export as**
  items save the Transcript as a notebook, a script or Markdown. See
  [Notebooks](notebooks.md).

## Pictures

**File > Save Result as PNG** saves a Picture: the table you selected cells
in, or else the last Block, drawn whole under the pipeline that made it, in
the current theme.

<img src="images/picture.png" width="403" alt="A Picture of a table, under the pipeline that made it">

A Picture draws the Block as the Transcript draws it, without the height cap,
so it holds every row of a long table. One Picture can be at most 16,384
device pixels on a side, so:

- a table or text too long for one keeps its first rows or lines;
- formatted Markdown too long for one is cut at the bottom edge;
- anything too wide is cut at the right edge.

The notification after saving says when any of that happened. Terminal
Blocks and questions can't be saved as Pictures. On Linux nothing can, since
GPUI can't read a window back there. See
[ADR 0009](adr/0009-pictures-are-read-back-from-the-gpu.md).
