#!/usr/bin/env bash
# `zenkumo install` (#243), on this machine's own systemd:
#
#   - an Instance of the last release, set up as its unit's comments say,
#     holding a file;
#   - `zenkumo install` upgrades it, keeping the old binary and a copy of
#     the Instance folder, and the file is still there;
#   - run again, it only reports, as `zenkumo status` does;
#   - with no service, it sets one up and gives the Setup Code, which
#     makes the Owner;
#   - `zenkumo uninstall` takes the service and binary away and keeps the
#     Instance folder, which `zenkumo install` picks up again (#245).
#
# Usage: sudo install-test.sh NEW_BINARY OLD_BINARY
# NEW_BINARY must be a later version than OLD_BINARY. Installs to
# /usr/local/bin and /var/lib/zenkumo; for a throwaway machine such as a
# CI runner.
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

[ "$(id -u)" = 0 ] || { echo "run it as root" >&2; exit 1; }
here=$(dirname "$(realpath "$0")")
new=$(realpath "$1")
old=$(realpath "$2")
home=/var/lib/zenkumo
url=http://127.0.0.1:7878
work=$(mktemp -d)
mkdir "$work/laptop"
export ZENKUMO_PASSPHRASE=pw-for-the-ci-run

cleanup() {
  systemctl stop zenkumo 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() {
  echo "FAILED: $*" >&2
  [ -f "$work/out" ] && cat "$work/out" >&2
  journalctl -u zenkumo --no-pager -n 50 >&2
  exit 1
}
signed_in() {
  env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_TOKEN="$token" HOME="$work/laptop" \
    /usr/local/bin/zenkumo "$@"
}
dav() { curl -sS -u "$OWNER:$app" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }
answers() {
  for _ in $(seq 100); do curl -s -o /dev/null "$url/" && return 0; sleep 0.2; done
  return 1
}
version_of() { "$1" --version | awk '{print $2}'; }
old_version=$(version_of "$old")
new_version=$(version_of "$new")

step "a $old_version Instance, set up as its unit's comments say, holding a file"
install -m 755 "$old" /usr/local/bin/zenkumo
install -m 644 "$here/../../packaging/zenkumo.service" /etc/systemd/system/zenkumo.service
id zenkumo >/dev/null 2>&1 || useradd --system --home-dir $home zenkumo
install -d -o zenkumo -g zenkumo -m 700 $home
runuser -u zenkumo -- env ZENKUMO_HOME=$home /usr/local/bin/zenkumo init --replication-factor 1 >/dev/null
runuser -u zenkumo -- env ZENKUMO_HOME=$home \
  /usr/local/bin/zenkumo account add disk local-dir --path $home/blobs >/dev/null
systemctl daemon-reload
since=$(date '+%Y-%m-%d %H:%M:%S')
systemctl start zenkumo
answers || fail "the $old_version Instance did not start"
token=$(make_owner "$url" journalctl -u zenkumo --since "$since" --no-pager) || fail "making the Owner"
app=$(app_password "$url" "$token" curl) || fail "making an App Password"
signed_in unlock >/dev/null
[ "$(dav -T - "$url/dav/notes.txt" <<< "buy milk")" = 201 ] || fail "PUT"

step "zenkumo install upgrades it to $new_version, keeping the old binary and a copy of the folder"
"$new" install --yes > "$work/out" 2>&1 || fail "zenkumo install"
grep -q "Upgraded from $old_version to $new_version" "$work/out" || fail "no word of the upgrade"
[ "$(version_of /usr/local/bin/zenkumo)" = "$new_version" ] || fail "the binary wasn't replaced"
[ "$(version_of "/usr/local/bin/zenkumo-$old_version")" = "$old_version" ] || fail "the old binary wasn't kept"
[ -f "$home.before-$new_version/catalog.db" ] || fail "the Instance folder wasn't copied"
curl -s "$url/api/about" | grep -q "\"version\":\"$new_version\"" || fail "$url/api/about: $(curl -s "$url/api/about")"
[ "$(systemctl show -p User --value zenkumo)" = zenkumo ] || fail "it no longer runs as zenkumo"

step "the Owner unlocks it, and the file is still there"
signed_in unlock >/dev/null
[ "$(out=$work/got dav "$url/dav/notes.txt")" = 200 ] || fail "GET"
[ "$(cat "$work/got")" = "buy milk" ] || fail "GET gave: $(cat "$work/got")"

step "run again, it only reports, as zenkumo status does"
"$new" install --yes > "$work/out" 2>&1 || fail "zenkumo install, again"
grep -q "Zenkumo $new_version is installed" "$work/out" || fail "it didn't say it is installed"
grep -q "State: unlocked" "$work/out" || fail "it didn't say it is unlocked"
[ -z "$(find /usr/local/bin -name 'zenkumo-*' ! -name "zenkumo-$old_version")" ] || fail "it kept another binary"
env -u ZENKUMO_HOME /usr/local/bin/zenkumo status > "$work/out" 2>&1 || fail "zenkumo status"
grep -q "Address: $url" "$work/out" || fail "zenkumo status didn't report the service"

step "with no service, it sets one up and gives the Setup Code, which makes the Owner"
systemctl disable --now zenkumo 2>/dev/null
rm /etc/systemd/system/zenkumo.service /usr/local/bin/zenkumo*
systemctl daemon-reload
rm -rf $home $home.before-*
"$new" install --yes > "$work/out" 2>&1 || fail "zenkumo install, fresh"
code=$(sed -n 's/^Setup Code: //p' "$work/out")
[ -n "$code" ] || fail "no Setup Code"
grep -q "Open the desktop app and sign in to $url" "$work/out" || fail "no next step"
systemctl is-enabled zenkumo >/dev/null || fail "not enabled"
systemd-analyze verify /etc/systemd/system/zenkumo.service 2> "$work/verify" || true
if grep zenkumo "$work/verify"; then fail "systemd-analyze verify warns about the unit"; fi
token=$(make_owner "$url" echo "Setup Code: $code") || fail "making the Owner with the code it gave"

step "zenkumo uninstall keeps the Instance folder, which zenkumo install picks up again"
cp /usr/local/bin/zenkumo "$work/zenkumo"
/usr/local/bin/zenkumo uninstall > "$work/out" 2>&1 || fail "zenkumo uninstall"
grep -q "kept at $home" "$work/out" || fail "it didn't say where the folder is"
[ ! -e /etc/systemd/system/zenkumo.service ] || fail "the unit is still there"
[ ! -e /usr/local/bin/zenkumo ] || fail "the binary is still there"
! systemctl is-active --quiet zenkumo || fail "still running"
[ -f $home/catalog.db ] || fail "the Instance folder is gone"
"$work/zenkumo" uninstall --purge < /dev/null > "$work/out" 2>&1 && fail "uninstall --purge with no service"
"$work/zenkumo" install --yes > "$work/out" 2>&1 || fail "zenkumo install, again"
grep -q "State: locked" "$work/out" || fail "it didn't pick up the Instance folder"

step "zenkumo uninstall --purge needs the folder's path typed"
/usr/local/bin/zenkumo uninstall --purge < /dev/null > "$work/out" 2>&1 && fail "purged with no one to confirm"
systemctl is-active --quiet zenkumo || fail "a refused purge stopped the service"

echo "install test passed"
