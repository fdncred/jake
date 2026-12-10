#!/usr/bin/env nu
# Who has been busy in a git repository, and on which days of the week.
# It reads the git checkout it runs in, such as jake's own.
#
# In jake, from jake's folder, type `run examples/git-activity.nu` in the prompt
# without pressing Enter, and press cmd-shift-g. The Pipeline Designer opens
# the script to debug. Press Debug, then Step. Enter would run it without
# stopping instead.
#
# Things to try:
# - The `git` box is an external command, so its stripe has its own color.
#   `complete` takes its output whole, so the dot between them never waits.
# - Click the dot after `lines`, then the one after `split column`. The Data
#   pane shows plain text turning into a table.
# - Type `--repo /tmp` next to `main` in the toolbar, then Debug again. /tmp
#   isn't a checkout, so the `catch` frame runs.
# - Once the run ends, the Data pane shows what the script printed and its
#   result. The last dot, after `first 5`, shows them again later.

def commits [repo: path, count: int] {
    let run = ^git -C $repo log $"--max-count=($count)" --format=%an%x09%ad --date=short | complete
    if $run.exit_code != 0 {
        error make {msg: $"($repo) is not a git checkout"}
    }
    $run.stdout | lines | split column "\t" author date
}

def main [--repo: path = ".", --count: int = 300] {
    let log = try { commits $repo $count } catch {|error| print $error.msg; [] }
    let by_author = $log | group-by author | items {|author, rows| {author: $author, commits: ($rows | length)} }
    let by_day = $log | insert day {|row| $row.date | into datetime | format date "%A" } | get day | uniq --count
    print $"commits: ($log | length), authors: ($by_author | length)"
    print ($by_day | sort-by count --reverse | table)
    $by_author | sort-by commits --reverse | first 5
}
