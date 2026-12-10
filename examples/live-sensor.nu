#!/usr/bin/env nu
# A greenhouse sensor that writes a reading to a JSON file every two seconds,
# to watch `jake FILE` reload a table as its file changes.
#
# Run it in a terminal with `nu examples/live-sensor.nu`. It prints the jake
# command to run in another terminal. The table jake opens gains a row with
# each reading, until the script stops after `--readings` of them.
#
# Things to try:
# - In that window, run `open readings.json | where temperature > 21` and
#   make it Live, rerunning when files change. It keeps up with the file too.
# - Settings > Features > Reload Opened Files turns the reloading off.

def main [--readings: int = 60] {
    let file = $nu.temp-dir | path join jake-live-sensor readings.json
    mkdir ($file | path dirname)
    print $"In another terminal, run: jake ($file)"
    1..$readings | reduce --fold [] {|reading, readings|
        let readings = $readings | append {
            reading: $reading
            time: (date now | format date "%H:%M:%S")
            temperature: (21 + (random float -1.5..1.5) | math round --precision 1)
            humidity: (random int 55..70)
            vent: (if $reading mod 10 < 5 { "open" } else { "closed" })
        }
        $readings | save --force $file
        sleep 2sec
        $readings
    } | ignore
    print $"Done: ($readings) readings in ($file)"
}
