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

An Entry you edit or run again keeps the view its result had. A table you
switched to Text stays Text, and one whose `table --width` you switched to
**Drawn** stays Drawn, until the source asks for something else.

Clicking from Stage to Stage keeps the view too. Each Stage's output opens
the way you last switched the Entry's result or a Stage's output, and the
result follows, so the last Stage shows it the same way.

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

## Working with text

Click **Strings** below a table with text in it, or pick **Work on name's
text** from a column's header menu, to open the String Builder under the
Block. A plain list of strings, a string, and the output of a program such as
`^ps` have a **Strings** button too.

The top row picks the column to work on. It lists only columns whose every
cell is a string, since the `str` commands stop at the first cell that
isn't. Below it, each step is a chip, in rows by what it does:

- **Tidy** has `str trim` and eight cases, such as `str downcase` and
  `str pascal-case`. Each case's chip is written in that case.
- **Edit** has **Replace**, which writes `str replace`. Its **Regex** switch
  reads **Find** as a regular expression, and **All** replaces every match
  rather than the first. **Substring** keeps the characters from **From** to
  **To**, counting from 0, with `str substring`. You can leave either end
  blank.
- **Filter** has **Contains**, **Starts with**, **Ends with** and
  **Matches**, each a `where` that keeps the rows whose text matches.
- **Split** has **Into columns**, which splits each value at a separator
  with `split column`, and **Parse**, which reads columns from a pattern
  such as `{name} {size}`. On a column, both keep the table's other columns,
  and a row that doesn't split or match stays with those columns empty.
  **Into rows**, **Lines** and **Detect columns** make rows of a list or a
  string. **Detect columns** reads text laid out in aligned columns, as
  `^ps` and many other programs print it.
- **Read as** has **detected type**, `int`, `float` and the other
  conversions from [Converting a column](#converting-a-column). For a
  string it has CSV, TSV and JSON instead.

A step with boxes puts the cursor in the first. When you stop typing, the
Preview runs the step on the first few values, or the first 20 lines of a
string, and shows each value before and after, or the table it makes. On a
column, the table starts with that column and the columns the step made.
Nothing outside the preview runs. Until the new preview is ready, the last
one stays, faded. A step that can't run on those values, such as a regular
expression with a typo, shows Nushell's error over the last preview. The
Preview keeps the same height throughout, so the window doesn't jump as you
type. The line at the bottom shows the code on one line, whole in its
tooltip, or says what is still missing, such as the `}` that closes a
Parse pattern's `{`.

**Apply** writes the step into the Prompt Editor, on the end of the Entry's
pipeline, as [Refining a result](#refining-a-result) does, and closes the
builder. Press Enter to run it.

The preview of a program's output works on the lines shown. A program may
print differently into a pipeline than to the screen, without colors or with
other columns, so check the result after you press Enter.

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

A column of text gets a dot at the corner of its header when every value
in it reads as one type, such as numbers or dates read from a CSV file.
jake works this out with `detect type`, the command the conversion runs,
so the two always agree. Its profile then says **Every value reads as
int**, or float, bool, datetime or duration, and a **Convert to int**
button writes the conversion into the prompt. When some values read as
ints and some as floats, the profile says **int or float**, and the
conversion keeps each one as it reads. Empty cells and missing values
don't count against a column. A column with words in it, or a mix such as
numbers and dates, gets no dot.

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

### Converting a column

Text read from a CSV file or a command's output stays text until something
converts it. The menu of a column's header or cells, and of a record's
field, has **Convert to**, a submenu that writes the conversion:

- **detected type** reads each value's text as the type it reads as, with
  `update cells { detect type } column`: `3` becomes an int, `4.5` a float,
  `true` a bool and `2024-01-02` a datetime. Other text stays text. It is
  offered when the column holds text, and names the type, as in
  **detected type: int**, when every value reads as it.
- **string**, **int**, **float**, **bool**, **datetime**, **duration** and
  **filesize** make every value that type, with `into int column` and the
  like. A type every cell already has is left out.

Prefer **detected type** for numbers written with separators:
`"1,000" | into float` gives `1`, while `detect type` gives `1000`.

A list of plain values converts with `each { detect type }` or `into int`.
**Detect every column's type**, under the submenu, writes
`update cells { detect type }` to read every column at once. A value that
can't be converted, or a row without the column, stops the pipeline with
an error when it runs.

## Dataframes

A polars dataframe shows its first 100 rows, read with
`polars into-nu --rows 100`, instead of the first and last ten rows `nu`
prints. The footer gives its size, as in
**dataframe · 100000 rows · 4 columns · first 100 shown**. A column's
profile names its polars type, such as `polars type f64`. When only some
rows are shown, the profile's counts and the Value Checklist cover those
rows and say so, and **Chart** is left out. Unchecking a value in that
checklist drops the rows that hold it, and keeps rows whose values the
first 100 rows don't hold. Its range starts empty, since the ends of those
rows aren't the column's.

The menus and builders write polars commands for a dataframe, so the work
stays in polars and runs on every row:

```nu
$df | polars sort-by total --reverse [true]
$df | polars filter ((polars col total) > 1000)
$df | polars filter ((polars col region) | polars is-in [north south])
$df | polars get region | polars value-counts | polars sort-by count --reverse [true]
$df | polars cast i64 qty
```

**Hide** and **Keep only** write `polars drop` and `polars select`, and
**Convert to** offers string, int and float, the types `polars cast` makes
from text. Dropping rows equal to a value keeps the empty cells, as `where`
does. jake writes `polars is-in [...] | polars expr-not` for it, because
polars' `!=` drops nulls too. A date is compared as the column's own type,
with `polars lit 2024-01-01 | polars cast 'datetime<us, *>'`. **Get**,
**Strings** and **Work on text** have no polars form, so they are left out.

The Pivot Builder writes `polars group-by customer | polars agg [...]`, or
`polars pivot` when a column is spread across, sorted by the grouped
columns. It needs a column to group by, and can't count distinct values
across a column. The Join Builder writes `polars join`, makes the second
table a dataframe with `polars into-df` when it isn't one, and offers
**Inner**, **Left** and **Outer**, the joins `polars join` has.

A lazyframe shows its plan, and the footer counts its columns, which polars
reads from the plan without running it. **Collect** writes `polars collect`
to run it. The menus write nothing else for a lazyframe.

**File > Export Result As** saves a dataframe whole with `polars save`, as
Parquet, CSV, Arrow, NDJSON or Avro, from the name's extension. It suggests
`result.parquet`. Copy As copies the rows shown, and says so when
those are only the first 100. A Block keeps its dataframe in the plugin's
memory while its Entry is in the Transcript, so Export can save every row.
Deleting the Entry, or clearing the Transcript with cmd-k, frees it, unless
a variable such as `let df = ...` holds it too. `polars store-ls` lists the
dataframes the plugin still holds.

jake runs the polars plugin added with `plugin add`, and sends it the
config as its own Nushell has it. A plugin built from a Nushell whose
config differs fails with an error such as
`Plugin failed to decode: missing field ...`. `nu_plugin_polars` 0.117.0
fails this way with Nushell main, where a config field has moved. A plugin
built from the same Nushell commit as jake reads the config.
