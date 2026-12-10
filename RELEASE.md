# Releasing jake

Pushing a version tag such as `v0.2.0` starts the release.
`.github/workflows/release.yml` builds `jake` for six targets with
[dist](https://github.com/axodotdev/cargo-dist) and publishes the GitHub
release. jake isn't on crates.io, and a different crate there has the name,
so there is no `cargo publish` step.

Run these from the repository's root. Set the version once, and the
commands below use it:

```nu
let v = "0.2.0"
```

## 1. Set the version

Release builds use the Nushell and reedline revisions that `Cargo.lock`
pins. To ship a newer Nushell main, update first, as
[Development](docs/development.md) describes.

Change `version` in `Cargo.toml` to the new version. `cargo update
--workspace` moves `Cargo.lock` to it without touching any dependency.

Add a section for the version to the top of `CHANGELOG.md`, headed
`## [<version>] - <date>`, and a link for it at the bottom. dist publishes
that section as the release notes on the GitHub release, and each archive
carries the whole file. Keep each bullet on one line: GitHub breaks a
release's notes at every newline. With the dist version that
`cargo-dist-version` pins, `dist plan --tag $"v($v)" --output-format=json`
shows the notes as `announcement_changelog`.

Commit the three files and push `main`:

```nu
cargo update --workspace
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -m $"Release ($v)"
git push origin main
```

## 2. Tag and push the tag

The tag is the version with a `v` in front. Pushing it starts the workflow.

```nu
git tag -m Release $"v($v)" main
git push origin $"v($v)"
```

If the tag doesn't match the version in `Cargo.toml`, dist stops with an
error and publishes nothing.

## 3. Watch the workflow

```nu
gh run watch --repo fdncred/jake
```

Each target builds on its own machine:

| Target                      | Machine                     | libghostty-vt      |
| --------------------------- | --------------------------- | ------------------ |
| `aarch64-apple-darwin`      | `macos-latest`              | prebuilt           |
| `x86_64-apple-darwin`       | `macos-26-intel`            | prebuilt           |
| `aarch64-unknown-linux-gnu` | `ubuntu-22.04-arm`          | built with Zig     |
| `x86_64-unknown-linux-gnu`  | `ubuntu-22.04`              | built with Zig     |
| `aarch64-pc-windows-msvc`   | `windows-11-vs2026-arm`     | built with Zig     |
| `x86_64-pc-windows-msvc`    | `windows-2022`              | built with Zig     |

## 4. Check the release page

`https://github.com/fdncred/jake/releases/tag/v<version>` should have:

- `jake-aarch64-apple-darwin.tar.xz`
- `jake-x86_64-apple-darwin.tar.xz`
- `jake-aarch64-unknown-linux-gnu.tar.xz`
- `jake-x86_64-unknown-linux-gnu.tar.xz`
- `jake-aarch64-pc-windows-msvc.zip`
- `jake-x86_64-pc-windows-msvc.zip`
- `jake-installer.sh` and `jake-installer.ps1`
- a `.sha256` file for each archive, `sha256.sum`, `source.tar.gz` and
  `dist-manifest.json`

## 5. Test the download

Install into a scratch folder, so the `jake` in `~/.cargo/bin` stays as it
is. `--disable-strategies compile` makes binstall fail when it can't find
the download, instead of quietly building from source.

```nu
cargo binstall --git https://github.com/fdncred/jake jake --install-path /tmp/jake-release --no-track --disable-strategies compile
^/tmp/jake-release/jake
```

The window should open, and About jake in the menu should name the new
version.

## If a build fails

A job that GitHub cancels because no runner picked it up ("The job was not
acquired by Runner") failed for capacity, not for anything in jake. The
macOS ARM runners run short at times, which is why only the Apple silicon
build uses them. GitHub cancels a job after about 15 minutes in the queue,
and a rerun can wait as long again. Rerun the failed jobs, and the jobs
that were skipped after them, on the same tag:

```nu
gh run rerun <run-id> --repo fdncred/jake --failed
```

dist publishes nothing unless every build succeeds, so after a real
failure the tag can be used again. Delete it here and on GitHub, fix the
problem, commit, push `main`, and go back to step 2.

```nu
git tag -d $"v($v)"
git push origin --delete $"v($v)"
```

## How the pieces fit

- dist writes `.github/workflows/release.yml` from `dist-workspace.toml`
  and `.github/build-setup.yml`. Don't edit the workflow. Change those
  files and run `dist generate` with the dist version that
  `cargo-dist-version` pins. `dist generate --check` says whether the
  workflow is out of date, and the workflow's plan job fails when it is.
- `[dist.github-custom-runners]` sets the macOS machines. dist's own
  defaults are pinned images that GitHub retires. The Apple silicon build
  runs on `macos-latest`. The Intel build runs natively on
  `macos-26-intel`, off the Apple silicon runners that GitHub runs short
  of. macOS 26 is the last macOS for Intel. When GitHub retires that
  image, set the Intel build back to `macos-latest`, which cross-builds
  it.
- libghostty-vt comes prebuilt only for macOS and Windows GNU. On Linux and
  Windows MSVC the `ghostty-vt-sys` build script compiles it from source
  with Zig 0.17, which `.github/build-setup.yml` installs on those runners.
- On Linux, GPUI builds against the development packages that
  [Development](docs/development.md) lists. `[dist.dependencies.apt]` in
  `dist-workspace.toml` has the Linux runners install them before the
  build.
- Pull requests run only `dist plan`. Nothing builds or publishes until a
  tag is pushed.
- `[profile.dist]` in `Cargo.toml` is the profile release builds use: the
  release profile with symbols stripped.
- `cargo binstall --git` clones `main` and reads the version and
  `[package.metadata.binstall]` from its `Cargo.toml`, then downloads the
  archive for the user's platform from that version's GitHub release. The
  archive names and layout there must match what dist builds. The binary
  sits in a folder named after the archive, except in the Windows zips,
  which have no folder. binstall's `quick-install` strategy is turned off,
  because it finds binaries by crate name and its `jake` is the other crate.
