#!/usr/bin/env bash
# The shipped systemd unit (#82), started for real on this machine:
#
#   - systemd-analyze verify finds nothing wrong with it;
#   - it starts the Instance locked, as the zenkumo user;
#   - its Owner is made with the Setup Code it logs, unlocks it, and puts
#     and gets a file over WebDAV, so the hardening leaves the Instance everything it needs;
#   - systemctl stop stores the pending Catalog Snapshot, which restores
#     the drive.
#
# Usage: sudo systemd-test.sh ZENKUMO_BINARY
# Installs the binary, the unit and a zenkumo user; for a throwaway machine
# such as a CI runner.
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

[ "$(id -u)" = 0 ] || { echo "run it as root" >&2; exit 1; }
here=$(dirname "$(realpath "$0")")
unit=$here/../../packaging/zenkumo.service
home=/var/lib/zenkumo
url=http://127.0.0.1:7878
work=$(mktemp -d)
mkdir "$work/laptop"

cleanup() {
  systemctl stop zenkumo 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; journalctl -u zenkumo --no-pager -n 50 >&2; exit 1; }
as_zenkumo() { runuser -u zenkumo -- env ZENKUMO_HOME=$home ZENKUMO_PASSPHRASE=pw-for-the-ci-run zenkumo "$@"; }
signed_in() {
  env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_TOKEN="$token" ZENKUMO_PASSPHRASE=pw-for-the-ci-run \
    HOME="$work/laptop" zenkumo "$@"
}
dav() { curl -sS -u "$OWNER:$app" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }

step "installed as the unit's comments say, systemd-analyze verify passes"
install -m 755 "$1" /usr/local/bin/zenkumo
install -m 644 "$unit" /etc/systemd/system/zenkumo.service
id zenkumo >/dev/null 2>&1 || useradd --system --home-dir $home zenkumo
install -d -o zenkumo -g zenkumo -m 700 $home
systemd-analyze verify /etc/systemd/system/zenkumo.service 2> "$work/verify" ||
  { cat "$work/verify" >&2; fail "systemd-analyze verify"; }
# It warns about other units on the machine; none may be about this one.
if grep zenkumo "$work/verify"; then fail "systemd-analyze verify warns about the unit"; fi
systemctl daemon-reload

step "it starts with no drive, as the zenkumo user, and its Owner's first sign-in creates it"
since=$(date '+%Y-%m-%d %H:%M:%S')
systemctl start zenkumo
for _ in $(seq 50); do
  journalctl -u zenkumo --since "$since" --no-pager | grep -q "Listening on" && break
  sleep 0.2
done
journalctl -u zenkumo --since "$since" --no-pager | grep -q "Listening on" || fail "the Instance did not start"
[ "$(ps -o user= -p "$(systemctl show -p MainPID --value zenkumo)")" = zenkumo ] || fail "not running as zenkumo"
token=$(ZENKUMO_PASSPHRASE=pw-for-the-ci-run make_owner "$url" journalctl -u zenkumo --since "$since" --no-pager) ||
  fail "making the Owner"
app=$(app_password "$url" "$token" curl) || fail "making an App Password"
[ -f $home/catalog.db ] || fail "the first sign-in made no drive"
# ProtectSystem=strict: the Instance may write only in its home.
# One Storage Account is enough for this check.
signed_in config replication-factor 1 >/dev/null || fail "setting the Replication Factor"
signed_in account add disk local-dir --path $home/blobs >/dev/null || fail "adding a Storage Account"

step "restarted, it is locked; the Owner unlocks it, and puts and gets a file over WebDAV"
systemctl restart zenkumo
# Waits on the port: the earlier "Listening on" is often logged in the same second.
for _ in $(seq 50); do
  [ "$(dav "$url/dav/" 2>/dev/null)" = 423 ] && break
  sleep 0.2
done
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked after a restart"
signed_in unlock >/dev/null
[ "$(dav -T - "$url/dav/notes.txt" <<< "buy milk")" = 201 ] || fail "PUT"
[ "$(out=$work/got dav "$url/dav/notes.txt")" = 200 ] || fail "GET"
[ "$(cat "$work/got")" = "buy milk" ] || fail "GET gave: $(cat "$work/got")"

step "systemctl stop stores the pending Catalog Snapshot, which restores the drive"
touch "$work/before-stop"
sleep 1 # mtime granularity
systemctl stop zenkumo
[ "$(systemctl show -p ExecMainStatus --value zenkumo)" = 0 ] || fail "it did not stop cleanly"
[ -n "$(find $home/blobs -name 'zenkumo-snapshot-*' -newer "$work/before-stop")" ] ||
  fail "no Catalog Snapshot was stored on stop"
# The Catalog is lost; only the Storage Account is left.
find $home -mindepth 1 -maxdepth 1 ! -name blobs -exec rm -rf {} +
as_zenkumo restore local-dir --path $home/blobs >/dev/null
as_zenkumo ls / | grep -q '^notes.txt' || fail "restored drive lists: $(as_zenkumo ls /)"
if journalctl -u zenkumo --since "$since" --no-pager | grep -iE "denied|not permitted|read-only file system"; then
  fail "the hardening got in the Instance's way"
fi

echo "systemd test passed"
