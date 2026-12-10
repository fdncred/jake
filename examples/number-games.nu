#!/usr/bin/env nu
# FizzBuzz, primes and the Collatz sequence: closures, branches and a loop.
#
# In jake, from jake's folder, type `run examples/number-games.nu` in the prompt
# without pressing Enter, and press cmd-shift-g. The Pipeline Designer opens
# the script to debug. Press Debug, then Step. Enter would run it without
# stopping instead.
#
# Things to try:
# - Each `each` and `where` box runs a closure, drawn as the frame below the
#   box. The `if` branches inside `fizzbuzz` are frames of their own.
# - Pick the `$n =` box inside the `while` frame and press F9. Continue then
#   stops on every pass, and the Variables pane shows `$n` and `$steps`
#   changing.
# - Step into `fizzbuzz` from the `each` closure, then Step Out.

def fizzbuzz [n: int] {
    if $n mod 15 == 0 {
        "FizzBuzz"
    } else if $n mod 3 == 0 {
        "Fizz"
    } else if $n mod 5 == 0 {
        "Buzz"
    } else {
        $n | into string
    }
}

def is-prime [n: int] {
    $n > 1 and (2..<$n | where {|d| $n mod $d == 0 } | is-empty)
}

def collatz [start: int] {
    mut n = $start
    mut steps = [$n]
    while $n != 1 {
        $n = if $n mod 2 == 0 { $n // 2 } else { 3 * $n + 1 }
        $steps = $steps | append $n
    }
    $steps
}

def main [--upto: int = 20, --start: int = 27] {
    let words = 1..$upto | each {|n| fizzbuzz $n }
    let primes = 1..$upto | where {|n| is-prime $n }
    let path = collatz $start
    print ($words | str join " ")
    print $"primes up to ($upto): ($primes | each { into string } | str join ', ')"
    print $"($start) reaches 1 in ($path | length) steps, peaking at ($path | math max)"
}
