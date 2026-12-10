# Tables

A list of records or a record becomes a table Block. Cell text is what
Nushell's `table` prints for each value, and colors come from your
`color_config` and `LS_COLORS`, so a table reads like the terminal output it
replaces.

## Drawn and Text

Every table Block has two views. **Drawn** lays the table out as a Card or
in Lines. **Text** shows exactly what `table` prints, theme and colors
included. **Text** and **Drawn** under the Block switch between them, and
cmd-shift-t switches the last one. **Settings > Show Tables** picks the view
new Blocks open in.

<img src="images/table-views.png" width="604" alt="The same table Drawn as a Card, then as Text">

The Drawn view has three styles, picked under **Settings > Table Style**.
Card, the default, is a rounded surface with a header band and alternating
row shades in the interface font. Lines draws the rules your
`$env.config.table.mode` names, in the monospace font. Card in monospace is a
Card with the monospace font.

<img src="images/lines.png" width="604" alt="A table drawn in Lines">

Text tables never cut a column to `...` for lack of room. jake has no
terminal width to fit, so `table` gets as many columns as the content needs.
To wrap text tables the way a terminal would, set **Settings > Table Width**.
A `--width` on the call still wins.

## `table` at the end of a pipeline

When `table` is the last command and its output would reach the screen, jake
doesn't turn the value into text. It keeps the flags and draws the value, so
both views honor them:

- `--expand` draws nested lists and records as tables inside their cells,
  down to `--expand-deep` levels.
- `--index`, `--no-headers`, `--abbreviated` and `--flatten` apply to both
  views.
- `--theme`, `--width`, `--collapse` and `--icons` only make sense as text,
  so they open the Block as Text.

<img src="images/nested-tables.png" width="724" alt="table --expand draws nested records as tables in their cells">

Anywhere else, `table` returns text as usual, so `ls | table | save ls.txt`
saves the text. `$ans` after `ls | table` is the list, not its text.

When `$env.config.table.abbreviated_row_count` is set, a table shows its
first and last rows around a "... N more rows" divider, as `nu` does.

## Nested values

A cell holding a list or record shows as `[table N rows]`, `[list N items]`
or `{record N fields}`. Hold the pointer over it for a moment to peek at it.
A card shows where the value sits, such as `[0].items`, and its first 10
rows or fields. Double-click it to [inspect it](#inspecting-a-cell), as any
other cell, and click **Open** there to open the nested value as its own
titled Block. Cmd-click opens it straight away. **Settings > Double-Click Nested
Values > Open it as its own Block** makes a double-click open it too. In an
[Explorer](questions-and-explorer.md#the-explorer) one click opens it in the
table's place instead.

**Nested**, under a table that has nested values, draws each one inside its
cell instead: its first 10 rows or fields, and a line such as
`490 more rows` for the rest. It opens one level. The values nested in those
stay summaries, and you can peek at them the same way. Click **Nested**
again to fold them back.

jake turns Nested on by itself when the whole value is known and its nested
values would add 40 rows or fewer, as the output of a `group-by` often does.
An Explorer leaves it off until you turn it on, since it opens one level at
a click. Once you turn it on or off for an Entry, the Entry's tables follow
your choice, so it holds as you pick one Stage after another. A table drawn with
`table --expand` has its nested values open already, so it has no Nested.

## Value Checklists

Hover a header of an Entry's result and click its funnel, or right-click the
header and pick **Value Checklist**. A menu drops down from the funnel, as a
spreadsheet's filter does, listing the column's distinct values with how
many rows hold each, most common first. Numbers, sizes, durations and dates
are listed lowest first, with a range above them.

<img src="images/value-checklist.png" width="1150" alt="The Value Checklist dropped down from the type column's funnel, with dir unchecked">

Uncheck the values whose rows you don't want and click **Apply**. jake
writes the shorter of two `where`s, so unchecking one value of many stays
short:

```nu
ls | where type in [file symlink]
ls | where type not-in [dir]
```

For a range, edit its two ends under **Keep a range**, leave either empty
for no limit, and click **Keep** or press Enter:

```nu
ls | where size >= 1kb and size <= 10kb
```

The search field has the keyboard as the menu opens, so typing narrows the
list, and **Select all** checks or unchecks what it finds. It shows a dash
when only some are checked. At most 200 values are listed at once, so
search for the rest. When some rows lack the column, the code reads it as
`type?`, so those rows don't stop the `where`.

**Sort ascending** and **Sort descending** at the top write `sort-by type`
or `sort-by type --reverse`. **Cancel**, Escape or a click outside the menu
closes it without writing anything.

Turn the funnels off with **Settings > Features > Column Funnels**. The
header menu still opens the checklist.

## Pivots and frequencies

Right-click a header and pick **Frequency** to count each of the column's
values, most common first, with its share and a bar. It writes Nushell's
`histogram`:

```nu
ls | histogram type
```

For more than one column, or sums and averages, click **Pivot** below the
table, or pick **Pivot by** from a header's menu to start from that column.

<img src="images/pivot.png" width="1150" alt="The Pivot Builder summing size by type across ext">

- **Group by** makes one row for each different value of the columns
  picked, in the order picked, and counts the rows in each.
- **Across** makes one column for each different value of a column, with
  one number in each cell: the count, or one measure.
- **Measure** picks the columns to work out **With**: `sum`, `avg`, `min`,
  `max` or `distinct`, which counts the different values.

A column is in one row at a time, and clicking it in another row moves it.
**Apply** writes plain Nushell, which runs anywhere `nu` does:

```nu
ls | group-by type --to-table | update items { {count: ($in | length), size_sum: ($in.size | math sum)} } | flatten items
ls | group-by type --to-table | update items { group-by ext | update cells { get size | math sum } } | flatten items
```

Once a Session has run `use std-rfc/tables aggregate`, a pivot without
**Across** writes `aggregate`, which makes the same columns:

```nu
ls | group-by type --to-table | aggregate size --ops {sum: {math sum}}
```

When some rows lack a column, the code reads it as `ext?` and leaves those
rows out of the groups, or out of the measure. The Stage Strip then shows
how many groups the pipeline makes before you press Enter.

## Joining two tables

To pair the rows of one result with another's, click **Join** on the first
Entry, then **Join with** on the second. A line above the Prompt Editor
names the first while you pick. **Cancel** there, or **Joining** on it,
forgets it. The Join Builder opens under the second Entry.

<img src="images/join.png" width="1150" alt="The Join Builder pairing users with their orders by id and user_id">

- **Key** on each side picks the column whose values pair the rows. The
  builder starts with the pair the most rows match under, among columns of
  the same name and those named after the other, such as `user_id` and
  `id`.
- **Keep** picks the rows: **Inner** keeps the rows that match on both
  sides, **Left** every row of the first table, **Right** every row of the
  second, **Outer** every row of both, and **Anti** the rows of the first
  that match nothing in the second.

The line below counts the rows of each side that have a partner, and shows
the code. **Apply** writes it after the first Entry's pipeline:

```nu
open users.csv | join --left (open orders.csv) id user_id
open users.csv | where id not-in (open orders.csv).user_id
```

A second Entry that is just a variable, such as `$customers`, is written as
it is: `join $customers customer_id id`.

When the second Entry took two seconds or more, Apply first runs it into a
variable named after the file it opens, such as
`let orders = open orders.csv`, and writes the join with `$orders` once that
has run, so pressing Enter, and each Stage preview, doesn't make the second
table again.

## Inspecting a cell

Double-click a cell, or right-click it and pick **Inspect Cell**, to open it
under the table. A cell holding a list or record opens the same way, unless
**Settings > Double-Click Nested Values** has a double-click open it as its
own Block. The Cell Inspector shows the cell path from the result,
such as `0.note`, the value's type, and the whole value, which the cell may
have cut short: a string as itself, anything else as NUON over several
lines. Double-click the cell again, or click the close button, to close it.

<img src="images/cell-inspector.png" width="1150" alt="The Cell Inspector under a table, open on the note of the first row">

**Copy** copies the value, a string as its text and anything else as NUON.
For a string, **NUON** copies it as a quoted literal. **Path** copies the cell
path, and **Open** opens a list or record as its own Block.

On an Entry's result, or a Stage's output, the inspector also writes
Nushell for you, as a [refinement](#refining-a-result) does:

- **Get** adds `get 0.note` to the pipeline.
- Edit the box and press Enter, or click **Set**, to add `update 0.note`
  with the new value. A string is edited as its own text and quoted for
  you. Anything else is edited as Nushell, such as `42` or `{ripe: false}`.

The right-click menu's **Copy Cell** copies a cell without opening it. Both
items are in the menu of every drawn table, not just results.

## Where a value came from

Hold alt and move the pointer over a cell of an Entry's result. jake marks
the code in the Entry that made the cell's value. In
`ls | insert kb {|r| $r.size / 1kb }`, a `kb` cell marks `$r.size / 1kb` and
a `type` cell marks `ls`.

<img src="images/cell-origin.png" width="850" alt="Alt over a kb cell marks the $r.size / 1kb that made it">

A value made by other code, such as a custom command's body or your config,
names it on the Entry's top line instead, such as
**Made in an earlier Entry:** `$n * 2`. Every value from `open data.csv`
points at `open`, which is true but tells you little. Stage outputs and
Text views don't mark anything, and a notebook opened from disk marks
nothing until it runs again. **Settings > Features > Cell Origin** turns it
off.

## Column profiles

Hover a column's header for its profile. It counts the column's rows,
distinct values and empty cells, lists the kinds of value in it, such as
`filesize 22`, or `filesize 40 · string 2` for a mixed column, and gives the
lowest and highest values. For numbers, sizes, durations and dates it
adds a histogram of how they spread.

<img src="images/column-profile.png" width="604" alt="The profile of the size column of ls">

## Data bars

With **Settings > Data Bars** on, number, size and duration cells get a bar
behind them, as long as their value and scaled to their column.

<img src="images/data-bars.png" width="604" alt="Data bars behind the sizes of ls">

## Selecting cells

Drag across cells to select a rectangle of them, or click a header to take
its whole column. The status bar shows the selection's size, and cmd-c
copies it in the Copy Format from Settings. See
[Copying and saving](copying-and-saving.md).

## Refining a result

Right-click a header or cell of an Entry's result for a menu that writes
Nushell for you. Nothing runs until you press Enter.

<img src="images/refine-menu.png" width="604" alt="The menu for a cell in the type column">

A header offers `sort-by` in either direction, `reject`, `select` and `get`.
A cell adds `where` to keep or drop rows equal to it, and for numbers, sizes,
durations and dates, to keep rows above or below it. The Entry's pipeline,
with the new command on the end, goes into the Prompt Editor:

<img src="images/refined-prompt.png" width="620" alt="The Prompt Editor holding ls src | where type == &quot;dir&quot;">

You can read it, change it and press Enter. Picking another item while the
editor still holds that pipeline adds to it, so `ls | where size > 1kb`
becomes `ls | where size > 1kb | where type == file`. A trailing `table` or
`chart` is dropped first, and values are written as NUON literals.

The output of a Stage shown from the [Stage Strip](stages.md) refines the
same way, from that Stage.
