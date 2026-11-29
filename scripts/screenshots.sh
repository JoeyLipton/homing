#!/usr/bin/env bash
# Retakes the pictures in docs/ in a private X session (Xvfb, i3, picom,
# Firefox with the demo page in docs/demo, a terminal and a dialog).
#
#   scripts/screenshots.sh [path/to/homing]
#
# Needs Xvfb, i3, picom, Firefox, xterm, yad, xdotool, ImageMagick, ffmpeg,
# jq and at-spi2-core. Like tests/desktop.sh, it runs on its own session
# bus with its own runtime directory, so your desktop isn't touched.

set -euo pipefail

if [ -z "${HOMING_SHOTS_INNER:-}" ]; then
    WORK=$(mktemp -d)
    mkdir -p "$WORK/run" "$WORK/home"
    chmod 700 "$WORK/run"
    exec env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u AT_SPI_BUS_ADDRESS \
        XDG_RUNTIME_DIR="$WORK/run" HOME="$WORK/home" TMPDIR="$WORK" GIO_USE_VFS=local GIO_USE_VOLUME_MONITOR=unix \
        HOMING_SHOTS_WORK="$WORK" HOMING_SHOTS_INNER=1 \
        dbus-run-session -- "$0" "$@"
fi

REPO=$(cd "$(dirname "$0")/.." && pwd)
HOMING=$(realpath "${1:-$REPO/target/release/homing}")
OUT="$REPO/docs"
WORK=$HOMING_SHOTS_WORK
pids=()

cleanup() {
    timeout 5 "$HOMING" quit >/dev/null 2>&1 || true
    for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
    sleep 0.5
    # Firefox can start the document portal, which mounts itself here.
    mountpoint -q "$WORK/run/doc" 2>/dev/null && fusermount3 -u "$WORK/run/doc" 2>/dev/null
    rm -rf "$WORK"
}
trap cleanup EXIT

say() { echo "== $*"; }
status() { timeout 5 "$HOMING" status --json; }
wait_until() {
    local end=$((SECONDS + $1))
    shift
    until "$@" >/dev/null 2>&1; do
        [ "$SECONDS" -lt "$end" ] || { echo "timed out: $*" >&2; exit 1; }
        sleep 0.2
    done
}
mode_is() { [ "$(status | jq -r .mode)" = "$1" ]; }
has_labels() { [ "$(status | jq '.labels | length')" -gt 0 ]; }
label_for() { status | jq -r --arg n "$1" '[.labels[] | select(.name == $n)][0].label'; }
i3c() { timeout 5 i3-msg -q "$@"; }
shot() { import -window root "$WORK/full.png" && magick "$WORK/full.png" "$@"; }

W=1600
H=1000
exec 3>"$WORK/display"
Xvfb -displayfd 3 -screen 0 ${W}x${H}x24 +extension RANDR +extension Composite >/dev/null 2>&1 &
pids+=($!)
exec 3>&-
wait_until 10 test -s "$WORK/display"
export DISPLAY=":$(cat "$WORK/display")"
export XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state" I3SOCK="$WORK/i3.sock"
export GSETTINGS_BACKEND=memory GNOME_ACCESSIBILITY=1
mkdir -p "$XDG_CONFIG_HOME/homing"

# Our own accessibility bus (see tests/desktop.sh for why).
addr="unix:path=$WORK/a11y-bus"
export AT_SPI_BUS_ADDRESS="$addr"
dbus-daemon --config-file=/usr/share/defaults/at-spi2/accessibility.conf --address="$addr" \
    --fork --print-pid 4 4>"$WORK/a11ybus.pid" >/dev/null
pids+=("$(cat "$WORK/a11ybus.pid")")

output=$(xrandr --query | awk '$2 == "connected" { print $1; exit }')
cat >"$WORK/i3.conf" <<EOF
font pango:DejaVu Sans 9
ipc-socket $I3SOCK
default_border pixel 2
gaps inner 8
client.focused #4a8cff #4a8cff #ffffff #4a8cff #4a8cff
bar {
    position bottom
    tray_output $output
    status_command while :; do date +'%a %d %b  %H:%M'; sleep 30; done
    colors { background #1c1d22  statusline #d6d8de }
}
EOF
i3 -c "$WORK/i3.conf" >/dev/null 2>&1 &
pids+=($!)
wait_until 10 i3c nop
printf 'backend = "xrender";\nvsync = false;\nshadow = false;\nfading = false;\n' >"$WORK/picom.conf"
picom --config "$WORK/picom.conf" >/dev/null 2>&1 &
pids+=($!)

say "starting Homing"
"$HOMING" daemon >"$WORK/homing.log" 2>&1 &
pids+=($!)
wait_until 10 mode_is idle

say "starting Firefox"
# Serve the demo page, so the address bar shows localhost rather than a
# path on this computer.
python3 -I -m http.server 8765 --bind 127.0.0.1 --directory "$REPO/docs/demo" >/dev/null 2>&1 &
pids+=($!)
mkdir -p "$WORK/ff"
cat >"$WORK/ff/user.js" <<'EOF'
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("datareporting.policy.dataSubmissionPolicyBypassNotification", true);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("trailhead.firstrun.didSeeAboutWelcome", true);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.tabs.firefox-view", false);
user_pref("sidebar.revamp", false);
user_pref("browser.toolbars.bookmarks.visibility", "never");
EOF
firefox --no-remote --profile "$WORK/ff" "http://localhost:8765/" >/dev/null 2>&1 &
pids+=($!)
wait_until 40 xdotool search --name 'Trail Log'
sleep 6
i3c '[class="firefox"] focus'

say "click mode"
"$HOMING" click
wait_until 10 has_labels
sleep 0.6
shot -crop ${W}x${H}+0+0 "$OUT/click.png"
xdotool type --delay 120 "/save"
sleep 0.6
shot -crop ${W}x${H}+0+0 "$OUT/search.png"
xdotool key Escape
wait_until 5 mode_is idle

say "scroll mode"
"$HOMING" scroll
wait_until 5 mode_is scroll
sleep 0.5
shot -crop ${W}x${H}+0+0 "$OUT/scroll.png"
xdotool key Escape
wait_until 5 mode_is idle

say "a terminal, on workspace 2"
i3c "workspace 2"
# A made-up project, so nothing from this computer shows up.
mkdir -p "$WORK/trail-log/src" "$WORK/trail-log/docs"
for f in README.md CHANGELOG.md Cargo.toml Makefile LICENSE notes.txt src/main.rs src/routes.rs \
    src/gpx.rs src/maps.rs src/weather.rs docs/setup.md docs/export.md; do
    : >"$WORK/trail-log/$f"
done
cat >"$WORK/trail-log/notes.txt" <<'NOTES'
Ridge Loop: start early, the car park fills by nine.
Cedar Falls: the lower path floods after rain.
Fox Hollow: bring water, nothing past the second bridge.
Summit Trail: check the forecast the night before.
NOTES
xterm -fa "DejaVu Sans Mono" -fs 12 -bg "#1c1d22" -fg "#d6d8de" -title "~/trail-log" \
    -e bash -c "cd '$WORK/trail-log'; PS1='\$ '; echo '\$ ls'; ls --color=always; echo; echo '\$ cat notes.txt'; cat notes.txt; echo; echo '\$ ls src docs'; ls --color=always src docs; exec sleep 600" &
pids+=($!)
wait_until 10 xdotool search --name '^~/trail-log$'
sleep 1.5
"$HOMING" click
wait_until 10 has_labels
sleep 0.5
shot -crop ${W}x${H}+0+0 "$OUT/terminal.png"
xdotool key Escape
wait_until 5 mode_is idle

say "a dialog, on workspace 3"
i3c "workspace 3"
yad --title "Save changes?" --text "Your trip has unsaved changes." --button="Discard:1" \
    --button="Cancel:2" --button="Save:0" --width 420 >/dev/null 2>&1 &
pids+=($!)
wait_until 10 xdotool search --name '^Save changes\?$'
sleep 1.5

say "window overview"
i3c "workspace 1"
sleep 1.5
"$HOMING" windows
wait_until 5 has_labels
sleep 0.8
shot -crop ${W}x${H}+0+0 "$OUT/windows.png"
xdotool key Escape
wait_until 5 mode_is idle

say "settings"
"$HOMING" settings clicking
wait_until 10 xdotool search --name '^Homing Settings$'
sleep 1
win=$(xdotool search --name '^Homing Settings$' | head -1)
eval "$(xdotool getwindowgeometry --shell "$win")"
shot -crop "${WIDTH}x${HEIGHT}+${X}+${Y}" "$OUT/settings.png"
i3c '[title="^Homing Settings$"] kill'

say "demo"
i3c '[class="firefox"] focus'
sleep 1
ffmpeg -loglevel error -y -f x11grab -framerate 15 -video_size ${W}x${H} -i "$DISPLAY" \
    -t 12 "$WORK/demo.mp4" &
rec=$!
sleep 1
"$HOMING" click
wait_until 10 has_labels
sleep 1.2
label=$(label_for Save)
xdotool type --delay 400 "$label"
sleep 1.5
"$HOMING" scroll
wait_until 5 mode_is scroll
sleep 0.8
xdotool keydown j
sleep 1.3
xdotool keyup j
sleep 0.6
xdotool type --delay 150 gg
sleep 0.8
xdotool key Escape
wait "$rec" || true
ffmpeg -loglevel error -y -i "$WORK/demo.mp4" \
    -vf "fps=12,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128[p];[b][p]paletteuse=dither=bayer:bayer_scale=4" \
    "$OUT/demo.gif"

for f in click search scroll terminal windows settings; do magick "$OUT/$f.png" -strip "$OUT/$f.png"; done
say "done: $(cd "$OUT" && ls *.png *.gif | tr '\n' ' ')"
