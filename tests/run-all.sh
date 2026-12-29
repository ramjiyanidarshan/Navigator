#!/usr/bin/env bash
# Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
# SPDX-License-Identifier: Apache-2.0
# Every test: copy safety first, then the app itself in hidden desktops, two at once.
set -uo pipefail
D="$(cd "$(dirname "$0")" && pwd)"; W="$(mktemp -d)"; trap 'rm -rf "$W"' EXIT; bad=0
cd "$D/.." && cargo build --quiet --bins --examples && cargo test --quiet --lib --test engine || exit 1
B="$PWD/target/debug"
drive() { bash "$D/run.sh" "$W/$1" "$D/drive.js" "'$B/examples/drive_app' $1" > /dev/null; cp "$W/$1/applog" "$W/$1.txt"; }
mouse() {
  mkdir -p "$W/mouse/home"/{Album,Notes}; cp docs/transfers.png "$W/mouse/home/Picture.png"; echo hello > "$W/mouse/home/letter.txt"
  bash "$D/run.sh" "$W/mouse" "$D/mouse.js" "'$B/navigator'" > "$W/mouse.txt"
  grep -h 'panicked' "$W/mouse/applog" >> "$W/mouse.txt"
}
drive files & { drive tabs; mouse; } & wait
for part in files tabs mouse; do
  echo "$part: $(grep -c ^PASS "$W/$part.txt") passed"; grep -E '^FAIL|panicked' "$W/$part.txt" && bad=1
  grep -qE '^(RESULT 0 failed|done)' "$W/$part.txt" || { echo "$part did not finish cleanly"; bad=1; }
done
exit $bad
