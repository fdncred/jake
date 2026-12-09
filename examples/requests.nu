# Four days of a web shop's request log, to try jake's Stages on: what each
# command of a pipeline passed on, why a row went missing, and how the
# answer moves as you change a number.
#
# In jake, run `source examples/requests.nu` from jake's folder. It makes
# one table, $requests, with sizes, durations and dates to filter on.
#
# The Stage Strip
# - Run `$requests | where status == 200 and took > 200ms | sort-by took --reverse | first 3`
#   and click Stages: each chip names a command and what it passed on.
#
# Row Trace
# - Click the `$requests` chip, right-click the POST /api/orders row with
#   status 500, and pick Trace Row: the `where` dropped it, and the trace
#   says which part of its condition was false. Try the /health row too.
#
# Scrubbing
# - Type the pipeline above without pressing Enter, hold alt and drag
#   `200ms` sideways. It steps to 500ms and 1sec, and the preview counts
#   what is left at each step.
# - `$requests | where size > 100kb | get path | uniq` scrubs by size, and
#   `$requests | where at >= 2026-12-03 and status >= 500` by a day at a time.
#
# The Pipeline Designer
# - With a pipeline in the prompt, press cmd-shift-g to open it as boxes.
#   Run carries a dot along the lines, with the rows between each box.

let requests = [
    [id, at, method, path, status, size, took, client];
    [1, 2026-12-01T08:02:11, GET, /, 200, 14kb, 8ms, 10.0.0.4]
    [2, 2026-12-01T08:05:40, GET, /api/products, 200, 220kb, 340ms, 10.0.0.9]
    [3, 2026-12-01T08:06:02, POST, /api/orders, 500, 2kb, 1200ms, 10.0.0.9]
    [4, 2026-12-01T09:14:55, GET, /health, 200, 120b, 3ms, 10.0.0.1]
    [5, 2026-12-01T11:30:08, GET, /api/products/42, 200, 6kb, 45ms, 10.0.0.12]
    [6, 2026-12-01T13:47:19, GET, "/api/search?q=lamp", 200, 88kb, 610ms, 10.0.0.4]
    [7, 2026-12-01T16:22:41, DELETE, /api/cart/7, 404, 1kb, 12ms, 10.0.0.15]
    [8, 2026-12-02T07:58:03, GET, /, 200, 14kb, 9ms, 10.0.0.21]
    [9, 2026-12-02T08:40:27, POST, /api/login, 401, 1kb, 150ms, 10.0.0.21]
    [10, 2026-12-02T08:40:39, POST, /api/login, 200, 2kb, 180ms, 10.0.0.21]
    [11, 2026-12-02T10:05:12, GET, /api/reports/q4, 200, 1.4mb, 2300ms, 10.0.0.9]
    [12, 2026-12-02T12:18:50, GET, /health, 200, 120b, 2ms, 10.0.0.1]
    [13, 2026-12-02T15:33:06, PUT, /api/cart/12, 200, 3kb, 95ms, 10.0.0.15]
    [14, 2026-12-02T18:09:44, GET, /api/products, 200, 220kb, 290ms, 10.0.0.30]
    [15, 2026-12-03T06:51:20, GET, "/api/search?q=desk", 200, 102kb, 720ms, 10.0.0.30]
    [16, 2026-12-03T09:02:37, POST, /api/orders, 201, 4kb, 260ms, 10.0.0.12]
    [17, 2026-12-03T09:03:01, POST, /api/orders, 500, 2kb, 1500ms, 10.0.0.4]
    [18, 2026-12-03T11:45:58, GET, /health, 200, 120b, 4ms, 10.0.0.1]
    [19, 2026-12-03T14:12:09, GET, /api/products/7, 200, 6kb, 38ms, 10.0.0.21]
    [20, 2026-12-03T19:27:33, GET, /admin, 403, 1kb, 6ms, 10.0.0.44]
    [21, 2026-12-04T08:15:02, GET, /, 200, 14kb, 11ms, 10.0.0.9]
    [22, 2026-12-04T09:30:46, GET, /api/reports/q4, 200, 1.4mb, 1900ms, 10.0.0.12]
    [23, 2026-12-04T10:58:14, POST, /api/orders, 201, 5kb, 230ms, 10.0.0.30]
    [24, 2026-12-04T13:20:29, GET, /api/products, 504, 0b, 30sec, 10.0.0.4]
]
