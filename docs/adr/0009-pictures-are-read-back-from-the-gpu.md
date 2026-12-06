# Pictures are read back from the GPU

A Picture is drawn the way the Transcript draws the Block: a copy of the
Block, uncapped, goes in a window that is never shown, and GPUI's
`Window::render_to_image` reads that window back. GPUI compiles the readback
only with its `test-support` feature, so jake turns that feature on in
gpui-pre-platform, the crate that provides it, in every build.

Outside tests, the feature changes nothing jake runs: the executor keeps the
platform scheduler unless a test dispatcher is in use, and the rest of what
it adds are test helpers. It is turned on in the platform crate rather than
in gpui-kit, because gpui-kit's own test support wraps every control in an
observer that records its text each time it paints.

## Considered options

- **Draw Pictures again with our own renderer**, such as SVG through resvg.
  It would be a second way to draw tables, data bars, charts and themes,
  which would drift from what the Transcript shows.
- **Capture the main window.** It shows only what is scrolled into view, at
  the height Blocks are capped to.
- **Capture the screen with the operating system.** macOS needs the Screen
  Recording permission for that, and it still captures only what is shown.

## Consequences

- gpui-pre-platform is a direct dependency pinned to the version gpui-kit
  pins. When gpui-kit moves, that pin has to move with it.
- A Picture can be no larger than one GPU texture, 16384 device pixels a
  side, so long tables and text are cut to their first rows or lines, and
  wide ones at the right edge.
- The window a Picture is drawn in closes after the platform has asked it
  for the frame that drawing it woke; closed sooner, that request finds it
  gone and GPUI logs errors.
- On Linux, where GPUI's renderer does not read back, saving a Picture
  reports an error.
