#!/usr/bin/env bash
# Large files and large drives (#78), timed and checked:
#
#   - a file of BIG_FILE bytes puts and gets back whole from the CLI, and
#     the put's peak memory is no more than a small file's, give or take;
#   - a drive of FILES small files, put over WebDAV, lists,
#     takes a Catalog Snapshot and restores, with every file still there.
#
# It prints each number and appends it to RESULTS (bench.json) as a line
# of JSON, and to $GITHUB_STEP_SUMMARY as a table when there is one.
#
# Usage: bench.sh ZENKUMO_BINARY
#   BIG_FILE   bytes of the large file, as head -c takes it (default 4G)
#   FILES      how many files in the large drive (default 50000)
#   RESULTS    where to write the numbers (default bench.json)
# Needs curl, rclone and GNU time (/usr/bin/time).
set -euo pipefail

zenkumo=$(realpath "$1")
big_file=${BIG_FILE:-4G}
files=${FILES:-50000}
results=$(realpath "${RESULTS:-bench.json}")
port=${PORT:-7882}
url=http://127.0.0.1:$port
work=$(mktemp -d)
instance=

cleanup() {
  [ -n "$instance" ] && kill "$instance" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; exit 1; }
: > "$results"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  printf '| Measure | Value |\n|---|---|\n' >> "$GITHUB_STEP_SUMMARY"
fi
# record NAME VALUE UNIT
record() {
  echo "$1: $2 $3"
  printf '{"name":"%s","value":%s,"unit":"%s"}\n' "$1" "$2" "$3" >> "$results"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    printf '| %s | %s %s |\n' "$1" "$2" "$3" >> "$GITHUB_STEP_SUMMARY"
  fi
}
# measured FILE COMMAND...: runs it, writing "<peak KiB> <seconds>" to FILE.
measured() {
  local out=$1
  shift
  /usr/bin/time -o "$out" -f '%M %e' "$@"
}
kib() { cut -d' ' -f1 "$1"; }
secs() { cut -d' ' -f2 "$1"; }

# Drives here use a real Passphrase cost, as a user's would.
export ZENKUMO_PASSPHRASE=pw
on() {
  local home=$1
  shift
  ZENKUMO_HOME=$home "$zenkumo" "$@"
}
new_drive() {
  on "$1" init --replication-factor 1 >/dev/null
  on "$1" account add disk local-dir --path "$1-blobs" >/dev/null
}

step "a file of $big_file puts and gets back whole, in flat memory"
home=$work/big
new_drive "$home"
head -c 64M /dev/urandom | ZENKUMO_HOME=$home measured "$work/small.time" "$zenkumo" put - /small.bin
head -c "$big_file" /dev/urandom | tee >(sha256sum | cut -d' ' -f1 > "$work/big.sum") |
  ZENKUMO_HOME=$home measured "$work/put.time" "$zenkumo" put - /big.bin
bytes=$(on "$home" ls / | awk -F'\t' '$1 == "big.bin" { print $2 }')
ZENKUMO_HOME=$home measured "$work/get.time" "$zenkumo" get /big.bin - |
  sha256sum | cut -d' ' -f1 > "$work/back.sum"
# The process substitution's sha256sum may finish after the put.
for _ in $(seq 50); do [ -s "$work/big.sum" ] && break; sleep 0.1; done
[ "$(cat "$work/back.sum")" = "$(cat "$work/big.sum")" ] || fail "the large file came back different"
mib=$((bytes / 1048576))
record "large file size" "$mib" MiB
record "large file put" "$(secs "$work/put.time")" s
record "large file get" "$(secs "$work/get.time")" s
record "put peak memory, 64 MiB file" "$(($(kib "$work/small.time") / 1024))" MiB
record "put peak memory, large file" "$(($(kib "$work/put.time") / 1024))" MiB
record "get peak memory, large file" "$(($(kib "$work/get.time") / 1024))" MiB
# Flat: a file many times bigger takes no more than a little extra.
[ "$(kib "$work/put.time")" -le $(($(kib "$work/small.time") + 32 * 1024)) ] ||
  fail "putting the large file took more memory than a small one"
rm -rf "$home" "$home-blobs"

step "a drive of $files files lists, snapshots and restores"
home=$work/many
new_drive "$home"
token=$(on "$home" device add bench | sed -n 's/^Device Token: //p')
[ -n "$token" ] || fail "no Device Token"
tree=$work/tree
# A thousand files a folder, as photos or a source tree might be.
for ((i = 0; i < files; i++)); do
  dir=$tree/folder-$((i / 1000))
  [ -d "$dir" ] || mkdir -p "$dir"
  printf 'file %d\n' "$i" > "$dir/file-$i.txt"
done
printf 'pw\n' > "$work/passphrase"
ZENKUMO_HOME=$home ZENKUMO_PASSPHRASE_FILE=$work/passphrase \
  "$zenkumo" serve --listen "127.0.0.1:$port" > "$work/serve.log" 2>&1 &
instance=$!
for _ in $(seq 100); do
  grep -q "Listening on" "$work/serve.log" && break
  sleep 0.2
done
grep -q "Listening on" "$work/serve.log" || fail "the Instance did not start"

# One curl, eight uploads at a time over kept-alive connections: rclone
# paces itself to a request every 10 ms or more, and would time itself.
printf 'user = "bench:%s"\n' "$token" > "$work/curl.auth"
for dir in "$tree"/*; do
  printf 'url = "%s/dav/%s/"\nrequest = "MKCOL"\noutput = "/dev/null"\n' "$url" "${dir##*/}"
done > "$work/mkcol.curl"
(cd "$tree" && find . -type f -printf '%P\n') | while read -r path; do
  printf 'upload-file = "%s/%s"\nurl = "%s/dav/%s"\noutput = "/dev/null"\n' "$tree" "$path" "$url" "$path"
done > "$work/put.curl"
curl -sS -K "$work/curl.auth" -K "$work/mkcol.curl" -w '%{http_code}\n' > "$work/mkcol.codes"
start=$(date +%s.%N)
curl -sS --parallel --parallel-max 8 -K "$work/curl.auth" -K "$work/put.curl" \
  -w '%{http_code}\n' > "$work/put.codes"
put_secs=$(awk -v a="$start" -v b="$(date +%s.%N)" 'BEGIN { printf "%.2f", b - a }')
[ "$(grep -cvx 201 "$work/mkcol.codes" || true)" -eq 0 ] || fail "a folder was not made"
[ "$(grep -cvx 201 "$work/put.codes" || true)" -eq 0 ] ||
  fail "$(grep -cvx 201 "$work/put.codes") uploads failed: $(sort "$work/put.codes" | uniq -c | tr '\n' ' ')"

obscured=$(rclone obscure "$token")
export RCLONE_CONFIG_ZK_TYPE=webdav RCLONE_CONFIG_ZK_URL=$url/dav/ RCLONE_CONFIG_ZK_VENDOR=other \
  RCLONE_CONFIG_ZK_USER=bench RCLONE_CONFIG_ZK_PASS=$obscured RCLONE_CONFIG=/dev/null
start=$(date +%s.%N)
listed=$(rclone lsf -R --files-only zk: | wc -l)
list_secs=$(awk -v a="$start" -v b="$(date +%s.%N)" 'BEGIN { printf "%.2f", b - a }')
[ "$listed" -eq "$files" ] || fail "WebDAV lists $listed files, not $files"
kill -TERM "$instance"
wait "$instance" || fail "the Instance did not stop cleanly"
instance=

record "files in the large drive" "$files" files
record "put over WebDAV" "$put_secs" s
record "list over WebDAV, recursively" "$list_secs" s
ZENKUMO_HOME=$home measured "$work/ls.time" "$zenkumo" ls /folder-0 > /dev/null
record "list a folder of 1000 from the CLI" "$(secs "$work/ls.time")" s
record "Catalog size" "$(($(stat -c %s "$home/catalog.db") / 1024))" KiB
touch "$work/before-snapshot"
sleep 1 # mtime granularity
ZENKUMO_HOME=$home measured "$work/snapshot.time" "$zenkumo" snapshot > /dev/null
snapshot_bytes=$(find "$home-blobs" -name 'zenkumo-snapshot-*-*' -newer "$work/before-snapshot" \
  -printf '%s\n' | awk '{ s += $1 } END { print s + 0 }')
[ "$snapshot_bytes" -gt 0 ] || fail "no Catalog Snapshot was stored"
record "Catalog Snapshot" "$(secs "$work/snapshot.time")" s
record "Catalog Snapshot size" "$((snapshot_bytes / 1024))" KiB

rm -rf "$home"
ZENKUMO_HOME=$home measured "$work/restore.time" "$zenkumo" restore local-dir --path "$home-blobs" > /dev/null
record "restore" "$(secs "$work/restore.time")" s
restored=0
for ((f = 0; f <= (files - 1) / 1000; f++)); do
  n=$(on "$home" ls "/folder-$f" | wc -l)
  restored=$((restored + n))
done
[ "$restored" -eq "$files" ] || fail "the restored drive has $restored files, not $files"
on "$home" get /folder-0/file-0.txt - | grep -qx 'file 0' || fail "a restored file reads back wrong"

echo "--- all good; numbers in $results"
