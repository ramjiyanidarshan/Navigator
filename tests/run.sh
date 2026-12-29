#!/usr/bin/env bash
# Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
# SPDX-License-Identifier: Apache-2.0
# Runs a scenario in a hidden desktop. Usage: run.sh WORKDIR scenario.js 'command to run inside'
# Nothing here touches the real session: own bus, settings, home folder and display.
T="$1"; D="$(cd "$(dirname "$0")" && pwd)"; BIN="$D/../target/debug/examples"
[ -x "$BIN/minibus" ] || { echo "Run tests/run-all.sh first: it builds the test programs." >&2; exit 1; }
mkdir -p "$T"/{run,out,home,cfg/glib-2.0/settings,cfg/gtk-4.0,data/gnome-shell/extensions/shot@test}; chmod 700 "$T/run"; rm -f "$T"/out/* "$T/run/bus"
[ -f "$T/cfg/glib-2.0/settings/keyfile" ] || cat > "$T/cfg/glib-2.0/settings/keyfile" <<'K'
[org/gnome/shell]
enabled-extensions=['shot@test']
welcome-dialog-last-shown-version='99'
[org/gnome/desktop/interface]
color-scheme='prefer-dark'
gtk-theme='Yaru-dark'
icon-theme='Yaru-dark'
accent-color='orange'
enable-animations=false
[org/gnome/desktop/wm/preferences]
button-layout='close,minimize,maximize:'
[org/gnome/desktop/background]
picture-options='none'
primary-color='#33415c'
K
echo '{"uuid":"shot@test","name":"shot","description":"test","shell-version":["51"]}' > "$T/data/gnome-shell/extensions/shot@test/metadata.json"
cat "$D/scenario-head.js" "$2" > "$T/data/gnome-shell/extensions/shot@test/extension.js"
export XDG_RUNTIME_DIR="$T/run" XDG_CONFIG_HOME="$T/cfg" XDG_DATA_HOME="$T/data" XDG_CACHE_HOME="$T/cache" HOME="$T/home" SHOT_OUT="$T/out" XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=ubuntu:GNOME GSETTINGS_BACKEND=keyfile
unset WAYLAND_DISPLAY DISPLAY
"$BIN/minibus" "$T/run/bus" > "$T/buslog" 2>&1 & B=$!
export DBUS_SESSION_BUS_ADDRESS="unix:path=$T/run/bus" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$T/run/bus"; sleep 0.7
timeout -k 3 85 gnome-shell --headless --virtual-monitor 1920x1080 --wayland-display=mactest --mode=ubuntu > "$T/log" 2>&1 & P=$!
for _ in $(seq 40); do [ -S "$T/run/mactest" ] && break; sleep 0.25; done; sleep 1.5
WAYLAND_DISPLAY=mactest GDK_BACKEND=wayland timeout 80 bash -c "$3" > "$T/applog" 2>&1 & A=$!
for _ in $(seq 320); do sleep 0.25; kill -0 $P 2>/dev/null || break; grep -qE 'SHOT (done|failed)' "$T/log" && break; done
kill $A $P $B 2>/dev/null; wait 2>/dev/null
grep -h 'SHOT ' "$T/log" | sed 's/.*SHOT //'
