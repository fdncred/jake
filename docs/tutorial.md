# Tutorial

This tutorial teaches jake and Nushell together, in short
lessons. It follows a small online shop through its orders, customers and
stock.

<img src="images/tutorial.png" width="400" alt="The tutorial's window at the lesson on new columns, with code to click">

jake has it built in. Pick **Help > Tutorial**, or click the book button in
the toolbar, and the lessons open in a window beside jake. Click a code block
there to put it in jake's prompt. The lessons here are the same ones.

On Windows and Linux, read ctrl for cmd. On a Mac, alt is the option key.

The lessons' sample files are in
[examples/tutorial](../examples/tutorial). jake has copies built in, so you
don't need to download them.

## Getting started

jake runs Nushell, a shell whose commands pass tables to each other instead
of text. You type at the bottom of jake's window, and results stack up above.

First, click **Set Up Practice Folder** at the top of this window. It writes
some sample files to a folder of their own and moves jake there, so nothing
in this tutorial touches your files. jake's title bar shows the folder's
path. Click the button again whenever you want a fresh start or come back
another day. It puts the files back as they were and removes anything you
added to that folder.

Now click this block to put it in jake's prompt, and press Enter.

```nu
ls
```

`ls` lists the folder as a table. Each row is a file, and each column has a
name you can use in the next command. These are the files:

| File | What it holds |
| --- | --- |
| `orders.nuon` | November's 20 orders |
| `customers.json` | Six customers |
| `stock.csv` | What is on the shelves |
| `suppliers.toml` | Who to buy more from |
| `sales.xlsx` | October's and November's sales, a sheet each |
| `reviews.db` | Reviews and the shop's replies, in SQLite |
| `shop.yaml`, `shop.json` | The shop's settings, before and after a change |
| `notes.md` | A note about restocking |
| `find-the-bug.nu` | A script with two bugs, for a later lesson |

What you ran is an **Entry**. The bar on its left is green while it runs and
turns red if it fails, and the far right says how long it took. The record of
everything you run is the **Transcript**.

Every block in these lessons works this way. You can also type them
yourself, which is the better way to learn them.

Some lessons end with an exercise. Write a pipeline in jake that does what
it asks, and when its result matches the answer's, the exercise turns
green. **Show Answer** shows one way to do it. The tutorial remembers the
lesson you were on and the ones you finished, and its menu marks them.

More in [The window](the-window.md).

## Pipelines

A pipe, `|`, hands one command's output to the next. This sorts the files by
size, biggest first, and keeps three.

```nu
ls | sort-by size --reverse | first 3
```

Read it left to right. `sort-by` takes the name of a column, and `--reverse`
is a flag that turns the order around.

Sizes are real values, not text, so Nushell can compare them with units.

```nu
ls | where size > 500b
```

You can keep adding commands. `length` counts the rows that reach it.

```nu
ls | where size > 500b | length
```

**Exercise.** Show the names of the three smallest files here, smallest
first, and nothing else.

<details>
<summary>Answer</summary>

```nu exercise
ls | where type == file | sort-by size | first 3 | get name
```

</details>

Press Up in an empty prompt to bring back what you ran before. Type the
start of a command first, such as `ls`, and Up brings back only the ones that
start that way. As you type, the rest of a command you ran before shows
faintly after the caret, and Right takes it. ctrl-r searches everything you
have run. cmd-k clears the Transcript when it gets long.

## Coming from bash

Much of what you know from bash works here. Pipes and `;` do what they do
there, programs such as `git` and `grep` run as they always have, and
`cd -` goes back. Some things are written another way. Run this as bash
would have it:

```nu fails
ls && pwd
```

Nushell has no `&&`, and the error says so. Under it, jake writes the line
as Nushell, `ls ; pwd`. **Put in Prompt** puts that in the prompt for you
to run. Only the last command's result shows, and a command that fails
stops the line, as `&&` would.

The environment is a record named `$env`, so `$PWD` is `$env.PWD`:

```nu fails
echo $PWD
```

`export` sets a field of `$env`, and `$(command)` is just parentheses:

```nu fails
export GREETING=hello
```

```nu
$env.GREETING = 'hello'
$"($env.GREETING) from (pwd | path basename)"
```

A string with `$` in front fills in each part in parentheses. A loop works
the same way, with braces where bash has `do` and `done`:

```nu fails
for f in *.csv; do echo $f; done
```

jake writes it as `for f in (ls *.csv | get name) { print $f }`. A loop
keeps none of its values, so `print` shows each one as it goes. `2>` is `err>` in
Nushell, and `2>&1 |` is `o+e>|`.

The biggest change is that commands such as `ls` give a table, not text.
Where bash would cut columns out of what `ls -l` prints, you ask for the
rows you want:

```nu
ls | where type == file | sort-by size | last 3
```

**Exercise.** In bash you would count what is here with `ls | wc -l`. Count it
the Nushell way.

<details>
<summary>Answer</summary>

```nu exercise
ls | length
```

</details>

Nushell's book has a page that lists bash's ways next to Nushell's:
[Coming from bash](https://www.nushell.sh/book/coming_from_bash.html).

## Opening data

`open` reads a file and turns it into a table. It picks the format by the
file's extension. The practice folder has a file of each kind to try.

NUON is Nushell's own data format.

```nu
open orders.nuon
```

JSON and CSV open the same way.

```nu
open customers.json
```

```nu
open stock.csv
```

YAML and TOML files usually hold settings. They open as a record, with names
on the left and values on the right.

```nu
open shop.yaml
```

`get` takes one part out of a record. Here it is the list of suppliers.

```nu
open suppliers.toml | get suppliers
```

A spreadsheet opens as a record of its sheets, and a SQLite database as a
record of its tables.

```nu
open sales.xlsx | get November
```

```nu
open reviews.db | get reviews
```

`open` is for files on your computer, and `http get` is for the web. It goes
by the extension too. This reads the copy of `customers.json` that jake keeps
on GitHub.

```nu
http get https://raw.githubusercontent.com/fdncred/jake/main/examples/tutorial/customers.json
```

jake can write some of these for you. Press cmd-shift-b to open the
**Sources Panel**. It lists this folder's tables, spreadsheets and databases,
though not its YAML and TOML files. Click `customers.json` there, and the
code that opens it lands in the prompt. Press cmd-shift-b again to close the
panel.

A table taller than its space scrolls. **Expand** under it gives it more
room, and **Text** shows it as `nu` would print it in a terminal.

More in [The Sources Panel](sources-panel.md).

## Help while you type

Put this in the prompt, and don't press Enter yet. Press Tab instead.

```nu unfinished
open orders.nuon | where sta
```

jake ran the part before `where` to learn which columns reach it, and
completed `status`. Now type a space, `==` and another space, and press Tab
again. The menu lists the values in that column, with how many rows hold
each. Pick one and press Enter.

The card over the prompt is **Signature Help**. It shows what the command at
the caret takes and what each part means. Click **Examples** on it for code
to start from.

When you don't know a command's name, press cmd-shift-p and type part of it,
such as `split`. `help` explains any command in full.

```nu
help sort-by
```

More in [Help while typing](help-while-typing.md).

## Filtering rows

`where` keeps the rows its condition is true for. Join conditions with `and`
and `or`.

```nu
open orders.nuon | where price > 100 and status != cancelled
```

`select` keeps columns, and `reject` drops them.

```nu
open orders.nuon | select item price status
```

jake writes these from clicks too. In the result above, try each of these:

- Right-click a `price` cell to keep the rows above or below it.
- Right-click the `price` header to sort by it.
- Hover over the `status` header and click its funnel. Uncheck `cancelled`
  and `returned`, then click **Apply**.

Each one puts a pipeline in the prompt for you to read, change and run. It's
a good way to learn how Nushell says something.

**Exercise.** List the items of the orders that were returned, and nothing else.

<details>
<summary>Answer</summary>

```nu exercise
open orders.nuon | where status == returned | get item
```

</details>

More in [Tables](tables.md#refining-a-result).

## Variables and types

`let` names a value. `$` reads it back.

```nu
let stock = open stock.csv
```

```nu
$stock | sort-by on_hand
```

The order looks wrong. 120 comes before 18, and 9 comes last. Ask Nushell
what it has.

```nu
$stock | describe
```

Every column is a `string`. A CSV file doesn't say what its fields are, so
Nushell leaves them as text, and text sorts letter by letter. Convert the
columns you want to treat as numbers.

```nu
let stock = $stock | into int on_hand reorder_at | into float unit_cost
```

```nu
$stock | where $it.on_hand < $it.reorder_at | sort-by on_hand
```

`$it` is the row being tested. These three items need reordering.

Press cmd-shift-e to open the **Scope Panel**, which lists your variables
with their types. The one your last Entry changed has a bar beside it.

More in [The Scope Panel](scope-panel.md).

## New columns

`insert` adds a column. The code in braces is a closure, a piece of code that
runs once for each row. Here the row goes by the name `order`.

```nu
open orders.nuon | insert total {|order| $order.price * $order.quantity } | select item price quantity total
```

Hold alt, the option key on a Mac, and move the pointer over a cell in the
`total` column. jake marks the code that made that value. This is **Cell
Origin**, and it helps most in a long pipeline someone else wrote.

`update` changes a column that is already there.

```nu
open orders.nuon | update price {|order| $order.price * 1.1 | math round --precision 2 } | select item price
```

Now double-click any `item` cell. The **Cell Inspector** opens under the
table with the whole value and its path. **Get** writes the code that fetches
it. If you edit the value and press Enter, jake writes the `update` that
makes the change.

More in [Tables](tables.md#inspecting-a-cell).

## Working with text

A lot of data arrives as text, such as the fields of a CSV file or what a
program prints. The `str` commands change text, and `help str` lists them.

```nu
"  Office Chair " | str trim | str downcase
```

`parse` takes text apart with a pattern. Each name in braces becomes a
column.

```nu
open customers.json | get name | parse "{first} {last}"
```

`lines` makes a row of each line. Here it finds the jobs in the restock note
that aren't done yet.

```nu
open --raw notes.md | lines | where $it starts-with "- [ ]"
```

`split row` and `split column` cut text at a separator you choose, and
`detect columns` reads text laid out in columns, the way many programs print
it.

The **Strings** panel writes these for you and shows what they do before
anything runs. Run the customers again.

```nu
open customers.json
```

1. Click **Strings** under the table. The panel lists the columns that hold
   only text, `name` and `tier`, and picks `name`.
2. Click **Parse** in the **Split** row and type `{first} {last}` in
   **Pattern**. The preview shows the first five rows with two new columns.
3. Click **Apply**, and the step goes on the end of the pipeline in the
   prompt. Press Enter.

The table keeps its other columns and gains `first` and `last`. A row the
pattern doesn't fit stays in the table, with nothing in the new columns.

The **Tidy**, **Edit** and **Filter** rows trim, change case, replace, cut
out part of the text and keep the rows that match. The last row, **Read
as**, converts a column, like the `into int` you typed for `stock.csv` in
the lesson on variables. Right-click the `tier` header and pick **Work on
tier's text** to open the panel on that column. The panel also works on a
list of strings, on one string, and on what a program printed.

More in [Working with text](tables.md#working-with-text).

## Values inside values

A cell can hold a record, a list or a whole table. Each order has a `ship`
record with a city, a country and a carrier. Reach inside it with dots.

```nu
open orders.nuon | get ship.city | uniq
```

```nu
open orders.nuon | where ship.country == Portugal | select item ship
```

`group-by` gathers rows into groups. With `--to-table`, each group's rows
become a table inside a cell.

```nu
open orders.nuon | group-by category --to-table
```

**Nested** under the table folds those inner tables to a summary and opens
them again. Hold the pointer over a `ship` summary for a moment to peek
inside. Double-click one and click **Open** to see it as a table of its own.

More in [Nested values](tables.md#nested-values).

## Groups and totals

To sum each category, work on the inner table of each group.

```nu
open orders.nuon | group-by category --to-table | insert total {|group| $group.items | get price | math sum } | select category total
```

`math` has `avg`, `min`, `max`, `median` and others.

You don't have to remember that shape. Run the orders again.

```nu
open orders.nuon
```

- Right-click the `category` header and pick **Frequency** to count each
  value.
- Click **Pivot** under the table. Set **Group by** to `category`,
  **Across** to `status` and **Measure** to `price` with `sum`. Click **Apply**
  and press Enter.
- Hover over the `price` header for its profile, with the lowest and highest
  values and how the rest spread.

**Exercise.** Make a table of each category and the highest price in it,
with the columns `category` and `highest`, sorted by category.

<details>
<summary>Answer</summary>

```nu exercise
open orders.nuon | group-by category --to-table | insert highest {|group| $group.items | get price | math max } | select category highest | sort-by category
```

</details>

More in [Pivots and frequencies](tables.md#pivots-and-frequencies).

## Charts

End a pipeline with `chart` to draw it. `--x` names the column along the
bottom, and `--y` the one up the side.

```nu
open orders.nuon | chart bar --x item --y price
```

The menus along the top change the kind of chart and its columns. Click
**Switch axes** beside them, and the bars lie on their side, each price
running out from its item.

Now click **Edit**, the pencil, on the Entry. Put `where price > 100 |`
before `chart` and press Enter. Seven bars are left, still on their side. A chart keeps
what you picked above it until you change what its `chart` asks for.

Leave the kind and columns out, and jake picks them from the data.

```nu
open orders.nuon | select placed price | chart
```

A column of dates makes a line, and a column of names makes bars. When you
don't name the columns and the names won't fit under standing bars, jake
lays the bars down.

```nu
open orders.nuon | select item price | chart
```

**Table** under a chart goes back to the rows, and every table has a
**Chart** button.

**Settings > Data Bars** is a lighter option. It draws a bar behind each
number in a table.

More in [Charts](charts.md).

## Joining tables

An order knows its customer by number. `join` pairs each order with the
customer whose `id` matches its `customer_id`.

```nu
open orders.nuon | join (open customers.json) customer_id id | select item price name tier
```

The parentheses run a pipeline inside another one.

Let jake build it this time. Run these two.

```nu
open orders.nuon
```

```nu
open customers.json
```

1. Click **Join** on the orders Entry, then **Join with** on the customers.
2. jake pairs `customer_id` with `id` and counts the rows that match.
3. Set **Keep** to **Anti** and click **Apply**. Press Enter.

You get the two orders whose customer isn't on the list.

More in [Joining two tables](tables.md#joining-two-tables).

## Seeing inside a pipeline

When a pipeline gives the wrong answer, look at what each command passed on.

```nu
open orders.nuon | where status == shipped and price > 50 | sort-by price --reverse | first 2
```

Each chip under the pipeline is one command, with the rows it passed on. If
you don't see them, click **Stages** on the Entry. Click a chip to see its
rows.

Four orders were shipped and two are showing. To find out why, click the
first chip, right-click the `footrest` row and pick **Trace Row**. The trace
names the part of the `where` that was false. Then trace the `laptop stand`,
which was dropped by a different command.

The same counts appear above the prompt as you type. Put this in the prompt
without running it.

```nu
open orders.nuon | where placed >= 2026-11-20 and price > 50
```

Hold alt and drag the date sideways. It moves a day at a time, and the counts
follow. This is called **scrubbing**, and it works on numbers, sizes and
durations too.

More in [Stages](stages.md).

## The Pipeline Designer

The Pipeline Designer draws a pipeline as boxes. Put this in the prompt, and
press cmd-shift-g instead of Enter.

```nu
open orders.nuon | where status == delivered | group-by category | transpose category orders
```

1. Click **Run** and watch the data move from box to box.
2. Click a box to see what it passed on.
3. Click the `where` box, change `delivered` to `pending` in the Stage pane,
   and press Enter. Run it again.
4. Search the Commands pane for `first` and click it to add a box.
5. Click **Apply to Prompt** to bring the pipeline back to jake.

Nothing you do on the canvas changes your Session until you run the pipeline
in jake.

More in [The Pipeline Designer](designer.md).

## Changing files safely

`save` writes a file. Put this in the prompt, but don't run it yet.

```nu
open orders.nuon | where status == cancelled | save --force cancelled.json
```

Click **Effects** above the prompt. jake works out what the pipeline would
change without changing it. Here it would make one new file. Now press Enter
to make it.

This one writes different rows to the same file. Check its Effects before you
run it, and you'll see the rows it would replace.

```nu
open orders.nuon | where status == returned | save --force cancelled.json
```

Without `--force`, `save` refuses to replace a file. Try Effects on a delete
as well.

```nu
rm cancelled.json
```

In jake, `rm` moves files to the Trash unless you add `--permanent`.

More in [Effects](effects.md).

## Databases

A SQLite database keeps several tables in one file. This one has the shop's
reviews and its replies to them.

```nu
open reviews.db
```

`get` reads one table, and the commands you know do the rest.

```nu
open reviews.db | get reviews | where stars <= 2
```

`query db` runs SQL instead. This pairs each reply with the review it
answers.

```nu
open reviews.db | query db "select item, stars, reply from reviews join replies on reviews.id = replies.review_id"
```

Nushell can write a database too. `reject` drops the nested `ship` column
first, since SQLite has no type for it.

```nu
open orders.nuon | reject ship | into sqlite shop.db --table-name orders
```

```nu
open shop.db | query db "select category, sum(price * quantity) as total from orders group by category"
```

Press cmd-shift-b for the Sources Panel. It lists `reviews.db` and the new
`shop.db`, and the chevrons open them to their tables and columns. Click a
column to write the query that selects it.

More in [The Sources Panel](sources-panel.md).

## Big files

This makes a file of 100,000 orders to practice on:

```nu
let rows = 1..100000 | each {|i| {id: $i, customer: $"customer ($i mod 500)", total: (($i mod 997) * 1.5)} }
$rows | save --force big.csv
```

`open` reads a CSV file a row at a time, as the pipeline asks for them, so a
filter never holds the whole file. `timeit` runs a block and says how long
it took:

```nu
timeit { open big.csv | into float total | where total > 1000 | length }
```

`first` stops reading once it has its rows, which makes it a quick look at
the start of a file of any size:

```nu
open big.csv | first 5
```

Memory goes to what you keep. A variable holds every row, each value on its
own. On an M1 Max, Nushell took about 75 MB to hold these 100,000 rows, and
525 MB for a million. Filter rows and `select` columns before you keep a
table, and let commands such as `math sum` work on the stream:

```nu
open big.csv | into float total | get total | math sum
```

jake formats every row of a result it shows, so ask for a count or a few
rows rather than a million. If your config colors values with closures in
`color_config`, jake runs a closure once for each value it hasn't colored
yet, so text that repeats costs little and times or sizes that never
repeat cost a run each. On an M1 Max, a million-row result took 0.3 s to
show with plain colors and 1.5 s with four color closures.

**Exercise.** What is the highest total in `big.csv`?

<details>
<summary>Answer</summary>

```nu exercise
open big.csv | into float total | get total | math max
```

</details>

## Dataframes

The polars plugin keeps a table in columns and works on them on every core.
It pulls ahead as files grow. On an M1 Max, the filter from the last lesson
took 0.69 s over a million rows in Nushell and 0.07 s in polars.

Polars is a plugin, installed apart from Nushell. If `polars open` below has
no such command, install it with `cargo install nu_plugin_polars`, run
`plugin add` with the path it prints, and restart jake. The plugin has to
come from the same Nushell version as jake.

This makes the practice file again, in case you skipped the last lesson:

```nu
let rows = 1..100000 | each {|i| {id: $i, customer: $"customer ($i mod 500)", total: (($i mod 997) * 1.5)} }
$rows | save --force big.csv
```

`polars open` reads nothing yet. It gives a lazyframe, a plan of what to
read, and jake shows the plan:

```nu
polars open big.csv
```

**Collect**, under it, writes `polars collect`, which runs the plan. Steps
you add before it join the plan, so polars reads only what they need:

```nu
polars open big.csv | polars filter ((polars col total) > 1000) | polars collect
```

Polars works out each column's type as it reads, so `total` is already a
number. A dataframe shows only its first 100 rows. The gray line under the
table says how many it has: `dataframe · 33000 rows · 3 columns · first 100
shown`. Keep one in a variable:

```nu
let orders = polars open big.csv --eager
$orders
```

Right-click a column header of the `$orders` table, such as `total`, and the
menus write polars commands, such as `polars sort-by`. The Pivot Builder
writes `polars group-by`, so this adds up each customer's orders in polars:

```nu
$orders | polars group-by customer | polars agg [(polars col total | polars sum)] | polars sort-by customer | polars collect
```

`polars into-nu` turns rows back into a Nushell table, for the commands
polars doesn't have. Bring back only the rows you need:

```nu
$orders | polars first 3 | polars into-nu
```

`polars save` writes a file in the format its name gives. Parquet keeps the
column types, and here it is about a sixteenth the size of the CSV file:

```nu
$orders | polars save big.parquet
ls big.*
```

**File > Export Result As** saves a dataframe result whole the same way.

## Comparing results

What would change if every pending order shipped? Run the orders as they are,
then as they would be.

```nu
open orders.nuon
```

```nu
open orders.nuon | update status {|order| if $order.status == pending { "shipped" } else { $order.status } }
```

Click **Compare** on the first Entry and **Compare with** on the second. jake
matches the rows by `id` and shows the four that differ, as they were and as
they are now.

`compare` does the same for two values, even from files in different formats.

```nu
open shop.yaml | compare (open shop.json)
```

Each row names one difference and where it is. The order of the keys doesn't
matter.

More in [Comparisons](comparisons.md).

## Live results

A **Live** Entry runs itself again, on a timer or when a file changes. Run
this, click **Live** on its Entry, and pick **Run when files here change**.

```nu
open stock.csv | into int on_hand | sort-by on_hand
```

Now sell one of everything, and watch that table while you press Enter.

```nu
open stock.csv | update on_hand {|row| ($row.on_hand | into int) - 1 } | collect | save --force stock.csv
```

The table updates and marks the cells that changed. Run it a few more times.
`collect` reads the whole file before `save` replaces it, since Nushell won't
write to a file it is still reading.

Click **Stop** on the Live Entry when you're done.

More in [Live Entries](live-entries.md).

## Going back and trying again

Run these two.

```nu
let rate = 0.2
```

```nu
open orders.nuon | select item price | first 4 | insert tax {|order| $order.price * $rate }
```

The tax should be 25%. Click **Edit**, the pencil, on the `let rate` Entry,
and its line becomes an editor. Change `0.2` to `0.25` there and press Enter.
jake runs it again in its place, then the Entry after it, and the tax in the
table goes up.

Now break it. Click **Edit** on the same Entry, change `0.25` to
`"a quarter"`, with the quotes, and press Enter. The table turns into an
error, because a price can't be multiplied by text.

Click **Rewind**, the double arrow, on that Entry. It takes your last edit
back. The line says `let rate = 0.25` again, jake runs both Entries again,
and the table returns. Click **Rewind** once more to take back the first edit
too, and the rate is `0.2`.

Rewind swaps one idea for another. To keep both, branch. Click **Branch from
Here**, the forked line, on the table's Entry. A second jake window opens, set
up as this one was just before the table ran, so `$rate` is already `0.2`.

In the second window, type `let rate = 0.1` and press Enter. Then press Up
until the table's pipeline comes back, and press Enter. Now one window has
the tax at 20% and the other at 10%, and a variable you change in one stays
the same in the other. Close the second window when you're done.

To keep your work, press cmd-s to save the Transcript as a notebook.
Then press cmd-shift-o and pick the file to see it come back. Opening it runs
nothing until you ask.

More in [Notebooks](notebooks.md).

## Your own commands

`def` makes a command. This one takes a number.

```nu
def big-orders [over: number] {
    open orders.nuon | where price > $over | select item price
}
```

```nu
big-orders 200
```

It now works like any other command, with Tab, Signature Help and `help`.

Commands you want to keep go in a script, a file ending in `.nu`, and `run`
runs it. This one should name two big spenders, Kofi and Ana.

```nu
run find-the-bug.nu
```

The list is empty, because the script has two bugs. Put the same line in the
prompt again, and press cmd-shift-g this time instead of Enter.

```nu unfinished
run find-the-bug.nu
```

The designer opens the script as a graph. Click **Debug**, then press F11 to
step, and watch how many rows pass each dot. The box where the count drops too far
holds the first bug. Click a dot to see its rows, and a box to change it.

**Save** writes your fixes to the script. Run it again, and the list names
Kofi and Ana.

More in [Debugging a script](designer.md#debugging-a-script).

## Questions, exploring and programs

A pipeline can stop and ask you something. The question shows in its Entry.

```nu waits
let name = input "What's your name? "; $"Hello, ($name)"
```

```nu waits
open customers.json | get name | input list --fuzzy "Who's calling?"
```

Type to narrow the list, and press Enter to choose.

`explore` opens data you can walk into. Click a nested value to go in, and
the trail above the table to come back out.

```nu
open customers.json | explore
```

Programs that aren't part of Nushell run too. Ones that draw on the whole
screen get a terminal inside their Entry. `less` shows a file a screen at a
time. Press `q` to leave it.

```nu waits
less notes.md
```

`vim` edits one. Type `:q` and press Enter to leave it.

```nu waits
vim notes.md
```

macOS has both, and so do most Linux systems. Windows has neither, so try a
program you have installed.

More in [Questions and the Explorer](questions-and-explorer.md) and
[Programs in a terminal](terminals.md).

## Sharing what you made

`open` would split a Markdown file into its parts. With `--raw` it stays
whole, and jake draws it formatted.

```nu
open --raw notes.md
```

Any table can become Markdown, or another format with `to json`, `to csv` and
the rest.

```nu
open orders.nuon | first 5 | select item price status | to md
```

Run a table to copy from.

```nu
open orders.nuon | first 5 | select item price status
```

- Drag across some cells and press cmd-c to copy them.
- **Edit > Copy Result As** copies the result as JSON, CSV and more.
- cmd-e saves the result to a file, in the format its extension names, such
  as `.csv` or `.json`.
- **File > Save Result as PNG** saves a picture of it.

jake also starts from another shell. Open a terminal, `cd` to the practice
folder, whose path is in jake's title bar, and try these. The first opens a
file as a table that reloads when the file changes. The second shows how two
files differ.

```sh
jake stock.csv
jake compare shop.yaml shop.json
```

More in [Copying and saving](copying-and-saving.md) and
[Markdown](markdown.md).

## Making it yours

The last button in the toolbar opens the settings. You can change how
tables look, turn features off, and have Stages open after every run.
cmd-shift-d switches between light and dark.

An alias gives a command a shorter name. This one lists files with every
detail.

```nu
alias ll = ls --long
```

```nu
ll
```

It lasts until you close jake. To keep it, pick **Session > Edit config.nu**
and add the same line there. That is your Nushell config, the one `nu` uses,
and it loads each time jake starts. cmd-shift-r restarts Nushell to load it
now.

Another line worth adding lets `$ans.last` hold your last result, so you can
carry on from it without running it again. Try it here first.

```nu
$env.config.max_last_result_size = 10mb
```

```nu
[3 1 2]
```

```nu
$ans.last | sort
```

If you use a coding agent such as Claude Code, it can run Nushell in jake's
window. Turn on **Settings > Features > Agents**, follow the setup in
[Agents](agents.md), then ask it which items in `stock.csv` need reordering.
Anything that would change something outside jake waits for you to allow it.

## Where to go next

You've now used most of what jake does. For more data to practice on, jake's
example scripts are online. This downloads one to the practice folder and
runs it, which makes a table of four days of requests to a web shop.

```nu
http get https://raw.githubusercontent.com/fdncred/jake/main/examples/requests.nu | save --force requests.nu
```

```nu
source requests.nu
```

```nu
$requests | where status >= 500
```

The comments at the top of the script say what to try with it.

```nu
open --raw requests.nu
```

When you're ready, point jake at something of your own.

```nu
cd ~
```

- The [documentation](README.md) has a page for each feature, and a list of
  [the other example scripts](README.md#trying-it-out).
- [The Nushell Book](https://www.nushell.sh/book/) covers the language in
  full.

`help commands` lists every command, and it's a table, so you know how to
search it.

```nu
help commands | where name =~ "str" | select name description
```
