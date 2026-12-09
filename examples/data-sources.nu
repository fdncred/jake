# A folder with data in every form the Sources Panel lists: a CSV file,
# JSON lines, NUON, a SQLite database with two tables, and a stor table.
#
# In jake, run `source examples/data-sources.nu` from jake's folder. It makes
# the folder in your temp directory and moves you into it. To start over,
# `cd -` back and source it again.
#
# Things to try:
# - Open the Sources Panel with the database button in the toolbar, or
#   cmd-shift-b. Files lists the data files with their sizes, SQLite lists
#   shop.db, and stor lists the stor table. Chevrons open shop.db to its
#   tables and a table to its columns.
# - Click a row to put the code that opens it in the prompt, such as
#   `open shop.db | get sales`, or a column for the `query db` that
#   selects it.
# - Run `open orders.csv | where region == north | save north.csv`. The
#   panel looks again when the Entry finishes, and north.csv shows up.
# - From a terminal, `jake <the folder>/orders.csv` opens the file as a
#   table, from its folder. The folder's path is in jake's title bar.

const SANDBOX = $nu.temp-dir | path join jake-data-sources
const VISITS = "jake_data_sources_visits"

# nushell won't delete the folder you're in.
if ($env.PWD | str starts-with $SANDBOX) {
    cd $nu.temp-dir
}
if ($SANDBOX | path exists) {
    rm --recursive --trash $SANDBOX
}
mkdir $SANDBOX

[
    [order, region, item, quantity, total];
    [1001, north, "desk lamp", 2, 71.00]
    [1002, south, "office chair", 1, 310.00]
    [1003, north, "cable tray", 3, 56.25]
    [1004, east, "monitor arm", 1, 89.00]
    [1005, west, "floor lamp", 1, 64.00]
    [1006, north, keyboard, 1, 129.00]
] | save ($SANDBOX | path join orders.csv)

[
    {at: 2026-12-01T09:00:00, event: login, user: ana}
    {at: 2026-12-01T09:02:13, event: search, user: ana, query: lamp}
    {at: 2026-12-01T09:05:40, event: checkout, user: ana, order: 1001}
    {at: 2026-12-01T10:12:01, event: login, user: kofi}
] | each { to json --raw } | str join "\n" | save ($SANDBOX | path join events.jsonl)

{currency: EUR, tax_rate: 0.23, regions: [north, south, east, west]}
| save ($SANDBOX | path join settings.nuon)

let database = $SANDBOX | path join shop.db
[
    [sku, name, price];
    [L-01, "desk lamp", 35.50]
    [C-07, "office chair", 310.00]
    [T-12, "cable tray", 18.75]
] | into sqlite $database --table-name products
[
    [day, sku, sold];
    [2026-12-01, L-01, 4]
    [2026-12-01, T-12, 9]
    [2026-12-02, C-07, 1]
] | into sqlite $database --table-name sales

if $VISITS in (stor open | columns) {
    stor delete --table-name $VISITS
}
stor create --table-name $VISITS --columns {page: str, seconds: int} | ignore
[[page, seconds]; [/, 12] [/products, 48] [/checkout, 95]]
| each {|visit| stor insert --table-name $VISITS --data-record $visit }
| ignore

cd $SANDBOX
