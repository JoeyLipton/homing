# Changelog

## 0.1.0 (unreleased)

The first release.

- **Click mode** (`Super+C`): a label on every button, link and field in
  every window on screen, on every monitor; type it to click. With more
  than one monitor, each one's labels start with keys of their own and
  are always two keys long. Drag your main monitor to the top in
  Settings to give it the most keys, and the easiest ones. A monitor
  keeps its keys wherever it's plugged in. Shift, Ctrl and Alt make it a
  right, middle or double click. `/` searches the text of buttons instead.
  Labels can keep clicking after each click (chains), stay the same for
  the same buttons (stable labels), and come in four styles.
- Quick with several monitors: the windows you're not in are read while
  you work, and read again once they stop changing, so the shortcut only
  reads the one you're in.
- **Terminals built on VTE** (Xfce Terminal, GNOME Terminal, Tilix): a
  label on every word on screen, from the text the terminal shares.
- **Apps without accessibility** (other terminals, games): Homing looks
  for words and icons in a picture of the window, and a grid (Tab, or
  `homing grid`) clicks anywhere. It looks at the window's own picture,
  so a wallpaper behind a see-through window doesn't get labels; a photo
  gets one label, not one per shape in it; and faint shapes are left
  alone.
- **Scroll mode** (`Super+Shift+S`): `j`/`k`/`h`/`l`, `d`/`u` for half a
  page, `gg`/`G`, Shift to go faster, numbers to pick an area.
- **Window overview** (`Super+O`): every window on every workspace as a
  card with a recent picture; type a label to go there, Shift to bring it
  here.
- Drop-downs you can also type into get two labels: one for the text box
  and one for the arrow that opens the list.
- Labels on i3bar's tray icons.
- Shortcuts can be a modifier tapped on its own (Right Ctrl, say), and
  Caps Lock can become a Hyper key.
- A tray icon and menu, and a settings window for everything, including
  a page that shows which open apps show Homing their buttons.
- `homing check` explains what's missing, and `homing setup` turns on
  accessibility and sets up apps built on Chromium.
- Usage stats (daily totals only) and optional sounds.
