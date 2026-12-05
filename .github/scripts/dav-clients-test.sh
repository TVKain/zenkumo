#!/usr/bin/env bash
# Runs real WebDAV clients against the Instance image (#74):
#
#   - rclone copies a folder tree in, lists it, syncs a change and copies it
#     back out, byte-identical;
#   - an upload with chunked transfer encoding (no Content-Length) is stored
#     whole;
#   - the litmus compliance suite passes, but for the known failures listed
#     in dav-known-failures.txt, each with its reason.
#
# Usage: dav-clients-test.sh IMAGE ZENKUMO_BINARY
# Needs rclone and litmus on PATH.
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

image=$1
zenkumo=$(realpath "$2")
known=$(dirname "$(realpath "$0")")/dav-known-failures.txt
name=zenkumo-dav-test-$$
volume=$name
port=${PORT:-7881}
url=http://127.0.0.1:$port
work=$(mktemp -d)

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker volume rm "$volume" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; [ -n "$(docker ps -aq -f name="^$name$")" ] && docker logs "$name" 2>&1 | tail -40 >&2; exit 1; }
on_the_box() { docker run --rm -e ZENKUMO_PASSPHRASE=pw-for-the-ci-run -v "$volume:/data" "$image" "$@"; }

step "an unlocked Instance with its Owner signed in"
on_the_box init --replication-factor 1 >/dev/null
on_the_box account add disk local-dir --path /data/blobs >/dev/null
docker run -d --read-only --name "$name" -p "127.0.0.1:$port:7878" -v "$volume:/data" "$image" >/dev/null
for _ in $(seq 50); do
  docker logs "$name" 2>&1 | grep -q "Listening on" && break
  sleep 0.2
done
token=$(ZENKUMO_PASSPHRASE=pw-for-the-ci-run make_owner "$url" docker logs "$name") || fail "making the Owner"
app=$(app_password "$url" "$token" "WebDAV clients") || fail "making an App Password"
env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_TOKEN="$token" ZENKUMO_PASSPHRASE=pw-for-the-ci-run \
  HOME="$work" "$zenkumo" unlock >/dev/null || fail "unlock"

step "rclone copies a tree in, lists it, syncs a change and copies it out"
obscured=$(rclone obscure "$app")
export RCLONE_CONFIG_ZK_TYPE=webdav RCLONE_CONFIG_ZK_URL=$url/dav/ RCLONE_CONFIG_ZK_VENDOR=other \
  RCLONE_CONFIG_ZK_USER=$OWNER RCLONE_CONFIG_ZK_PASS=$obscured RCLONE_CONFIG=/dev/null
rc() { rclone -q "$@"; }
tree=$work/tree
mkdir -p "$tree/docs/deep/er" "$tree/empty" "$tree/photos"
echo "hello" > "$tree/hello.txt"
printf 'a name with spaces\n' > "$tree/docs/a file.txt"
printf 'ünïcödé\n' > "$tree/docs/deep/ünï.txt"
head -c 20M /dev/urandom > "$tree/photos/big.bin"
head -c 1 /dev/urandom > "$tree/docs/deep/er/one-byte"
: > "$tree/docs/zero-bytes"
rc copy --create-empty-src-dirs "$tree" zk:tree || fail "rclone copy in"
listing=$(rclone lsf -R zk:tree | sort)
expected=$(cd "$tree" && find . -mindepth 1 \( -type d -printf '%P/\n' -o -printf '%P\n' \) | sort)
[ "$listing" = "$expected" ] || fail "rclone lists: $listing"
rclone check --download zk:tree "$tree" -q || fail "rclone check after copy"

echo "changed" > "$tree/hello.txt"
rm "$tree/docs/a file.txt"
head -c 3M /dev/urandom > "$tree/photos/new.bin"
rc sync --create-empty-src-dirs "$tree" zk:tree || fail "rclone sync"
rclone check --download zk:tree "$tree" -q || fail "rclone check after sync"

out=$work/out
rc copy --create-empty-src-dirs zk:tree "$out" || fail "rclone copy out"
diff -r "$tree" "$out" || fail "copied out differs"

step "an upload with chunked transfer encoding is stored whole"
head -c 9M /dev/urandom > "$work/chunked"
code=$(curl -sS -u "$OWNER:$app" -o /dev/null -w '%{http_code}' -H 'Transfer-Encoding: chunked' \
  -T - "$url/dav/chunked.bin" < "$work/chunked")
[ "$code" = 201 ] || fail "chunked PUT gave $code"
curl -sS -u "$OWNER:$app" -o "$work/chunked.got" "$url/dav/chunked.bin"
cmp -s "$work/chunked" "$work/chunked.got" || fail "the chunked upload came back different"

step "litmus"
# litmus works in a collection of its own, which it creates.
set +e
(cd "$work" && litmus -k "$url/dav/" "$OWNER" "$app") > "$work/litmus.log" 2>&1
set -e
cat "$work/litmus.log"
# Each failing test as "suite.name", e.g. "locks.notowner_modify".
# litmus redraws each test's line with a carriage return.
failed=$(tr '\r' '\n' < "$work/litmus.log" | awk '
  /^-> running `/ {suite = $3; gsub(/[`:\x27]/, "", suite)}
  / FAIL/ && $1 ~ /^[0-9]+\.$/ {name = $2; sub(/\.+$/, "", name); print suite "." name}' | sort -u)
allowed=$(sed 's/#.*//; /^ *$/d; s/ *$//' "$known" | sort -u)
unexpected=$(comm -23 <(echo "$failed") <(echo "$allowed") | sed '/^$/d')
fixed=$(comm -13 <(echo "$failed") <(echo "$allowed") | sed '/^$/d')
[ -z "$unexpected" ] || fail "litmus failures not known: $unexpected"
[ -z "$fixed" ] || fail "known litmus failures that now pass, to take off the list: $fixed"
grep -q "^-> running \`locks" "$work/litmus.log" || fail "litmus did not run its locks suite"

echo "WebDAV clients test passed"
