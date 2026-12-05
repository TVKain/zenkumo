#!/usr/bin/env bash
# Runs the desktop app on Linux as a screen reader user would meet it, on
# a virtual display with a window manager and the AT-SPI bus that Orca
# reads, against a real Instance. desktop-a11y.py does the reading.
#
# Usage: desktop-a11y-test.sh <desktop app> <zenkumo binary>
# Needs Xvfb, openbox, at-spi2-core, python3-pyatspi and xdotool.
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

app=$(realpath "$1")
zenkumo=$(realpath "$2")
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
export ZENKUMO_HOME=$work/home XDG_CONFIG_HOME=$work/config ZENKUMO_PASSPHRASE=a11y-check-passphrase
export ZENKUMO_DISCORD_TOKEN=unused

"$zenkumo" init --replication-factor 1 > /dev/null
mkdir "$work/disk"
"$zenkumo" account add home-disk local-dir --path "$work/disk" > /dev/null
echo "hello" > "$work/notes.txt"
"$zenkumo" put "$work/notes.txt" /notes.txt
"$zenkumo" put "$work/notes.txt" /Photos/beach.jpg
"$zenkumo" serve --listen 127.0.0.1:7979 > "$work/serve.log" 2>&1 &
pids=$!
# The Owner, signed in on this computer and on a phone.
make_owner http://127.0.0.1:7979 cat "$work/serve.log" > /dev/null
sign_in_as_owner http://127.0.0.1:7979 phone > /dev/null
# That unlocked it; restarted, it is locked, for the Unlock screen.
kill "$pids" && wait "$pids" || true
"$zenkumo" serve --listen 127.0.0.1:7979 > "$work/serve.log" 2>&1 &
pids=$!
for _ in $(seq 300); do curl -s -o /dev/null http://127.0.0.1:7979/ && break; sleep 0.1; done
curl -s -o /dev/null http://127.0.0.1:7979/ || {
  echo "the restarted Instance doesn't answer:" >&2
  cat "$work/serve.log" >&2
  exit 1
}
# For the CI log: how the restarted Instance answers a sign-in.
curl -sS -o /dev/null -w 'a sign-in on the restarted Instance: HTTP %{http_code} in %{time_total}s\n' \
  -X POST -H 'Content-Type: application/json' \
  -d "{\"user\":\"$OWNER\",\"password\":\"$OWNER_PASSWORD\",\"machine\":\"probe\"}" \
  http://127.0.0.1:7979/api/sign-in >&2 || true

Xvfb :97 -screen 0 1280x800x24 2> /dev/null &
pids="$pids $!"
export DISPLAY=:97
unset WAYLAND_DISPLAY
sleep 1
openbox > /dev/null 2>&1 &
pids="$pids $!"
# The bus a screen reader listens on, marked as having one, as Orca does.
/usr/libexec/at-spi-bus-launcher --launch-immediately &
pids="$pids $!"
trap 'kill $pids 2> /dev/null || true; cp "$work/serve.log" desktop-a11y-serve.log' EXIT
sleep 1.5
for property in IsEnabled ScreenReaderEnabled; do
  busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status "$property" b true
done

"$app" > desktop-a11y.log 2>&1 &
pids="$pids $!"
python3 "$here/desktop-a11y.py" http://127.0.0.1:7979 "$OWNER" "$OWNER_PASSWORD" "$ZENKUMO_PASSPHRASE" \
  desktop-a11y-tree.txt 2> >(grep -v "dbind-WARNING\|^$" >&2)
