#!/usr/bin/env bash
# Starts the desktop app on a virtual display, checks it is still running
# after a while, and photographs its first screen: the sign-in form, since
# nothing is remembered.
set -euo pipefail

app=$1
export XDG_CONFIG_HOME
XDG_CONFIG_HOME=$(mktemp -d)

Xvfb :99 -screen 0 1280x800x24 &
xvfb=$!
trap 'kill $xvfb 2>/dev/null || true' EXIT
export DISPLAY=:99
unset WAYLAND_DISPLAY
sleep 1

"$app" > desktop-launch.log 2>&1 &
pid=$!
sleep 8
if ! kill -0 "$pid" 2>/dev/null; then
  echo "The app stopped within 8 seconds of starting:"
  cat desktop-launch.log
  exit 1
fi
import -window root desktop-launch.png
kill "$pid"
echo "The app started and kept running; its first screen is in desktop-launch.png."
