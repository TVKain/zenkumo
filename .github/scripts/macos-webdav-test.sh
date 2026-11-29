#!/usr/bin/env bash
# macOS's own WebDAV client against an Instance (#74). mount_webdav is the
# filesystem Finder mounts a server with ("Connect to Server"), so this is
# what Finder sends: LOCK and UNLOCK, AppleDouble `._` files for extended
# attributes, and PUTs of whole files.
#
#   macos-webdav-test.sh ZENKUMO_BINARY
set -euo pipefail

bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
port=7883
mnt=$work/mnt

cleanup() {
  umount "$mnt" 2>/dev/null || diskutil unmount force "$mnt" >/dev/null 2>&1 || true
  [ -f "$work/pid" ] && kill "$(cat "$work/pid")" 2>/dev/null || true
}
trap cleanup EXIT
step() { echo "--- $*"; }
fail() {
  echo "FAILED: $*" >&2
  tail -40 "$work/serve.log" >&2
  log show --last 5m --predicate 'process == "webdavfs_agent"' 2>/dev/null |
    grep -vE "CoreAnalytics|libxpc|CFPrefs|cfprefs|MDSStatic|Retrieve User" | cut -c32-260 | tail -40 >&2
  exit 1
}

"$here/os-dav-instance.sh" "$bin" "$work" "$port"
user=$(cat "$work/user")
app=$(cat "$work/app-password")

# Finder hands mount_webdav the credentials on a file descriptor, as five
# fields each a big-endian 4-byte length then the bytes: user, password,
# proxy user, proxy password, server certificates (webdavfs's
# readCredentialsFromFile). Credentials in the URL are refused, and the
# keychain route drops the last character of the password (webdavfs's
# KeychainItemCopyAccountPassword).
perl -e 'print map { pack("N", length) . $_ } @ARGV' "$user" "$app" "" "" "" >"$work/credentials"
mount_drive() {
  mkdir -p "$mnt"
  mount_webdav -S -a 3 "http://127.0.0.1:$port/dav/" "$mnt" 3<"$work/credentials" || fail "mount_webdav: exit $?"
}

step "mounted as Finder mounts it"
mount_drive
ls "$mnt" >/dev/null

step "a folder tree is copied in, and reads back byte-identical"
src=$work/src
mkdir -p "$src/docs/deeper" "$src/empty"
printf 'hello finder\n' >"$src/docs/hello.txt"
printf 'ünïcødé\n' >"$src/docs/naïve café.txt"
head -c $((20 * 1024 * 1024 + 99)) /dev/urandom >"$src/docs/deeper/big.bin"
cp -R "$src/" "$mnt/tree"
diff -r "$src" "$mnt/tree" || fail "the tree does not read back the same"

step "a file with an extended attribute (Finder tags, quarantine) is stored"
printf 'tagged\n' >"$work/tagged.txt"
xattr -w com.zenkumo.test yes "$work/tagged.txt"
cp "$work/tagged.txt" "$mnt/tree/tagged.txt" || fail "copy of a file with an xattr"
cmp "$work/tagged.txt" "$mnt/tree/tagged.txt"
xattr -p com.zenkumo.test "$mnt/tree/tagged.txt" ||
  echo "note: extended attributes are not kept"

step "a file is changed in place, renamed and deleted"
printf 'appended\n' >>"$mnt/tree/docs/hello.txt"
test "$(cat "$mnt/tree/docs/hello.txt")" = "$(printf 'hello finder\nappended')" || fail "append"
mv "$mnt/tree/docs/hello.txt" "$mnt/tree/hi.txt"
test ! -e "$mnt/tree/docs/hello.txt"
rm "$mnt/tree/hi.txt"
test ! -e "$mnt/tree/hi.txt"
rm -r "$mnt/tree/empty"

step "after a fresh mount, everything is as it was left"
umount "$mnt" || fail "umount"
mount_drive
cmp "$src/docs/deeper/big.bin" "$mnt/tree/docs/deeper/big.bin"
cmp "$src/docs/naïve café.txt" "$mnt/tree/docs/naïve café.txt"
test ! -e "$mnt/tree/hi.txt"
test ! -e "$mnt/tree/empty"
echo "what macOS left on the drive:"
ls -la "$mnt/tree" "$mnt/tree/docs"

grep -i "zenkumo:" "$work/serve.log" && echo "(the Instance's messages above)"
echo "macOS WebDAV test passed"
