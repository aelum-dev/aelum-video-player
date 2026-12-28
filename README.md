# Video player

A media player for the [Aelum](https://aelum.dev) desktop: GTK4 + libadwaita on the outside,
libmpv on the inside. A borderless window filled by the video with a floating translucent HUD
over it — a top cluster (open + title, menu + close) and a bottom dock (seek row over
transport, volume, speed, pin and fullscreen) that fade away when the pointer goes idle.
Binary `aelum-video-player`, app ID `aelum.videoplayer.Player`.

It is a Cargo workspace of three crates with one hard rule between them: the playback core knows
nothing about GTK, and the UI never calls mpv directly. That seam is the reason the engine can be
swapped, and the reason the whole pipeline is testable without a display.

## What it does

- Plays video and audio through libmpv, drawn into a `GtkGLArea` via the mpv render API.
- A borderless floating interface: the video fills the window and the controls are translucent
  dark-glass pills over it — a top cluster with open, media title, menu and close, and a bottom
  dock with the seek bar, play/pause, previous/next, volume, speed presets, pin and fullscreen.
  The HUD fades out on idle in both windowed and fullscreen mode; dragging the top strip moves
  the window.
- A pin button (the lock icon) asks the Aelum compositor to keep the window above
  other windows and across workspaces — the player as a picture-in-picture while
  another window is the work.
- An About dialog (`AdwAboutDialog`) behind the primary menu.
- Drop files on the window to open them; dropping several opens them as a playlist.
- Opening one file builds a playlist from its directory, so the dock's skip buttons and the
  `<` / `>` keys switch to the previous/next **file**. Opening several files at once plays
  exactly those files as a playlist instead. `Ctrl`+`←`/`→` step chapters inside a title.
- Step frame by frame — forward with `K`, backward with `J` (mpv's precise
  previous-frame seek, so it works on any seekable video).
- Reopens where you left off: the play button starts the last title at the position it stopped at.
- Follows the system light/dark variant, and picks up the desktop palette live when it is recolored.
- Reads your own `~/.config/mpv/mpv.conf` — hardware decoding, subtitles, audio language, all of it.
- Interface in 28 languages, with the Arabic, Hebrew and Persian layouts mirrored right-to-left.

Keyboard: `Space` play/pause, `←`/`→` seek 5 s, `Ctrl`+`←`/`→` chapters, `J`/`K` previous/next
frame, `<`/`>` previous/next title, `↑`/`↓` volume, `m` mute, `f` or `F11` fullscreen, `Ctrl`+`O`
open, `Ctrl`+`Q` quit.

## Requirements

| Needs | Version | Notes |
|---|---|---|
| Rust | 1.85+ | the workspace uses edition 2024 |
| GTK | 4.24 | the `gtk4` crate is built with the `gnome_50` feature |
| libadwaita | 1.10 | features `v1_10` + `gtk_v4_24` |
| mpv / libmpv | 0.39+ | built and verified against 0.41; the directory playlist needs 0.39+ |
| pkgconf | any | to find the two libraries above |
| OpenGL | 3.3+ | loaded at runtime through libglvnd, so nothing names it at link time |

On Arch that is `pacman -S rust pkgconf gtk4 libadwaita mpv libglvnd` — the same set the
[Dockerfile](Dockerfile) installs.

## Build and run

```bash
cargo build --release --locked   # → target/release/aelum-video-player
cargo run -p aelum-video-player -- some-video.mkv
```

`--locked` matters: `Cargo.lock` is committed, and both the Arch package and the container build
use it, so a build elsewhere resolves exactly the crates this one was tested with.

The player is a single-instance `GApplication`. If you have a copy running from an earlier `cargo
run`, start a new one only after that one is gone (`pkill -x aelum-video-player`).

## Test it

```bash
cargo test --workspace                    # unit + headless engine tests
cargo clippy --workspace --all-targets    # the tree is kept at 0 warnings
```

The engine tests need no display, no GPU and no audio device: they drive mpv headless with
`ao=null` and check its software renderer against a generated fixture. They create their own
scratch directories under the system temp dir and remove them again, so they behave the same on
every machine and on every rerun. Point `MPV_TEST_VIDEO=/path/to/clip.mkv` at a real clip to run
the render probe against that instead of the fixture.

## Reproduce the build in a container

```bash
docker build -t video-player-build .
docker run --rm -e DISPLAY="$DISPLAY" -v /tmp/.X11-unix:/tmp/.X11-unix \
  video-player-build target/release/aelum-video-player some-video.mkv
```

The image is `archlinux:latest` plus the packages above, and it builds with `--locked` — the
quickest way to check the tree builds on a machine with none of this project's setup.

## Arch package

```bash
cp release.env.example release.env   # then set AELUM_GPG_KEY, see the file
./scripts/build-pkg.sh               # → dist/aelum-video-player-<ver>-1-x86_64.pkg.tar.zst
                                     #   + .sha256 + .sha256.asc + .asc signatures
./scripts/build-pkg.sh --no-sign     # same package, unsigned, for a test install
```

`build-pkg.sh` checks the PKGBUILD's `pkgver` against the workspace version, packages the tracked
tree, signs the package and its checksum, and verifies both signatures before it returns. Install
the package on a test host with `sudo pacman -U dist/aelum-video-player-<ver>-1-x86_64.pkg.tar.zst`,
or from the `[aelum]` repository with `sudo pacman -Syu && sudo pacman -S aelum-video-player`.

## Release

Everything for a signed release lives in this repo — there is no sibling
repository to clone; the only local file is the gitignored `release.env`. See
[`docs/release.md`](docs/release.md) for the full runbook.

```bash
cp release.env.example release.env   # signing key + R2 credentials, see file
./scripts/bump-version.sh 0.1.10 --changes "What changed" [--changes "…"]
```

One command cuts a full GPG-signed release: bumps `Cargo.toml`, `Cargo.lock`,
`packaging/PKGBUILD` and the AppStream metainfo release list; gates on
`cargo test` and zero-warning `cargo clippy`; makes a GPG-signed release commit
and signed annotated tag `v<ver>`; pushes both; builds and GPG-signs the Arch
package and checksum; publishes to the `[aelum]` repository with the built-in
`publish-repo.sh`; attaches the signed artifacts to the GitHub release; and
deletes the superseded package from R2 only after the new repository database
verifies.

Publishing needs a filled `release.env` (release signing key + R2 credentials),
an authenticated `gh` CLI, and `rclone`; `--no-push` and `--no-publish` are
rehearsal stops, and `--keep-old` leaves the previous package on R2.

## Your mpv configuration

The player reads `~/.config/mpv/mpv.conf` (and its `input.conf` and `scripts/`) like the mpv CLI
does, and your file wins where the two overlap — `autocreate-playlist=no` turns the directory
playlist off, `directory-mode=…` picks how the directory is scanned. Only the options the interface
itself depends on (`vo`, `keep-open`) are set by the player. The resume record lives next to that
file as `~/.config/mpv/last_played`, in mpv's own `key=value` format, so you can read or delete it
by hand. `MPV_HOME` relocates the whole directory, exactly as it does for mpv.

## How it is put together

```
crates/playback/  package `playback`: engine seam (the PlaybackEngine trait over mpv-engine),
                  the playback state fold, the resume record. No GTK dependency, ever.
crates/render/    package `render`: the GLArea render sink; gllink.rs loads the GL symbols
                  by hand (pure FFI)
crates/app/       package `aelum-video-player`: the only crate that knows libadwaita:
                  main.rs, window.rs, controls.rs, seek.rs, dnd.rs, volume.rs, theme.rs, i18n.rs
data/             stylesheet, translations, and app-identity files
packaging/        PKGBUILD for the Arch package
scripts/          build-pkg.sh, publish-repo.sh, bump-version.sh (signed release pipeline)
docs/             api-notes.md — API facts that cost real debugging time; release.md
```

- [`AGENTS.md`](AGENTS.md) — working notes: the layout, the rules, the pinned stack and the
  reasoning behind it, the commands.
- [`docs/api-notes.md`](docs/api-notes.md) — gtk4-rs / libadwaita / mpv / GL traps worth knowing
  before writing code against them.

## License

GPL-3.0-only — see [LICENSE](LICENSE). The binary links libmpv (GPL), GTK and libadwaita (LGPL);
the workspace crates carry the same license as the rest of the Aelum repositories.
