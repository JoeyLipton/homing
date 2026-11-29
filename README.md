# Homing

Click anything on your screen without touching the mouse.

Homing puts a short label on every button, link and text field in the
window you're using. Type the label and Homing clicks it. It's for Linux
desktops running X11, built with i3 in mind, and inspired by
[Homerow](https://www.homerow.app/), which is Mac-only.

It asks apps for their buttons through the Linux accessibility system
(AT-SPI), the same way a screen reader does, so labels land on real
buttons rather than guesses.

> Homing is young. Click mode works; scrolling, the window overview and
> the settings window are on the way.

## Building

You need Rust 1.88 or newer.

```sh
cargo build --release
target/release/homing          # start it
```

## Using it

Press `Super+C` and labels appear. Type one to click it.

| Key | What it does |
| --- | --- |
| label letters | click (hold Shift to right click, Ctrl to middle click, Alt to double click) |
| `/` | search the text of buttons and links, then Return to click |
| Backspace | undo a letter |
| Escape | close |

### Getting apps to show their buttons

Homing needs the session's accessibility switch on. It turns it on when it
starts, and apps that were already open need a restart. Apps built on
Chromium (Chrome, Discord, Obsidian, VS Code, Spotify) also need the
`--force-renderer-accessibility` flag, which `homing setup` adds for you.

```sh
homing check    # what works, and what doesn't and why
homing setup    # turn accessibility on and set up Chromium-based apps
homing dump     # list what Homing sees in the focused window
```

## License

MIT

Homing is not affiliated with Homerow or its makers.
