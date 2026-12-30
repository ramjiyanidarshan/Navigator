#!/usr/bin/env bash
# Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
# SPDX-License-Identifier: Apache-2.0
# Builds the files of a release in dist. It installs nothing.
#   navigator_VERSION_ARCH.deb   the package for Ubuntu and Debian
#   navigator-ARCH               the program alone, which copies from install.sh download to update themselves
#   LICENSES.txt                 the licenses of everything inside
# Upload all three to a release whose tag is vVERSION. The updater looks for these exact names.
# Needs the packages in README.md, and dpkg-dev.
set -euo pipefail
cd "$(dirname "$0")"; ID=io.github.ramjiyanidarshan.Navigator
cargo build --release --locked
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"; ARCH="$(dpkg --print-architecture)"
W="$(mktemp -d)"; trap 'rm -r "$W"' EXIT
R="$W/debian/navigator"; DOC="$R/usr/share/doc/navigator"; umask 022

install -Dm755 target/release/navigator "$R/usr/bin/navigator"
install -Dm644 "data/$ID.svg" "$R/usr/share/icons/hicolor/scalable/apps/$ID.svg"
install -Dm644 "data/$ID.metainfo.xml" "$R/usr/share/metainfo/$ID.metainfo.xml"
install -d "$R/usr/share/applications" "$DOC" "$R/DEBIAN"
sed 's|@BIN@|navigator|' "data/$ID.desktop.in" > "$R/usr/share/applications/$ID.desktop"
install -m644 NOTICE "$DOC/NOTICE"

# The licenses of Navigator and of the Rust libraries built into it.
{
  echo "Navigator: Copyright 2026 Darshan Ramjiyani and Dwaidh Labs. Apache License 2.0, in full at the end."
  echo "It contains the Rust libraries below, each under its own license."
  cargo tree --locked -e normal --prefix none -f '{p}|{license}' | sed 's/ (.*)|/|/; s/ (\*)$//' | sort -u |
  while IFS='|' read -r crate license; do
    [ "${crate%% *}" = navigator ] && continue
    printf '\n==== %s (%s)\n' "$crate" "$license"
    folder="$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -mindepth 2 -maxdepth 2 -name "${crate% v*}-${crate##* v}" | head -1)"
    [ -d "$folder" ] || { echo "No source found for $crate" >&2; exit 1; }
    find "$folder" -maxdepth 1 -type f \( -iname 'LICEN[SC]E*' -o -iname 'COPYING*' -o -iname 'COPYRIGHT*' \) ! -iname '*APACHE*' | sort | xargs -r -d '\n' cat
  done
  printf '\n==== Apache License 2.0\n'; cat LICENSE
} > "$DOC/copyright"

printf 'Source: navigator\n\nPackage: navigator\nArchitecture: any\n' > "$W/debian/control"
DEPENDS="$(cd "$W" && dpkg-shlibdeps -O debian/navigator/usr/bin/navigator 2>/dev/null | sed -n 's/^shlibs:Depends=//p')"
[ -n "$DEPENDS" ] || { echo "Could not work out which packages Navigator needs." >&2; exit 1; }
cat > "$R/DEBIAN/control" <<C
Package: navigator
Version: $VERSION
Architecture: $ARCH
Maintainer: Darshan Ramjiyani <280625664+ramjiyanidarshan@users.noreply.github.com>
Installed-Size: $(du -sk "$R/usr" | cut -f1)
Depends: $DEPENDS, curl, libarchive13t64 | libarchive13, libgtk-4-1 (>= 4.16), libadwaita-1-0 (>= 1.6)
Recommends: gvfs
Suggests: gnome-sushi, rclone, fuse3
Section: utils
Priority: optional
Homepage: https://github.com/ramjiyanidarshan/Navigator
Description: light file manager with a live speed graph
 Navigator shows files as icons, as a list, or as columns side by side. It has
 tabs, search, and a live speed graph while files are copied or moved.
 .
 Files are copied under a temporary name first, so a cancelled copy never
 leaves a half-written file.
C
mkdir -p dist
dpkg-deb --root-owner-group --build "$R" "dist/navigator_${VERSION}_$ARCH.deb"
install -m755 "$R/usr/bin/navigator" "dist/navigator-$(uname -m)"
install -m644 "$DOC/copyright" dist/LICENSES.txt
