# Contributing to Homing

Thanks for helping. Bug reports, ideas and pull requests are all welcome.

## Setting up

You need Rust 1.88 or newer (`rust-toolchain.toml` picks the version CI
uses). The unit tests need no X server.

```sh
make test     # cargo test
make lint     # cargo fmt --check and cargo clippy
make build    # target/release/homing
make desktop  # the desktop smoke test (see below)
```

`tests/desktop.sh` runs Homing in a throwaway X session with i3, picom, a
GTK dialog and a terminal, and clicks, searches, scrolls and switches
windows for real. It needs Xvfb, i3, picom, xterm, yad, xdotool,
xwininfo, xrandr, jq, gdbus, dbus-run-session and at-spi2-core. It starts
its own session bus and accessibility bus with their own runtime
directory, so it never touches your desktop.

`homing dump` and `HOMING_DEBUG=1 homing daemon` show what Homing finds in
a window and how long it took, which helps with "it doesn't label X"
reports.

Xvfb has only one monitor. To try more, give i3 `fake-outputs` in its
config and Homing the same monitors in `HOMING_FAKE_MONITORS`, as
`NAME=WxH+X+Y` separated by commas:

```sh
HOMING_FAKE_MONITORS="LEFT=700x700+0+0,RIGHT=700x700+700+0" homing daemon
```

## How it fits together

- `src/dbus/`: a small D-Bus client that pipelines calls with deadlines.
- `src/a11y/`: finding clickable things through AT-SPI.
- `src/hints.rs`, `src/scroll.rs`, `src/overview.rs`: the modes.
- `src/vision.rs`: finding buttons in a picture, for apps with no
  accessibility.
- `src/ahead.rs`: reading the windows you're not in ahead of time, on a
  thread of its own.
- `src/scene.rs` and `src/x11/overlay.rs`: drawing labels on screen.
- `src/app.rs`: the daemon's event loop.
- `src/views/` and `src/ui/`: the tray menu and the settings window.

## Pull requests

- Keep a change focused on one thing, and explain what it fixes or adds.
- Add a test where you can. Anything about the overlay, clicking or real
  apps belongs in `tests/desktop.sh`.
- Never wait on an app without a deadline: a frozen app must not freeze
  Homing.
- Note user-visible changes in `CHANGELOG.md`, under the next version's
  heading, marked `(unreleased)`.

## Releasing

1. Replace `(unreleased)` in `CHANGELOG.md` with the date, and bump the
   version in `Cargo.toml` and `doc/homing.1`.
2. Merge that to `main`, then tag it: `git tag -a vX.Y.Z -m "Homing X.Y.Z"`
   and `git push origin vX.Y.Z`.
3. The release workflow builds both architectures, attests where they came
   from, and publishes the GitHub release with the changelog section as
   its notes.
