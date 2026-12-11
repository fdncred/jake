# The Sources Panel

The Sources Panel lists where data lives, beside the Transcript, and a click
writes the code that opens it. Open it with the database button in the
toolbar, **View > Show or Hide Sources Panel**, or cmd-shift-b. It shares the
side with the [Scope Panel](scope-panel.md), in tabs until you
[arrange them](loaded-files-panel.md#arranging-the-panels).

<img src="images/sources-panel.png" width="400" alt="The Sources Panel listing data files, a SQLite file's tables and columns, a stor table and a dataframe">

It has four sections, each shown when it has something in it:

- **Files**: the data files in the Session's directory, with their sizes:
  CSV, TSV, JSON, JSON lines, NUON, xlsx and ods files, which `open` reads,
  and Parquet, Arrow and Avro files, which `polars open` reads.
- **SQLite**: the SQLite files there, each with its tables and views, and
  each table with its columns and their types.
- **stor**: the tables of the in-memory database `stor` keeps.
- **Dataframes**: the variables that hold a polars dataframe or lazyframe.

Click a row to insert its code into the prompt, or into the Entry you are
editing. A chevron shows a row's parts, and a click on a section heading
folds the section.

```nu
open orders.csv
open --raw events.jsonl | from json --objects
open app.db | get users
open app.db | query db 'select "active" from "users"'
stor open | get visits
$df | polars select name
```

A file name goes in bare when it can, as nushell's own completions write
it. One with a space, or anything else that would end a bare word, goes in
backticks, such as `` open `sales 2024.csv` ``. Only a name a backtick
string would still expand, one with a glob character such as `*` or `[` or
starting with `~`, is quoted: `open 'report[1].csv'`. Every path jake
writes, such as for a dropped file or `jake <file>`, is written the same
way.

jake reads SQLite files read-only, off the UI thread, and reads a file again
only once it has changed. The panel looks again each time an Entry finishes,
so a file an Entry saves, a `cd`, or a new `stor` table shows up.

A dataframe's columns come from the polars plugin, which jake can't vouch
for, so the Dataframes section lists the variables alone until you click
**Ask it**. jake then runs `polars schema` on each dataframe, and on new ones
until the panel closes.
