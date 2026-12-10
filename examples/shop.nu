# A month of orders from a small online shop, to try jake's table tools on.
#
# In jake, run `source examples/shop.nu` from jake's folder. It makes two
# tables, $orders and $customers. Run `$orders`, then:
#
# Value Checklists
# - Click the funnel on the status header, uncheck cancelled and returned,
#   and click Apply. jake writes the `where` that keeps the rest.
#
# Frequency and pivots
# - Right-click the category header and pick Frequency.
# - Click Pivot under the table: Group by category, spread status Across,
#   and Measure price with sum.
#
# Column Completion
# - Type `$orders | where ship.` and press Tab for the columns nested in
#   ship, or `$orders | where status == ` and Tab for its values, most
#   common first.
#
# The Cell Inspector
# - Double-click an item cell to inspect it under the table. Get writes
#   `$orders | get 0.item` into the prompt, for Enter to run. Edit the value
#   and press Enter, and the prompt gets the `update` that changes it.
# - Double-click a ship cell to inspect its record the same way, and click
#   Open there to see it as its own Block. Settings > Double-Click Nested
#   Values can make the double-click open it instead.
#
# Cell Origin
# - Run `$orders | insert total {|order| $order.price * $order.quantity }`
#   and hold alt over a total cell. jake marks the code that made it.
#
# Joins
# - Click Join on the `$orders` Entry, then Join with on a `$customers`
#   Entry. The builder pairs customer_id with id and counts 18 of the 20
#   orders matching. Keep Anti shows the 2 whose customer isn't on the list.
#
# Nested values
# - Run `$orders | group-by category --to-table`. Each category's orders
#   show inside its cell. Hold the pointer over a ship record in them to
#   peek at it. Click Nested under the table to fold them, and again to
#   open them.
# - Click Stages on `$orders | where status != cancelled | group-by category
#   --to-table | update items { group-by status | update cells { get price
#   | math sum } } | flatten items` and pick the chips in turn. The groups
#   show what they hold at each Stage.
#
# Rewind and Branch
# - Run `let orders = $orders | where status == pending`. Rewind on that
#   Entry brings every order back. Branch from Here tries another status in
#   a second window and leaves this one as it is.

let customers = [
    [id, name, city, since, tier];
    [1, "Ana Silva", Lisbon, 2023-04-12, gold]
    [2, "Kofi Mensah", Accra, 2024-01-30, silver]
    [3, "Mei Tanaka", Osaka, 2022-09-05, gold]
    [4, "Luis Ortega", Madrid, 2025-06-18, bronze]
    [5, "Priya Nair", Pune, 2024-11-02, silver]
    [6, "Sam Okafor", Lagos, 2026-02-14, bronze]
]

let orders = [
    [id, customer_id, placed, item, category, price, quantity, status, ship];
    [1, 1, 2026-11-02, "standing desk", furniture, 420.00, 1, delivered,
        {city: Lisbon, country: Portugal, carrier: CTT}]
    [2, 2, 2026-11-03, "desk lamp", lighting, 35.50, 2, delivered,
        {city: Accra, country: Ghana, carrier: DHL}]
    [3, 3, 2026-11-04, "monitor arm", accessories, 89.00, 1, delivered,
        {city: Osaka, country: Japan, carrier: Yamato}]
    [4, 1, 2026-11-06, "cable tray", accessories, 18.75, 3, delivered,
        {city: Lisbon, country: Portugal, carrier: CTT}]
    [5, 4, 2026-11-07, "office chair", furniture, 310.00, 1, returned,
        {city: Madrid, country: Spain, carrier: SEUR}]
    [6, 5, 2026-11-09, "floor lamp", lighting, 64.00, 1, delivered,
        {city: Pune, country: India, carrier: BlueDart}]
    [7, 7, 2026-11-10, webcam, electronics, 59.90, 1, cancelled,
        {city: Nairobi, country: Kenya, carrier: DHL}]
    [8, 3, 2026-11-12, keyboard, electronics, 129.00, 1, delivered,
        {city: Osaka, country: Japan, carrier: Yamato}]
    [9, 2, 2026-11-14, footrest, furniture, 45.00, 1, shipped,
        {city: Accra, country: Ghana, carrier: DHL}]
    [10, 5, 2026-11-15, "usb hub", electronics, 24.99, 2, delivered,
        {city: Pune, country: India, carrier: BlueDart}]
    [11, 1, 2026-11-18, bookshelf, furniture, 150.00, 1, shipped,
        {city: Porto, country: Portugal, carrier: CTT}]
    [12, 4, 2026-11-19, "desk mat", accessories, 22.00, 2, delivered,
        {city: Madrid, country: Spain, carrier: SEUR}]
    [13, 3, 2026-11-21, "led strip", lighting, 19.50, 4, returned,
        {city: Osaka, country: Japan, carrier: Yamato}]
    [14, 7, 2026-11-22, headphones, electronics, 199.00, 1, pending,
        {city: Nairobi, country: Kenya, carrier: DHL}]
    [15, 5, 2026-11-24, monitor, electronics, 249.00, 2, shipped,
        {city: Mumbai, country: India, carrier: BlueDart}]
    [16, 2, 2026-11-25, "plant stand", furniture, 38.00, 1, pending,
        {city: Accra, country: Ghana, carrier: DHL}]
    [17, 1, 2026-11-27, "ring light", lighting, 42.00, 1, cancelled,
        {city: Lisbon, country: Portugal, carrier: CTT}]
    [18, 3, 2026-11-28, "laptop stand", accessories, 54.00, 1, shipped,
        {city: Kyoto, country: Japan, carrier: Yamato}]
    [19, 4, 2026-11-29, mouse, electronics, 39.00, 1, pending,
        {city: Madrid, country: Spain, carrier: SEUR}]
    [20, 5, 2026-11-30, "drawer unit", furniture, 175.00, 1, pending,
        {city: Pune, country: India, carrier: BlueDart}]
]
