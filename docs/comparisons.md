# Comparisons

Click **Compare** on one Entry, then **Compare with** on another. jake adds a
Comparison Entry at the bottom of the Transcript showing what differs
between their results. Nothing runs to make it, so it adds nothing to
history.

![Two tables of services and the Comparison of them](images/comparison.png)

While the first result waits for its partner, a line above the prompt names
it. Pick it again, or click **Cancel**, to let it go. Each side is taken as
it is when picked, so you can compare a [Live Entry](live-entries.md) with
how it looked a moment ago.

## Tables

Two tables are compared row by row. jake matches rows by the leftmost column
both tables have whose values are all different and none empty, such as
`name` for `ls`, or the keys of two records. Without such a column it matches
rows by position.

Only rows that differ are shown, after a `change` column:

- `added` and `removed` rows exist on one side only.
- A changed row appears as a pair, `was` and then `now`, with the cells that
  changed marked.

The line above the table says how rows were matched and counts the rows
changed, added, removed and the same. It also names any columns only one
side has.

## Everything else

Any other pair of results is compared line by line, a table as its aligned
text. Lines only the first result has are marked `-` and lines only the
second has `+`, with three lines of context around each change.
