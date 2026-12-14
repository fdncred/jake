# Development

## Building

```sh
cargo run --release
cargo test --workspace
```

A few tests draw a window off screen, to see where its panes and its keyboard
focus end up. They need gpui's test support, which
`cargo test --features snapshot` turns on.

Linux builds need the development packages GPUI links against. On Debian and
Ubuntu:

```sh
sudo apt install clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libfontconfig-dev libfreetype-dev libx11-xcb-dev
```

A release build on Windows is a GUI program, so it opens no console window.
The console programs it starts share one hidden console instead of each
opening a window. A debug build keeps its console, for logs.

`cargo bench --bench large_data` times what a large result costs before it is
drawn: formatting 100,000 and 1,000,000 rows of five columns into cells, the
same with color closures for filesizes, dates and text, and profiling one
column.
Run it alone, with no `RUSTFLAGS`, before and after a change to
`src/format.rs` or `src/profile.rs`. `cargo test` rebuilds `target/debug/jake`
without the snapshot feature, so build it again with `--features snapshot`
before a snapshot run.

`crates/jake-term` is the pseudo-terminal and screen emulator behind Terminal
Blocks. It knows nothing about GPUI or Nushell, and has its own tests.

The emulator is Ghostty's libghostty-vt, a Zig library that the `ghostty-vt`
crate links statically. The first build downloads it. On macOS, and on Windows
with the GNU toolchain, the download is a prebuilt library whose sha256 the
build script checks, so you don't need Zig. On Linux, and on Windows with
MSVC, the build script downloads the release source and builds it with
[Zig](https://ziglang.org) 0.17, which it looks for on `PATH` or in `ZIG`.
That takes a few minutes, once. To build offline, put the release files in a
directory and set `GHOSTTY_RELEASE_DIR` to it. The `ghostty-vt-sys` README
lists the files and the other settings.

`ghostty-vt-sys` supports only macOS at run time so far. Its CI builds Linux
and Windows, and that is all it promises for them.

## The icon

`assets/icon/jake.svg` is the icon as Windows and Linux show it, a tile that
fills its square. `jake-macos.svg` is the same drawing on Apple's 824-pixel
tile, with its shadow, on a 1024-pixel canvas. The PNGs and `jake.ico` are
renderings of the two. Sizes up to 64 pixels are drawn with the bars snapped
to whole pixels rather than scaled down from `jake.svg`, so they stay sharp.

- On Windows, `build.rs` embeds `jake.ico` in `jake.exe` as icon resource 1,
  which GPUI loads as the window icon. That needs the Windows SDK's `rc.exe`,
  which Visual Studio installs. Without it the build still succeeds, and jake
  has Windows' blank icon.
- On macOS, jake sets its Dock icon from `jake-macos.png` when it starts,
  since it runs as a bare binary rather than an app bundle.
- On Linux, jake sets the X11 window icon and writes the desktop entry the
  README describes. A build run with `cargo run` points that entry at
  itself until the installed jake runs again.

## Logs

jake logs warnings and errors to the terminal it was started from, except
those of Nushell's parser. That parser logs an error for some unfinished
input, which the Prompt Editor parses as you type, and `nu` shows none of its
logs unless asked. `RUST_LOG` changes this as usual, and
`RUST_LOG=nu_parser=error` brings the parser's logs back.

## Tracking Nushell's main branch

jake builds against Nushell's `main` branch through `[patch.crates-io]`, so
it runs the same Nushell as a `nu` built from main and loads the same config.
To move to the latest main, update, then pin reedline to the revision that
Nushell commit locks, since reedline's own main may have moved past it:

```nu
cargo update
let nushell = open Cargo.lock | from toml | get package
    | where name == nu-cli | first | get source | split row '#' | last
let reedline = http get $"https://raw.githubusercontent.com/nushell/nushell/($nushell)/Cargo.lock"
    | from toml | get package | where name == reedline | first | get source
    | split row '#' | last
cargo update -p reedline --precise $reedline
```

When Nushell main changes its version, change the `nu-*` versions in
`Cargo.toml` to match. A `config.nu` written for a much newer or older `nu`
can report errors at startup.

## The tutorial

`docs/tutorial.md` is both a page of these docs and the text of jake's
Tutorial window, compiled in. Each `##` heading starts a lesson. A code block
fenced as `nu` can be clicked there, and the word after `nu` says what comes
next:

| Fence | What the code needs |
| --- | --- |
| `nu` | Enter runs it |
| `nu waits` | Enter runs it, then it waits for an answer, as `input` does |
| `nu unfinished` | Something other than Enter, such as Tab |

`tests/tutorial.rs` runs the plain `nu` blocks of each lesson in order, in a
new Session and a fresh practice folder, so a lesson can't lean on an earlier
one. It parses the `nu waits` blocks without running them. What a block reads
from this repository on GitHub with `http get`, the test opens from the
checkout, so it needs no network. A file a lesson links to there is missing
online until it is pushed to `main`.

The practice files are in `examples/tutorial`, apart from `find-the-bug.nu`,
which is the example script. A lesson may name a file in code only if it is
one of them or the lesson saves it, which a test in `src/tutorial.rs` checks.
To add one, put it in that folder and in the module's `FILES`. Write keys as
`cmd-`. The window shows them as `ctrl-` on Windows and Linux.

## Snapshot mode

Building with `--features snapshot` adds a mode that runs pipelines, saves
the window as a PNG and quits, without taking focus. It's how the images in
these docs were made. Snapshot runs neither read nor write your Nushell
history.

```sh
cargo build --features snapshot
JAKE_SNAPSHOT=out.png JAKE_SNAPSHOT_RUN=$'ls\nversion' ./target/debug/jake
```

Each line of `JAKE_SNAPSHOT_RUN` runs as an Entry, one after the other. The
other variables, in the order the snapshot uses them:

| Variable | What it does |
| --- | --- |
| `JAKE_SNAPSHOT_LAYOUTS=layouts.json` | Reads and saves the panes' layouts in this file. Without it, a snapshot starts from the default layouts and saves none, so yours are left alone |
| `JAKE_SNAPSHOT_OPEN=file.jakenb` | Opens a notebook before the first line runs |
| `JAKE_SNAPSHOT_AFTER=ms` | Takes the picture that long after the last line starts, while it still runs |
| `JAKE_SNAPSHOT_PROMPT=text` | Puts text in the Prompt Editor |
| `JAKE_SNAPSHOT_SCROLL=x,y,dx,dy` | Scrolls the wheel at a point; `x,y,dx,dy;x,y,dx,dy` scrolls more than once in one gesture |
| `JAKE_SNAPSHOT_DRAG=x1,y1,x2,y2` | Drags the mouse; add `,alt` to hold alt |
| `JAKE_SNAPSHOT_CLICKS='x,y;x,y'` | Clicks; `x,y,right` uses the right button, `x,y,double` double-clicks `x,y,hover` only moves there and `x,y,althover` moves there with alt held |
| `JAKE_SNAPSHOT_SIZE=width,height` | Resizes the window |
| `JAKE_SNAPSHOT_KEYS='h i enter'` | Types keys |
| `JAKE_SNAPSHOT_SAVE=path` | Saves a notebook, script, Markdown, plain text or Picture, as the extension says |
| `JAKE_SNAPSHOT_CLIPBOARD=1` | Saves what was copied next to the PNG, then restores your clipboard |

Points are in the window's logical pixels. The PNG is at the display's
scale, so twice as large on a Retina screen. An unfocused window doesn't
redraw on its own. Once the lines have run, the snapshot draws a frame,
waits 200 ms for work that frame started, such as parsing a long Markdown
document, and draws again before any scroll or click. It draws twice more
just before the capture.

The title bar and status bar show the working directory, and the
Scope Panel lists the environment, `JAKE_SNAPSHOT_*` included. For images
meant to be shared, run from a neutral directory with a clean environment,
such as `env -i HOME=... PATH=...`, and `hide-env` the snapshot variables in
a first line followed by `clear`.
