#!/usr/bin/env nu
# Who has been busy in a git repository, and on which days of the week.
# Run it from inside a git checkout, or point it at one with --repo.
#
# Things to try:
# - The `git` box is an external command; its stripe has its own color.
#   `complete` takes its output whole, so the dot between them never waits.
# - Click the dot after `lines`, then the one after `split column`: the Data
#   pane shows plain text turning into a table.
# - Point `--repo` at a folder that isn't a checkout: the `catch` frame runs.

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
