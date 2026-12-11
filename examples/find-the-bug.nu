#!/usr/bin/env nu
# Find the bug. This report should name two big spenders, Kofi and Ana, but
# it names nobody. There are two bugs.
#
# In jake, from jake's folder, type `run examples/find-the-bug.nu` in the prompt
# without pressing Enter, and press cmd-shift-g. The Pipeline Designer opens
# the script to debug. Press Debug, then Step. Enter would run it without
# stopping instead.
#
# Debug it and Step through. The dot after each box says how many rows passed
# it, so the box where the count drops too far holds the first bug. Click the
# dots on either side of a box to compare the rows in the Data pane. That
# finds the second. Fix each in the box's fields in the Properties pane,
# press Enter, and Debug again. Save writes the fixes back to this file.

const ORDERS = [
    [customer, status, price, quantity];
    [Ana, Shipped, 40, 3]
    [Kofi, shipped, 25, 5]
    [Ana, shipped, 15, 2]
    [Mei, Pending, 90, 1]
    [Kofi, Shipped, 30, 1]
    [Luis, shipped, 12, 4]
]

def main [--over: int = 100] {
    let shipped = $ORDERS | where status == "shipped"
    let totals = $shipped | insert total {|order| $order.price + $order.quantity }
    let spent = $totals | group-by customer | items {|customer, rows|
        {customer: $customer, spent: ($rows | get total | math sum)}
    }
    $spent | where spent > $over | sort-by spent --reverse
}
