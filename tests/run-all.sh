#!/usr/bin/env bash
# Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
# SPDX-License-Identifier: Apache-2.0
# Every test: copy safety first, then the app itself in hidden desktops, two at once.
set -uo pipefail
D="$(cd "$(dirname "$0")" && pwd)"; W="$(mktemp -d)"; trap 'rm -rf "$W"' EXIT; bad=0
cd "$D/.." && cargo build --quiet --bins --examples && cargo test --quiet --lib --test engine --test extract --test fetch --test cloud --test update || exit 1
B="$PWD/target/debug"
mkdir "$W/bin"; printf '#!/bin/sh\necho "$@" ${XDG_ACTIVATION_TOKEN:+token} > "$HOME/terminal"\n' > "$W/bin/xdg-terminal-exec"; chmod +x "$W/bin/xdg-terminal-exec"
drive() { bash "$D/run.sh" "$W/$1" "$D/drive.js" "PATH='$W/bin':\$PATH '$B/examples/drive_app' $1" > /dev/null; cp "$W/$1/applog" "$W/$1.txt"; }
mouse() {
  mkdir -p "$W/mouse/home"/{Album,Notes}; cp docs/transfers.png "$W/mouse/home/Picture.png"; echo hello > "$W/mouse/home/letter.txt"
  bash "$D/run.sh" "$W/mouse" "$D/mouse.js" "'$B/navigator'" > "$W/mouse.txt"
  grep -h 'panicked' "$W/mouse/applog" >> "$W/mouse.txt"
}
# A pretend curl offers version 99.0.0: a script that notes how it was started, then runs the real program.
update() {
  local U="$W/update" sum; mkdir -p "$U/bin" "$U/home/.local/bin"
  cp "$B/navigator" "$U/home/.local/bin/navigator"
  printf '#!/bin/sh\n[ "$1" = --version ] && { echo navigator 99.0.0; exit; }\necho "$@" > "%s/restarted"\nexec "%s/navigator" "$@"\n' "$U" "$B" > "$U/new"
  sum="$(sha256sum "$U/new" | cut -d' ' -f1)"
  printf '{"tag_name":"v99.0.0","assets":[{"name":"navigator-%s","browser_download_url":"https://github.com/ramjiyanidarshan/Navigator/releases/download/v99.0.0/new","size":%s,"digest":"sha256:%s"}]}' \
    "$(uname -m)" "$(stat -c %s "$U/new")" "$sum" > "$U/latest"
  cat > "$U/bin/curl" <<C
#!/bin/sh
case "\$*" in
  *releases/latest) cat "$U/latest"; printf '\n200' ;;
  *) while [ "\$1" != --output ]; do shift; done; cp "$U/new" "\$2" ;;
esac
C
  chmod +x "$U/bin/curl"
  bash "$D/run.sh" "$U" "$D/update-app.js" "PATH='$U/bin':\$PATH '$U/home/.local/bin/navigator'" > "$W/update.txt"
  grep -h 'panicked' "$U/applog" >> "$W/update.txt"
  [ -z "${KEEP:-}" ] || cp "$U"/out/*.png "$KEEP/"
}
[ -z "${ONLY:-}" ] || { $ONLY; cat "$W"/*.txt; exit; } # one part, such as ONLY=update
{ drive files; update; } & { drive tabs; drive archives; drive gdrive; mouse; } & wait
for part in files tabs archives gdrive mouse update; do
  echo "$part: $(grep -c ^PASS "$W/$part.txt") passed"; grep -E '^FAIL|panicked' "$W/$part.txt" && bad=1
  grep -qE '^(RESULT 0 failed|done)' "$W/$part.txt" || { echo "$part did not finish cleanly"; bad=1; }
done
exit $bad
