#!/usr/bin/env bash
# Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
# SPDX-License-Identifier: Apache-2.0
# Builds and installs Navigator for the current user.
#   ./install.sh             build, then install or update
#   ./install.sh uninstall   remove (your files and settings are kept)
# For everyone, build it as yourself first, then install it:
#   cargo build --release && sudo PREFIX=/usr/local ./install.sh
# It does not make Navigator the default file manager.
set -euo pipefail
D="$(cd "$(dirname "$0")" && pwd)"; ID=io.github.ramjiyanidarshan.Navigator
P="${PREFIX:-$HOME/.local}"; BIN="$P/bin/navigator"
APPS="$P/share/applications"; ICONS="$P/share/icons/hicolor"
META="$P/share/metainfo/$ID.metainfo.xml"

refresh() {
  update-desktop-database -q "$APPS" 2>/dev/null || true
  touch "$ICONS" 2>/dev/null || true
}
if [ "${1:-}" = uninstall ]; then
  if [ "$(xdg-mime query default inode/directory 2>/dev/null)" = "$ID.desktop" ]; then
    echo "Navigator was your default file manager. Choose another one in your settings."
  fi
  rm -f "$BIN" "$APPS/$ID.desktop" "$ICONS/scalable/apps/$ID.svg" "$META"
  refresh; echo "Removed."; exit
fi
NEW="$D/target/release/navigator"
if [ "$(id -u)" != 0 ]; then
  command -v cargo >/dev/null && pkg-config --exists 'gtk4 >= 4.16' 'libadwaita-1 >= 1.6' gnome-desktop-4 ||
    { echo "Install the packages listed in README.md first." >&2; exit 1; }
  (cd "$D" && cargo build --release --locked)
elif [ ! -x "$NEW" ]; then
  echo "Build it first, as yourself: cargo build --release" >&2; exit 1
fi
install -Dm755 "$NEW" "$BIN"
install -Dm644 "$D/data/$ID.svg" "$ICONS/scalable/apps/$ID.svg"
install -Dm644 "$D/data/$ID.metainfo.xml" "$META"
install -d "$APPS"
# Quote the path only when it has a space: xdg-open skips launchers with a quoted program.
case "$BIN" in *" "*) RUN="\"$BIN\"" ;; *) RUN="$BIN" ;; esac
sed "s|@BIN@|$RUN|" "$D/data/$ID.desktop.in" > "$APPS/$ID.desktop"
refresh; echo "Installed. Open Navigator from your app menu."
