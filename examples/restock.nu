#!/usr/bin/env nu
# Which items in a small shop are running low, and what restocking them costs.
#
# In jake, from jake's folder, type `run examples/restock.nu` in the prompt
# without pressing Enter, and press cmd-shift-g. The Pipeline Designer opens
# the script to debug. Press Debug, then Step. Enter would run it without
# stopping instead.
#
# Things to try:
# - Debug, then Step Over line by line. The Code pane marks each line as the
#   run reaches it. Each `let` puts its variable on the graph, wired to every
#   box that reads it, and in the Variables pane, where its chevron opens it
#   to its rows and fields.
# - Step into `low-stock` and `restock-cost`. Their bodies are the frames the
#   dashed wires point at. Step Out takes you back to `main`.
# - Type `--threshold 8` next to `main` in the toolbar, then Debug again.
# - Pick the `sort-by` box and take `--reverse` out of its source in the
#   Properties pane.

const STOCK = [
    [item, category, stock, price];
    [hammer, tools, 4, 12.5]
    [screwdriver, tools, 15, 6.0]
    [tape, supplies, 2, 3.25]
    [glue, supplies, 7, 4.5]
    [gloves, safety, 1, 9.0]
    [goggles, safety, 12, 14.0]
    [drill, tools, 3, 89.0]
]

def low-stock [threshold: int] {
    $STOCK | where stock < $threshold
}

def restock-cost [target: int] {
    insert needed {|row| $target - $row.stock } | insert cost {|row| $row.needed * $row.price }
}

def main [--threshold: int = 5, --target: int = 20] {
    let low = low-stock $threshold
    let order = $low | restock-cost $target | sort-by cost --reverse
    let by_category = $order | group-by category | items {|category, rows|
        {category: $category, cost: ($rows | get cost | math sum)}
    }
    print $"($low | length) items under ($threshold), ($order | get cost | math sum) to restock"
    print ($by_category | table)
    $order | select item stock needed cost
}
