# Homing

[![CI](https://github.com/JoeyLipton/homing/actions/workflows/ci.yml/badge.svg)](https://github.com/JoeyLipton/homing/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/JoeyLipton/homing?sort=semver)](https://github.com/JoeyLipton/homing/releases/latest)
[![License: MIT](https://img.shields.io/github/license/JoeyLipton/homing)](LICENSE)

Click anything on your screen without touching the mouse.

Press a key and every button, link and text field on your screen gets a
short label, in every window on every monitor. Type the label and Homing
clicks it. It also scrolls from the keyboard and jumps between windows on
every workspace.

It's for Linux desktops running X11, built for i3, and inspired by
[Homerow](https://www.homerow.app/), which is Mac-only. Homing asks apps
for their buttons the way a screen reader does, so labels land on real
buttons, not guesses. For apps that don't take part, like terminals, it
looks at a picture of the window instead.

![Click mode on a web page: labels appear on every button and link, a label is typed, and the Save button changes to Saved. Then scroll mode outlines the page in blue.](docs/demo.gif)

<sub>The page is a made-up app in <code>docs/demo</code>. All pictures here
are real, recorded with <code>scripts/screenshots.sh</code>.</sub>

## What it does

- **Click mode** (`Super+C`). Labels on everything you can click, in every
  window you can see, so you can click into a window without focusing it
  first. Type one to click it. Hold Shift for a right click, Ctrl for a
  middle click (new tab, in a browser), Alt for a double click.
- **Each screen has its own keys.** With more than one monitor, each
  one's labels start with keys of its own, so the first key tells you
  where a label is, and the second can be any key. Every label is then two
  keys, on every screen. Drag your main screen to the top in Settings ›
  Clicking › Screens: it gets the most keys and the easiest ones. A
  monitor keeps its keys wherever you plug it in.
- **Search.** Press `/` and type part of a button's text, then Return.
- **Scroll mode** (`Super+Shift+S`). `j` and `k` scroll, `d` and `u` move
  half a page, `gg` and `G` go to the top and bottom. Hold a key to keep
  going, and add Shift to go faster.
- **Window overview** (`Super+O`). Every window on every workspace, with a
  recent picture of it. Type a label to go there, or hold Shift to bring
  it to the workspace you're on.
- **Terminals.** Terminals built on VTE (Xfce Terminal, GNOME Terminal,
  Tilix and others) share the text on screen, so every word gets a label
  in exactly the right place, and `/` finds words by their text.
- **Works in apps that show nothing.** Other terminals, games and some
  custom-drawn apps don't tell anyone what's in them. Homing finds the
  words and icons in a picture of the window, and a grid (`Tab` in click
  mode) clicks anywhere. It reads the window itself, so a wallpaper
  showing through a see-through terminal is never mistaken for buttons,
  and a photo gets one label instead of one on every shape in it.
- **Fast.** Homing finds the buttons on a busy web page (a couple of
  hundred of them) in about 15 milliseconds.
- **Keeps clicking** if you want: labels come back after each click until
  you press Escape.
- **Stable labels**, if you want: the same keys for the same buttons every
  time, so your fingers learn them.
- **Tray icons** in i3bar get labels too.
- **Shortcuts your way.** Any key combination, a single modifier tapped on
  its own (Right Ctrl, say), or Caps Lock turned into a Hyper key that
  nothing else uses.
- **A tray icon and a settings window** for all of it, plus a command
  line for scripts and i3 bindings.

<p>
  <img src="docs/search.png" alt="Search: typing save highlights all six Save buttons, the first one in blue" width="49%">
  <img src="docs/windows.png" alt="The window overview: three windows from three workspaces as cards with pictures and labels" width="49%">
</p>
<p>
  <img src="docs/terminal.png" alt="Labels on the words in a terminal, found by looking at a picture of it" width="49%">
  <img src="docs/settings.png" alt="The settings window, on the Clicking page, with a preview of the label style" width="49%">
</p>

## Installing

Download the file for your computer from the
[latest release](https://github.com/JoeyLipton/homing/releases/latest)
(`x86_64` for most PCs, `aarch64` for ARM):

```sh
version=v0.1.0
arch=x86_64
name="homing-${version}-${arch}-linux"
curl -LO "https://github.com/JoeyLipton/homing/releases/download/${version}/${name}.tar.gz"
tar -xzf "${name}.tar.gz"
install -Dm755 "${name}/homing" ~/.local/bin/homing
install -Dm644 "${name}/homing.1" ~/.local/share/man/man1/homing.1
```

Each download comes with a checksum file and is signed by GitHub, so you
can check it's the real thing with
`gh attestation verify "${name}.tar.gz" -R JoeyLipton/homing`.

To build it yourself, you need Rust 1.88 or newer:

```sh
git clone https://github.com/JoeyLipton/homing.git
cd homing
make install   # installs to ~/.local
```

On Arch, `cd packaging/arch && makepkg -si` builds a package.

Homing needs an X11 session (not Wayland) and `at-spi2-core`, which most
desktops already have. A compositor such as picom makes labels
see-through with rounded corners; without one they still work.

## Getting started

Start it with i3 by adding this to `~/.config/i3/config`:

```
exec --no-startup-id homing
```

The first time it runs, Homing turns on your session's accessibility
switch, which is how apps know to share their buttons. Apps check it when
they start, so **restart the apps that were already open**. The setting
is saved, so this happens once.

Then run:

```sh
homing check
```

It lists every open window and whether Homing can see its buttons. If it
says an app is "built on Chromium", run `homing setup` (next section).

### Apps built on Chromium

Chrome, Chromium, Brave, VS Code, Discord, Obsidian, Spotify and other
Electron apps keep their buttons to themselves unless they're started
with `--force-renderer-accessibility`. `homing setup` adds that flag for
the ones you have installed:

```console
$ homing setup
Accessibility is on.

Apps built on Chromium only show their buttons when started with
--force-renderer-accessibility. Homing can add it for:

  Chromium                 ~/.config/chromium-flags.conf
  Electron apps            ~/.config/electron-flags.conf
  Spotify                  ~/.config/spotify-flags.conf
  Discord                  ~/.local/share/applications/discord.desktop

It makes these apps use a little more memory. `homing setup --undo` takes it out again.

Add the flag? [Y/n]
```

Then restart those apps. `homing setup --undo` takes the flag out again.
Until then, Homing still finds buttons in them by looking at the picture.

## Keys

### Click mode

| Key | What it does |
| --- | --- |
| a label | click it |
| Shift + label | right click |
| Ctrl + label | middle click |
| Alt + label | double click |
| `/` | search the text of buttons and links (Tab for the next match, Return to click) |
| Tab | switch to the grid |
| Backspace | undo a letter |
| Escape | close |

### Scroll mode

| Key | What it does |
| --- | --- |
| `j` `k` | down, up (hold to keep going) |
| `h` `l` | left, right |
| `d` `u` | half a page down, up |
| `gg` `G` | top, bottom |
| Shift | faster |
| `1`–`9`, Tab | pick another scrollable area |
| Escape, `q`, Return | done |

### Window overview

| Key | What it does |
| --- | --- |
| a label | go to that window |
| Shift + label | bring it to this workspace |
| `/` | find a window by title or app |

A mouse click, or pressing a mode's shortcut again, closes any mode.

## Settings

Open the settings window with `homing settings`, or from the tray icon.
Everything is saved to `~/.config/homing/homing.toml`, and edits you make
to that file apply as soon as you save it. You don't need the file at
all; this is what it can hold:

```toml
tray_icon = true
sounds = false              # a soft tick on each click
stats = true                # daily totals only, kept on this computer
caps_lock_hyper = false     # Caps Lock becomes Hyper (Mod3)
ignored_apps = ["Steam"]    # WM_CLASS names Homing stays out of

[shortcuts]
click = "Super+c"
scroll = "Super+Shift+s"
windows = "Super+o"
grid = ""
search = "Ctrl_R"           # a lone modifier works too

[labels]
characters = "asdfjklghqweruiopzxcvnmtyb"   # most comfortable first
size = 13.0
theme = "dark"              # dark, light, classic or glass
stable = false              # same keys for the same buttons
hide_until_typed = false    # search first

[click]
chain = false               # keep clicking until Escape
pointer_after = "stay"      # stay, return or hide
image_detection = "auto"    # auto, always or never
tray_icons = true
read_ahead = true           # read the windows you're not in while you work

[scroll]
speed = 5
dash_speed = 9
auto_exit = 0               # leave after this many idle seconds
show_numbers = true

[windows]
all_workspaces = true
thumbnails = true

# Monitors, main one first, and the keys their labels start with.
# Homing fills these in; Settings can reorder them.
[[screens]]
name = "LG HDR 4K"
keys = "asdfgqwerzxcvtb"

[[screens]]
name = "Built-in screen"
keys = "jklhuiopnmy"
```

If you'd rather bind keys in i3 than have Homing grab them, set
`enabled = false` under `[shortcuts]` and use the commands:

```
bindsym $mod+c exec --no-startup-id homing click
bindsym $mod+Shift+s exec --no-startup-id homing scroll
bindsym $mod+o exec --no-startup-id homing windows
```

## Commands

| Command | What it does |
| --- | --- |
| `homing` | start, or open settings if it's running |
| `homing click [right\|middle\|double]` | show labels and click one |
| `homing search` | show labels and search right away |
| `homing scroll` | scroll mode |
| `homing windows` | the window overview |
| `homing grid` | click anywhere with a grid |
| `homing settings [page]` | open settings (general, clicking, scrolling, windows, shortcuts, apps, stats, about) |
| `homing pause`, `resume`, `toggle` | stop or start answering shortcuts |
| `homing status [--json]` | whether it runs, which mode, and (in JSON) the labels on screen |
| `homing check` | what works, and why not |
| `homing setup [--undo]` | turn on accessibility and set up apps built on Chromium |
| `homing dump [--json]` | what Homing sees in the focused window, and how long it took |
| `homing stats` | clicks, scrolls, window switches, streak and top apps |
| `homing reload`, `quit` | reread the config, or stop |

`man homing` has all the details.

## How it works

Linux apps describe what's on screen to the accessibility system, AT-SPI,
over their own D-Bus bus. Homing talks to it with a small D-Bus client of
its own that sends a whole batch of questions at once and never waits
long for an app that has stopped answering.

To find the buttons in a window, Homing asks the app to filter its own
tree and send just the visible, clickable parts (Firefox, Chromium and
GTK 3 apps can). GTK 4 and Qt apps send their whole tree in one go
instead, and as a last resort Homing walks the tree a level at a time.
Then it fetches every button's position in one more batch.

With i3, click mode asks i3 which windows are on screen (the front tab
of a tabbed container, every window of a split, floating windows on top)
and asks each of them, leaving out buttons hidden under a window higher
up. To keep the shortcut quick with a few monitors, the windows you're
not in are read while you work, and only the one you're in is read when
you press it. The X server says when a window changes, and it's read
again once it has been still for a moment. A window that never stops
(a video, a scrolling log) keeps its last reading. Monitors are told apart by the name they report about themselves
(their EDID), so a monitor's keys follow it from port to port.

Labels are drawn on a see-through, click-through window over each
monitor. Clicks are sent the same way a real mouse sends them, after any
keys you're still holding are let go, so a click never turns into
Super+click.

For apps that share nothing, Homing takes a picture of the window, marks
where brightness changes sharply, joins the marks into words and shapes,
and labels the ones that are the right size to click. The picture is of
the window's own contents, not the screen, so whatever shows through a
see-through window stays out of it. Photos and other pictures are told
apart from text and buttons by their grain and shading; a thumbnail gets
one label, and a picture filling the window is treated as a background.
Shapes much fainter than the clearest ones (a watermark, a texture) are
left alone. There's no model to download, and nothing leaves your
computer.

## Limits

- X11 only. Wayland doesn't let one program see or click into another's
  windows like this.
- An app has to have started after accessibility was turned on before it
  shares its buttons.
- Apps built on Chromium need `--force-renderer-accessibility` (see
  above). It makes them use a little more memory.
- Picture-based labels find words and icons, not what they mean, so they
  can land on text that isn't clickable.
- The window overview can only show a picture of a window that has been
  on screen since Homing started. The others show their app's icon.

## If something's wrong

- **No labels in an app.** Run `homing check`. Most often the app needs a
  restart, or `homing setup` for Chromium-based apps. `homing dump` with
  the app focused shows exactly what Homing gets from it.
- **"Some shortcuts are taken".** Another program, often i3, uses those
  keys. Pick others in Settings › Shortcuts, or bind the commands in i3.
- **Labels have black corners.** No compositor is running. Start picom.
- **Labels are on the wrong spot in one app.** Please open an issue with
  the app's name and `homing dump` output.

## Working on Homing

```sh
make test      # unit tests, no X server needed
make lint      # rustfmt and clippy
make desktop   # a real X session with i3: clicks, scrolls and switches windows
scripts/screenshots.sh   # retakes the pictures in docs/
```

See [CONTRIBUTING.md](CONTRIBUTING.md) to help out, and
[SECURITY.md](SECURITY.md) to report a security problem privately.

## License

MIT. The bundled Manrope font is under the SIL Open Font License; see
`assets/fonts/`.

Homing is a separate project and isn't affiliated with Homerow or its
makers.
