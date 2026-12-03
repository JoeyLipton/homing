#!/usr/bin/env bash
# Desktop smoke test: runs Homing in a throwaway X session (Xvfb, i3 with
# i3bar, picom, a private D-Bus and accessibility bus) and checks what unit
# tests can't reach: labels on a real GTK dialog, clicking by typing a
# label, labels in a window without focus, image detection in a terminal,
# the grid, scroll mode, the window overview, the tray icon, the settings
# window and live config edits.
#
#   tests/desktop.sh [path/to/homing]
#
# Needs Xvfb, i3, picom, xterm, yad, xdotool, xwininfo, xrandr, jq, gdbus,
# dbus-run-session and at-spi2-core. Nothing outside the temporary session
# is touched.

set -euo pipefail

# Everything runs on a private session bus, and that bus must not see the
# real desktop's runtime directory or display: services it starts (like
# at-spi-bus-launcher) put their sockets there, and could replace the real
# ones. So set up a private world first, then start the bus inside it.
if [ -z "${HOMING_TEST_INNER:-}" ]; then
    WORK=$(mktemp -d)
    mkdir -p "$WORK/run" "$WORK/home"
    chmod 700 "$WORK/run"
    exec env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u AT_SPI_BUS_ADDRESS \
        XDG_RUNTIME_DIR="$WORK/run" HOME="$WORK/home" TMPDIR="$WORK" GIO_USE_VFS=local GIO_USE_VOLUME_MONITOR=unix \
        HOMING_TEST_WORK="$WORK" HOMING_TEST_INNER=1 \
        dbus-run-session -- "$0" "$@"
fi

HOMING=$(realpath "${1:-target/debug/homing}")
export HOMING
WORK=$HOMING_TEST_WORK
case "$XDG_RUNTIME_DIR" in
    "$WORK"/*) ;;
    *) echo "refusing to run outside the private runtime directory" >&2; exit 1 ;;
esac
pids=()
passed=0

cleanup() {
    local status=$?
    timeout 5 "$HOMING" quit >/dev/null 2>&1 || true
    for pid in "${pids[@]}"; do
        kill "$pid" 2>/dev/null || true
    done
    mountpoint -q "$WORK/run/doc" 2>/dev/null && fusermount3 -u "$WORK/run/doc" 2>/dev/null
    if [ "$status" -ne 0 ]; then
        echo "--- homing log"
        cat "$WORK/homing.log" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

ok() {
    passed=$((passed + 1))
    echo "ok $passed - $1"
}

fail() {
    echo "not ok - $1" >&2
    echo "--- status: $(timeout 5 "$HOMING" status --json 2>&1 || true)" >&2
    exit 1
}

# wait_for <description> <seconds> <command...>: retries until it succeeds.
wait_for() {
    local desc=$1 secs=$2
    shift 2
    local end=$((SECONDS + secs))
    until "$@" >/dev/null 2>&1; do
        [ "$SECONDS" -lt "$end" ] || fail "$desc"
        sleep 0.2
    done
    ok "$desc"
}

status() { timeout 5 "$HOMING" status --json; }
mode_is() { [ "$(status | jq -r .mode)" = "$1" ]; }
# The label Homing gave the target called $1.
label_for() { status | jq -r --arg n "$1" '.labels[] | select(.name == $n) | .label' | head -1; }
has_label_for() { [ -n "$(label_for "$1")" ]; }
# Whether window $1 (an X id) has been read ahead of time.
read_ahead() { status | jq -e --argjson w "$1" '.read_ahead | index($w)' >/dev/null; }
labels_use_only() { status | jq -e --arg c "$1" '[.labels[].label | test("^[" + $c + "]+$")] | all' >/dev/null; }
overlay_is() {
    local w
    w=$(xdotool search --name '^Homing overlay$' 2>/dev/null | head -1)
    [ -n "$w" ] && xwininfo -id "$w" | grep -q "Map State: $1"
}
i3c() { timeout 5 i3-msg -q "$@"; }
# Focuses the window with this exact title. i3 may not have its title yet
# right after it appears, so try for a few seconds.
focus_title() {
    local end=$((SECONDS + 5))
    until timeout 5 i3-msg -q "[title=\"^$1\$\"] focus" 2>/dev/null; do
        [ "$SECONDS" -lt "$end" ] || fail "couldn't focus \"$1\""
        sleep 0.2
    done
}
focused_workspace() { i3-msg -t get_workspaces | jq -r '.[] | select(.focused) | .name'; }

# ---- session ------------------------------------------------------------

exec 3>"$WORK/display"
Xvfb -displayfd 3 -screen 0 1280x800x24 +extension RANDR +extension Composite \
    >"$WORK/xvfb.log" 2>&1 &
pids+=($!)
exec 3>&-
end=$((SECONDS + 10))
until [ -s "$WORK/display" ]; do
    [ "$SECONDS" -lt "$end" ] || { echo "Xvfb didn't start" >&2; exit 1; }
    sleep 0.1
done
export DISPLAY=":$(cat "$WORK/display")"
export XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state"
export I3SOCK="$WORK/i3.sock" GSETTINGS_BACKEND=memory
export NO_AT_BRIDGE=0 GTK_USE_PORTAL=0
mkdir -p "$HOME" "$XDG_CONFIG_HOME/homing" "$XDG_STATE_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

# The accessibility bus. at-spi-bus-launcher can't always start one outside
# a full desktop session (dbus-broker needs systemd), so fall back to our own.
# It's started only now, with DISPLAY and XDG_RUNTIME_DIR pointing at the
# test session.
addr=$(gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
    --method org.a11y.Bus.GetAddress 2>/dev/null | sed -n "s/^('\(.*\)',)$/\1/p" || true)
# Only a bus inside this test session will do, and only one whose registry
# answers (with dbus-broker and no systemd, it can't start the registry).
case "$addr" in
    *"path=$WORK/"*) ;;
    *) addr="" ;;
esac
if [ -n "$addr" ] && ! timeout 5 gdbus call --address "$addr" --dest org.a11y.atspi.Registry \
    --object-path /org/a11y/atspi/accessible/root \
    --method org.freedesktop.DBus.Properties.Get org.a11y.atspi.Accessible ChildCount >/dev/null 2>&1; then
    addr=""
fi
if [ -z "$addr" ]; then
    # The registry this bus starts finds its bus through
    # AT_SPI_BUS_ADDRESS, so it has to be set before the bus starts.
    addr="unix:path=$WORK/a11y-bus"
    export AT_SPI_BUS_ADDRESS="$addr"
    dbus-daemon --config-file=/usr/share/defaults/at-spi2/accessibility.conf --address="$addr" \
        --fork --print-pid 4 4>"$WORK/a11ybus.pid" >/dev/null
    pids+=("$(cat "$WORK/a11ybus.pid")")
    wait_for "the accessibility registry answers" 10 timeout 5 gdbus call --address "$addr" \
        --dest org.a11y.atspi.Registry --object-path /org/a11y/atspi/accessible/root \
        --method org.freedesktop.DBus.Properties.Get org.a11y.atspi.Accessible ChildCount
fi
[ -n "$addr" ] || { echo "no accessibility bus" >&2; exit 1; }
ok "accessibility bus at ${addr%%,*}"

output=$(xrandr --query | awk '$2 == "connected" { print $1; exit }')
cat >"$WORK/i3.conf" <<EOF
font pango:DejaVu Sans 8
ipc-socket $I3SOCK
bar {
    tray_output $output
}
EOF
i3 -c "$WORK/i3.conf" >"$WORK/i3.log" 2>&1 &
pids+=($!)
wait_for "i3 is running" 10 i3c nop

printf 'backend = "xrender";\nvsync = false;\nshadow = false;\nfading = false;\n' \
    >"$WORK/picom.conf"
picom --config "$WORK/picom.conf" >"$WORK/picom.log" 2>&1 &
pids+=($!)

"$HOMING" daemon >"$WORK/homing.log" 2>&1 &
pids+=($!)
wait_for "homing starts" 10 mode_is idle
wait_for "the tray icon docks in i3bar" 10 bash -c '[ "$(timeout 5 "$HOMING" status --json | jq .tray)" = true ]'

# ---- click mode on a GTK dialog ----------------------------------------

# Opens the test dialog in the background and prints the pid to watch.
# The button pressed ends up in $WORK/dialog.code.
dialog() {
    rm -f "$WORK/dialog.code"
    (
        yad --title "Homing test" --text "Pick a fruit" --button="Apple:10" --button="Banana:20" \
            >/dev/null 2>&1
        echo $? >"$WORK/dialog.code"
    ) >/dev/null 2>&1 &
    echo $!
}
clicked() { cat "$WORK/dialog.code"; }
pid=$(dialog)
pids+=("$pid")
wait_for "the dialog opens" 10 xdotool search --name '^Homing test$'
focus_title "Homing test"
sleep 0.5

"$HOMING" click
wait_for "click mode labels the dialog's buttons" 10 has_label_for Banana
wait_for "the overlay is showing" 5 overlay_is IsViewable
label=$(label_for Banana)
xdotool type --delay 80 "$label"
wait_for "typing the label clicks the button" 10 test -s "$WORK/dialog.code"
[ "$(clicked)" = 20 ] || fail "the dialog says $(clicked) was clicked, not Banana (20)"
ok "it clicked Banana"
wait_for "the overlay is gone afterwards" 5 overlay_is IsUnMapped

# Escape closes click mode without clicking.
pid=$(dialog)
pids+=("$pid")
wait_for "a second dialog opens" 10 xdotool search --name '^Homing test$'
focus_title "Homing test"
sleep 0.5
"$HOMING" click
wait_for "click mode again" 10 has_label_for Apple
xdotool key Escape
wait_for "Escape leaves click mode" 5 mode_is idle
sleep 0.3
[ -s "$WORK/dialog.code" ] && fail "Escape clicked something"
ok "Escape didn't click"

# Search: / then text, Return clicks the match.
"$HOMING" click
wait_for "click mode for search" 10 has_label_for Apple
xdotool type --delay 80 "/appl"
xdotool key Return
wait_for "searching for \"appl\" and pressing Return clicks Apple" 10 test -s "$WORK/dialog.code"
[ "$(clicked)" = 10 ] || fail "search clicked $(clicked), not Apple (10)"

# ---- live config edits --------------------------------------------------

printf '[labels]\ncharacters = "qwer"\n' >"$XDG_CONFIG_HOME/homing/homing.toml"
sleep 0.5
pid=$(dialog)
pids+=("$pid")
wait_for "a third dialog opens" 10 xdotool search --name '^Homing test$'
focus_title "Homing test"
sleep 0.5
"$HOMING" click
wait_for "click mode after the config edit" 10 has_label_for Apple
wait_for "labels use the keys from the edited config" 5 labels_use_only qwer
xdotool key Escape
wait_for "back to idle" 5 mode_is idle
kill "$pid" 2>/dev/null || true
i3c '[title="^Homing test$"] kill'
wait_for "the third dialog closes" 5 bash -c '! xdotool search --name "^Homing test$"'
rm -f "$XDG_CONFIG_HOME/homing/homing.toml"

# ---- a terminal: image detection, the grid, scroll mode -----------------

xterm -fa "DejaVu Sans Mono" -fs 10 -title "Homing terminal" \
    -e bash -c 'seq 1 400; echo the quick brown fox jumps; exec sleep 600' &
pids+=($!)
wait_for "a terminal opens" 10 xdotool search --name '^Homing terminal$'
focus_title "Homing terminal"
sleep 0.8
# The terminal may not have drawn its text yet on a slow machine, so try
# again (after Escape) until there's something to find.
terminal_labels() {
    "$HOMING" click
    sleep 0.5
    [ "$(status | jq '.labels | length')" -gt 10 ] && return 0
    xdotool key Escape
    sleep 0.3
    return 1
}
wait_for "click mode finds words in a terminal by looking at it" 20 terminal_labels
xdotool key Tab
wait_for "Tab switches to the grid" 5 mode_is grid
before=$(xdotool getmouselocation | cut -d' ' -f1-2)
cell=$(status | jq -r '.labels[0].label')
xdotool type --delay 80 "$cell"
sleep 0.3
xdotool key Return
wait_for "the grid clicks the middle of a cell" 5 mode_is idle
after=$(xdotool getmouselocation | cut -d' ' -f1-2)
[ "$before" != "$after" ] || fail "the pointer didn't move"
ok "the pointer moved to the cell"

"$HOMING" scroll
wait_for "scroll mode starts" 5 mode_is scroll
xdotool key k k k
xdotool key Escape
wait_for "Escape leaves scroll mode" 5 mode_is idle

# ---- every window on screen ----------------------------------------------

# A dialog over the terminal, with the terminal focused: the dialog's
# buttons get labels too, and typing one clicks it.
pid=$(dialog)
pids+=("$pid")
wait_for "a dialog opens over the terminal" 10 xdotool search --onlyvisible --name '^Homing test$'
xid=$(xdotool search --onlyvisible --name '^Homing test$' | head -1)
focus_title "Homing terminal"
# The window you're not in is read while you work, not at the key press.
wait_for "the dialog is read ahead of time" 10 read_ahead "$xid"
"$HOMING" click
wait_for "click mode labels the dialog that doesn't have focus" 10 has_label_for Banana
xdotool type --delay 80 "$(label_for Banana)"
wait_for "typing its label clicks it" 10 test -s "$WORK/dialog.code"
[ "$(clicked)" = 20 ] || fail "the dialog says $(clicked) was clicked, not Banana (20)"
ok "it clicked Banana in the other window"

# ---- the window overview ------------------------------------------------

i3c "workspace 2"
xterm -title "Homing elsewhere" -e sleep 600 &
pids+=($!)
wait_for "a window on workspace 2" 10 xdotool search --name '^Homing elsewhere$'
i3c "workspace 1"
sleep 0.3
"$HOMING" windows
wait_for "the overview lists the window on workspace 2" 5 has_label_for "Homing elsewhere"
xdotool type "$(label_for "Homing elsewhere")"
wait_for "typing its label switches to workspace 2" 5 bash -c '[ "$(i3-msg -t get_workspaces | jq -r ".[] | select(.focused) | .name")" = 2 ]'
i3c "workspace 1"

# ---- settings and the command line --------------------------------------

"$HOMING" settings apps
wait_for "the settings window opens" 10 xdotool search --name '^Homing Settings$'
i3c '[title="^Homing Settings$"] kill'
wait_for "closing it works" 5 bash -c '! xdotool search --name "^Homing Settings$"'

"$HOMING" check >"$WORK/check.txt" 2>&1 || true
grep -q "Accessibility is on" "$WORK/check.txt" || fail "homing check: $(cat "$WORK/check.txt")"
ok "homing check sees accessibility on"

"$HOMING" quit >/dev/null
wait_for "homing quits" 5 bash -c '! timeout 2 "$HOMING" status >/dev/null'
echo "all $passed checks passed"
