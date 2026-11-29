#!/usr/bin/env bash
# Follows packaging/compose.yaml's own steps, with IMAGE in place of the
# published one and the zenkumo binary on the Device side:
#
#   - the first `up` makes the Virtual Drive, and the Instance logs a
#     Setup Code that signs in the first Device;
#   - the Instance runs read-only, as uid 10001, and starts locked;
#   - from the Device it unlocks, takes two folder Storage Accounts the
#     Instance keeps in its own volume, and puts and gets a file;
#   - a second `up` changes nothing, and a restart locks it again with the
#     file still there.
#
# Usage: compose-test.sh IMAGE ZENKUMO_BINARY
set -euo pipefail

image=$1
zenkumo=$(realpath "$2")
compose=$(realpath "$(dirname "$0")/../../packaging/compose.yaml")
port=${PORT:-7882}
url=http://127.0.0.1:$port
work=$(mktemp -d)
project=zenkumo-compose-test-$RANDOM

cp "$compose" "$work/compose.yaml"
cd "$work"
# Step 1 of the file's own instructions.
printf '%s' 'pw' > passphrase.txt && chmod 600 passphrase.txt

dc() { ZENKUMO_IMAGE=$image ZENKUMO_PORT=$port docker compose -p "$project" "$@"; }
cleanup() {
  dc down -v >/dev/null 2>&1 || true
  cd / && rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; dc logs >&2 || true; exit 1; }
on_a_device() {
  env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_DEVICE_TOKEN="$token" ZENKUMO_PASSPHRASE=pw \
    HOME="$(mktemp -d)" "$zenkumo" "$@"
}
dav() { curl -sS -u "desktop:$token" -o /dev/null -w '%{http_code}' "$@"; }
serving() {
  for _ in $(seq 100); do
    [ "$(dav "$url/dav/")" != 000 ] && return
    sleep 0.2
  done
  fail "the Instance did not start"
}

step "the first up sets up the drive, and the Instance logs a Setup Code"
dc up -d --quiet-pull >/dev/null 2>&1 || fail "docker compose up"
token=
serving
code=$(dc logs --no-log-prefix zenkumo | sed -n 's/.*Setup Code: //p' | tail -1)
[ -n "$code" ] || fail "no Setup Code in the Instance's log"

step "the first Device signs in with it, as the desktop app does"
token=$(curl -sS -X POST -H 'Content-Type: application/json' \
  -d "{\"code\":\"$code\",\"name\":\"desktop\"}" "$url/api/setup" |
  sed -n 's/.*"token":"\([0-9a-f]*\)".*/\1/p')
[ -n "$token" ] || fail "signing in with the Setup Code"

step "it runs read-only, as uid 10001, and starts locked"
[ "$(dc exec -T zenkumo id -u)" = 10001 ] || fail "not running as uid 10001"
container=$(dc ps -q zenkumo)
[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$container")" = true ] || fail "not read-only"
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked at startup"

step "a Device unlocks it, adds folder accounts, and puts and gets a file"
on_a_device unlock >/dev/null
# Two, for the default Replication Factor of 2.
for name in one two; do
  on_a_device account add "$name" local-dir >/dev/null || fail "adding folder account $name"
done
[ "$(dav -T - "$url/dav/notes.txt" <<< "remember the milk")" = 201 ] || fail "PUT"
got=$(curl -sS -u "desktop:$token" "$url/dav/notes.txt")
[ "$got" = "remember the milk" ] || fail "GET gave: $got"
folders=$(dc exec -T zenkumo sh -c 'ls -d /data/storage/*/ | wc -l')
[ "$folders" = 2 ] || fail "$folders account folders in the volume, not 2"

step "a second up changes nothing, and a restart locks it again"
dc up -d >/dev/null 2>&1 || fail "the second docker compose up"
dc logs --no-log-prefix setup | grep -q "already set up" || fail "setup ran again"
dc restart zenkumo >/dev/null 2>&1
serving
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked after a restart"
on_a_device unlock >/dev/null
got=$(curl -sS -u "desktop:$token" "$url/dav/notes.txt")
[ "$got" = "remember the milk" ] || fail "after a restart GET gave: $got"

echo "compose test passed"
