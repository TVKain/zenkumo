#!/usr/bin/env bash
# Starts the desktop app and checks it is still running after a while. On
# Linux it gets a virtual display, and its first screen is photographed:
# the sign-in form, since nothing is remembered.
set -euo pipefail

app=$1
config=$(mktemp -d)
export XDG_CONFIG_HOME=$config

if [ "$(uname -s)" = Linux ]; then
  Xvfb :99 -screen 0 1280x800x24 &
  xvfb=$!
  trap 'kill $xvfb 2>/dev/null || true' EXIT
  export DISPLAY=:99
  unset WAYLAND_DISPLAY
  sleep 1
fi

"$app" > desktop-launch.log 2>&1 &
pid=$!
sleep 8
if ! kill -0 "$pid" 2>/dev/null; then
  echo "The app stopped within 8 seconds of starting:"
  cat desktop-launch.log
  exit 1
fi
if [ "$(uname -s)" = Linux ] && command -v import > /dev/null; then
  import -window root desktop-launch.png
fi
kill "$pid" 2>/dev/null || taskkill //F //PID "$pid" > /dev/null 2>&1 || true
echo "The app started and kept running."
