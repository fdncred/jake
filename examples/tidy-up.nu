# A shop's back-office folder that needs tidying: old logs, last quarter's
# reports and a price list due a rise. Each command here writes, deletes,
# moves or records something, so try Effects on them. Effects shows what a
# pipeline would change, and changes nothing.
#
# In jake, run `source examples/tidy-up.nu` from jake's folder. It makes the
# folder in your temp directory, fills it, and moves you into it. To start
# over, `cd -` back and source it again. The commands only touch that folder.
#
# Things to try:
# - Type `reprice 10` and click Effects above the prompt, before pressing
#   Enter. Each row of prices.json whose price would change shows what it
#   was above what it would be now.
# - `clean-logs --before 2026-10-01` lists the logs it would trash,
#   `archive-reports q3` the reports it would move, `note "call the
#   supplier"` that it would add to notes.txt, and `log-visit /pricing` the
#   stor table it would insert into.
# - Run `reprice 10` for real, then click Effects on its Entry. It shows
#   what running it again would change now, another 10%.
# - Type `open prices.json | where stock == 0 | save -f sold-out.json`. The
#   chip of the save says it would write sold-out.json, a new file, before
#   you press Enter.

const SANDBOX = $nu.temp-dir | path join jake-tidy-up
const VISITS = "jake_tidy_up_visits"

# Raises every price by `percent`, rounded to the cent.
def reprice [percent: number] {
    let file = $SANDBOX | path join prices.json
    # Read whole first: `save` refuses a file its own pipeline is reading.
    let raised = open $file
        | update price {|row| $row.price * (100 + $percent) / 100 | math round --precision 2 }
    $raised | save --force $file
}

# Moves the logs from before `before`, each named for its day, to the Trash.
def clean-logs [--before: datetime = 2026-10-01] {
    let old = ls ($SANDBOX | path join logs)
        | where {|log| ($log.name | path parse | get stem | into datetime) < $before }
        | get name
    if ($old | is-not-empty) {
        rm --trash ...$old
    }
}

# Moves the reports whose names start with `quarter` into the archive.
def archive-reports [quarter: string] {
    let reports = ls ($SANDBOX | path join reports)
        | where {|report| $report.name | path basename | str starts-with $quarter }
        | get name
    for report in $reports {
        mv $report ($SANDBOX | path join archive)
    }
}

# Adds a line to notes.txt.
def note [text: string] {
    $"($text)\n" | save --append ($SANDBOX | path join notes.txt)
}

# Records a visit to `page` in a stor table.
def log-visit [page: string] {
    stor insert --table-name $VISITS --data-record {page: $page, at: (date now)}
}

# nushell won't delete the folder you're in.
if ($env.PWD | str starts-with $SANDBOX) {
    cd $nu.temp-dir
}
if ($SANDBOX | path exists) {
    rm --recursive --trash $SANDBOX
}
mkdir ($SANDBOX | path join logs) ($SANDBOX | path join reports) ($SANDBOX | path join archive)

[
    [item, stock, price];
    ["desk lamp", 12, 35.50]
    ["floor lamp", 0, 64.00]
    ["office chair", 3, 310.00]
    ["monitor arm", 0, 89.00]
    ["cable tray", 40, 18.75]
] | save ($SANDBOX | path join prices.json)

"Reorder chairs before the sale.\n" | save ($SANDBOX | path join notes.txt)

for day in [2026-08-31 2026-09-14 2026-09-28 2026-10-12 2026-10-26 2026-11-09] {
    let name = $day | format date "%Y-%m-%d"
    $"($name) 120 requests, 2 errors\n" | save ($SANDBOX | path join logs $"($name).log")
}

for report in [q3-sales q3-returns q4-plan] {
    $"# ($report)\n" | save ($SANDBOX | path join reports $"($report).md")
}

if $VISITS not-in (stor open | columns) {
    stor create --table-name $VISITS --columns {page: str, at: datetime} | ignore
}

cd $SANDBOX
