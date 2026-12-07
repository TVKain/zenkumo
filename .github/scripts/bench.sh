#!/usr/bin/env bash
# How Zenkumo holds up with large files and large drives (#78), timed and
# checked. Four scenarios, each on a fresh drive:
#
#   1. A file of BIG_FILE bytes through the CLI: put and get throughput,
#      and peak memory no more than a small file's, give or take.
#   2. The same size over WebDAV, as a signed-in machine sends it: put and get
#      throughput, time to first byte, random 1 MiB Range reads (alone, and
#      while another upload runs), the Instance's peak memory, and an
#      upload cut off halfway leaving nothing behind.
#   3. A drive of FILES small files over WebDAV: small-file round trips on
#      an empty and on a full drive, a recursive listing, a Catalog
#      Snapshot and a restore.
#   4. A drive spread over three capped Storage Accounts at a Replication
#      Factor of 2, filled with mixed-size files until it has no Room: the
#      accounts fill evenly, the Put that does not fit fails cleanly, and
#      Scrub, Repair after a Lost account, and a restore all hold.
#
# Each number is printed and appended to RESULTS (bench.json) as a line of
# JSON, and to $GITHUB_STEP_SUMMARY as a table when there is one.
#
# Usage: bench.sh ZENKUMO_BINARY
#   BIG_FILE    size of the large file, as numfmt --from=iec takes it (default 20G)
#   CONCURRENT  size of the upload Range reads compete with (default 1G)
#   RANGES      how many random Range reads (default 100)
#   FILES       how many files in the large drive (default 50000)
#   ACCOUNT_MIB the Capacity Cap of the smaller accounts in scenario 4, in
#               MiB; the third gets twice that (default 1024)
#   RESULTS     where to write the numbers (default bench.json)
#   TMPDIR      where the drives go; needs room for twice BIG_FILE
# Needs curl, rclone, GNU coreutils and GNU time (/usr/bin/time).
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

zenkumo=$(realpath "$1")
big_file=${BIG_FILE:-20G}
big_bytes=$(numfmt --from=iec "$big_file")
concurrent_bytes=$(numfmt --from=iec "${CONCURRENT:-1G}")
ranges=${RANGES:-100}
files=${FILES:-50000}
account_mib=${ACCOUNT_MIB:-1024}
results=$(realpath "${RESULTS:-bench.json}")
port=${PORT:-7882}
url=http://127.0.0.1:$port
work=$(mktemp -d)
instance=
MIB=1048576
CHUNK=$((8 * MIB))

cleanup() {
  [ -n "$instance" ] && kill "$instance" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; exit 1; }

# Each scenario's files are stored once, and deleted before the next.
need=$((big_bytes + concurrent_bytes + 1024 * MIB))
multi_need=$((6 * account_mib * MIB))
[ "$multi_need" -gt "$need" ] && need=$multi_need
avail=$(df --output=avail -B1 "$work" | tail -1)
[ "$avail" -ge "$need" ] ||
  fail "needs $(numfmt --to=iec "$need") free in $work, has $(numfmt --to=iec "$avail"); set TMPDIR"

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
# record_latency NAME FILE: the p50, p95 and p99 of FILE's seconds, in ms.
record_latency() {
  local p
  for p in 50 95 99; do
    record "$1, p$p" "$(sort -n "$2" | awk -v p=$p '{ v[NR] = $1 }
      END { i = int((NR * p + 99) / 100); printf "%.1f", v[i < 1 ? 1 : i] * 1000 }')" ms
  done
}
# mibps BYTES SECONDS
mibps() { awk -v b="$1" -v s="$2" 'BEGIN { printf "%.1f", b / 1048576 / (s > 0 ? s : 0.01) }'; }
# measured FILE COMMAND...: runs it, writing "<peak KiB> <seconds>" to FILE.
measured() {
  local out=$1
  shift
  /usr/bin/time -o "$out" -f '%M %e' "$@"
}
kib() { cut -d' ' -f1 "$1"; }
secs() { cut -d' ' -f2 "$1"; }
since() { awk -v a="$1" -v b="$(date +%s.%N)" 'BEGIN { printf "%.2f", b - a }'; }
# await FILE: a process substitution may finish after the command it fed.
await() {
  for _ in $(seq 100); do [ -s "$1" ] && return; sleep 0.1; done
  fail "$1 was never written"
}

# Drives here use a real Passphrase cost, as a user's would.
export ZENKUMO_PASSPHRASE=pw-for-the-ci-run
on() {
  local home=$1
  shift
  ZENKUMO_HOME=$home "$zenkumo" "$@"
}
new_drive() {
  on "$1" init --replication-factor 1 >/dev/null
  on "$1" account add disk local-dir --path "$1-blobs" >/dev/null
}
# serve HOME: an Instance on the drive, unlocked, with an App Password of
# its Owner for curl.
serve() {
  local home=$1 token app
  ZENKUMO_HOME=$home "$zenkumo" serve --listen "127.0.0.1:$port" > "$work/serve.log" 2>&1 &
  instance=$!
  for _ in $(seq 100); do
    grep -q "Listening on" "$work/serve.log" && break
    sleep 0.2
  done
  grep -q "Listening on" "$work/serve.log" || fail "the Instance did not start"
  # The Owner's first sign-in unlocks it, and has it unlock itself when
  # served again; it then already has its Owner.
  token=$(UNLOCK_ITSELF=true make_owner "http://127.0.0.1:$port" cat "$work/serve.log" 2>/dev/null ||
    sign_in_as_owner "http://127.0.0.1:$port" bench) || fail "signing in as the Owner"
  app=$(app_password "http://127.0.0.1:$port" "$token" bench) || fail "making an App Password"
  printf 'user = "%s:%s"\n' "$OWNER" "$app" > "$work/curl.auth"
}
unserve() {
  kill -TERM "$instance"
  wait "$instance" || fail "the Instance did not stop cleanly"
  instance=
}
instance_peak_mib() { awk '/^VmHWM/ { print int($2 / 1024) }' "/proc/$instance/status"; }
dav() { curl -sS -K "$work/curl.auth" "$@"; }
# blobs DIR: the Chunk blobs a local-dir account holds, without its Owner
# Marker and Catalog Snapshots.
blobs() { find "$1" -type f ! -name 'zenkumo-*' "${@:2}"; }

step "1. a file of $big_file through the CLI"
home=$work/big
new_drive "$home"
head -c 64M /dev/urandom | ZENKUMO_HOME=$home measured "$work/small.time" "$zenkumo" put - /small.bin
head -c "$big_bytes" /dev/urandom | tee >(sha256sum | cut -d' ' -f1 > "$work/big.sum") |
  ZENKUMO_HOME=$home measured "$work/put.time" "$zenkumo" put - /big.bin
ZENKUMO_HOME=$home measured "$work/get.time" "$zenkumo" get /big.bin - |
  sha256sum | cut -d' ' -f1 > "$work/back.sum"
await "$work/big.sum"
[ "$(cat "$work/back.sum")" = "$(cat "$work/big.sum")" ] || fail "the large file came back different"
record "large file size" "$((big_bytes / MIB))" MiB
record "CLI put, large file" "$(mibps "$big_bytes" "$(secs "$work/put.time")")" MiB/s
record "CLI get, large file" "$(mibps "$big_bytes" "$(secs "$work/get.time")")" MiB/s
record "CLI put peak memory, 64 MiB file" "$(($(kib "$work/small.time") / 1024))" MiB
record "CLI put peak memory, large file" "$(($(kib "$work/put.time") / 1024))" MiB
record "CLI get peak memory, large file" "$(($(kib "$work/get.time") / 1024))" MiB
# Flat: a file many times bigger takes no more than a little extra.
[ "$(kib "$work/put.time")" -le $(($(kib "$work/small.time") + 32 * 1024)) ] ||
  fail "putting the large file took more memory than a small one"
rm -rf "$home" "$home-blobs"

step "2. a file of $big_file over WebDAV"
home=$work/dav
new_drive "$home"
serve "$home"
head -c 64M /dev/urandom | dav -T - "$url/dav/small.bin" -o /dev/null -w '%{http_code}' |
  grep -qx 201 || fail "the small upload failed"
small_peak=$(instance_peak_mib)
# A MiB across a Chunk boundary deep in the file, kept to check a Range
# read against.
slice=$(((big_bytes * 5 / 8) / CHUNK * CHUNK - MIB / 2))
[ "$slice" -ge 0 ] || slice=0
head -c "$big_bytes" /dev/urandom |
  tee -p >(sha256sum | cut -d' ' -f1 > "$work/dav.sum") \
    >(dd of="$work/slice" bs=64K iflag=skip_bytes,count_bytes skip="$slice" count=$MIB status=none) |
  dav -T - "$url/dav/big.bin" -o /dev/null -w '%{http_code} %{time_total}\n' > "$work/put.out"
read -r code put_secs < "$work/put.out"
[ "$code" = 201 ] || fail "the large upload got $code"
put_peak=$(instance_peak_mib)
dav "$url/dav/big.bin" -o >(sha256sum | cut -d' ' -f1 > "$work/dav.back") \
  -w '%{http_code} %{time_starttransfer} %{time_total}\n' > "$work/get.out"
read -r code ttfb get_secs < "$work/get.out"
[ "$code" = 200 ] || fail "the large download got $code"
await "$work/dav.sum"
await "$work/dav.back"
[ "$(cat "$work/dav.back")" = "$(cat "$work/dav.sum")" ] || fail "the large file came back different over WebDAV"
record "WebDAV put, large file" "$(mibps "$big_bytes" "$put_secs")" MiB/s
record "WebDAV get, large file" "$(mibps "$big_bytes" "$get_secs")" MiB/s
record "WebDAV get, large file, time to first byte" "$(awk -v s="$ttfb" 'BEGIN { printf "%.1f", s * 1000 }')" ms
record "Instance peak memory, 64 MiB upload" "$small_peak" MiB
record "Instance peak memory, large upload" "$put_peak" MiB
record "Instance peak memory, large upload and download" "$(instance_peak_mib)" MiB
# The Instance buffers an upload on disk, not in memory, except the
# Chunks on their way: 64 MiB of them, each held as up to three copies
# (plain, sealed, and the request posting it) (#295).
[ "$put_peak" -le $((small_peak + 192)) ] || fail "the Instance took more memory for the large upload than a small one"

# range_reads OUT: RANGES random 1 MiB reads of the large file, one after
# another on one connection; their seconds go to OUT.
awk -v n="$ranges" -v max=$((big_bytes - MIB)) \
  'BEGIN { srand(78); for (i = 0; i < n; i++) printf "%d\n", int(rand() * max) }' > "$work/offsets"
# Each read its own range, so separated by `next`, which forgets the auth.
first=yes
while read -r at; do
  [ -n "$first" ] || echo next
  first=
  cat "$work/curl.auth"
  printf 'url = "%s/dav/big.bin"\nrange = "%d-%d"\noutput = "/dev/null"\n' "$url" "$at" $((at + MIB - 1))
  printf 'write-out = "%%{http_code} %%{size_download} %%{time_total}\\n"\n'
done < "$work/offsets" > "$work/ranges.curl"
range_reads() {
  curl -sS -K "$work/ranges.curl" > "$work/ranges.out"
  awk -v mib=$MIB '$1 != 206 || $2 != mib { bad++ } END { exit bad > 0 }' "$work/ranges.out" ||
    fail "a Range read did not get its MiB: $(awk '$1 != 206' "$work/ranges.out" | head -3)"
  awk '{ print $3 }' "$work/ranges.out" > "$1"
}
range_reads "$work/ranges.idle"
record_latency "WebDAV 1 MiB Range read" "$work/ranges.idle"
dav -r "$slice-$((slice + MIB - 1))" "$url/dav/big.bin" | cmp -s - "$work/slice" ||
  fail "a Range read across a Chunk boundary came back different"

head -c "$concurrent_bytes" /dev/urandom |
  dav -T - "$url/dav/busy.bin" -o /dev/null -w '%{http_code}' > "$work/busy.code" &
busy=$!
sleep 1
# Rounds of reads until the upload is done, so they overlap all of it.
: > "$work/ranges.busy"
while kill -0 "$busy" 2>/dev/null; do
  range_reads "$work/round"
  cat "$work/round" >> "$work/ranges.busy"
done
wait "$busy"
grep -qx 201 "$work/busy.code" || fail "the upload alongside the Range reads failed"
[ -s "$work/ranges.busy" ] || fail "the upload ended before any Range read; make CONCURRENT bigger"
record_latency "WebDAV 1 MiB Range read during a $(numfmt --to=iec "$concurrent_bytes") upload" "$work/ranges.busy"

# An upload cut off halfway: the Chunks it stored are deleted, and no file
# is left.
before=$(blobs "$home-blobs" | wc -l)
# curl itself, not the dav function: killing the subshell a function runs
# in would leave curl to finish the upload.
head -c 512M /dev/urandom |
  curl -sS -K "$work/curl.auth" --limit-rate 32M -T - "$url/dav/cut.bin" -o /dev/null &
cut=$!
sleep 3
kill "$cut"
wait "$cut" 2>/dev/null || true
for _ in $(seq 50); do
  [ "$(blobs "$home-blobs" | wc -l)" = "$before" ] && break
  sleep 0.2
done
[ "$(dav -I "$url/dav/cut.bin" -o /dev/null -w '%{http_code}')" = 404 ] || fail "a cut-off upload left a file"
[ "$(blobs "$home-blobs" | wc -l)" = "$before" ] || fail "a cut-off upload left Chunks"
unserve
rm -rf "$home" "$home-blobs"

step "3. a drive of $files files"
home=$work/many
new_drive "$home"
serve "$home"
tree=$work/tree
# A thousand files a folder, as photos or a source tree might be.
for ((i = 0; i < files; i++)); do
  dir=$tree/folder-$((i / 1000))
  [ -d "$dir" ] || mkdir -p "$dir"
  printf 'file %d\n' "$i" > "$dir/file-$i.txt"
done
head -c 4K /dev/urandom > "$work/4k"
# small_puts FOLDER OUT: 200 uploads of 4 KiB one after another; their
# seconds go to OUT.
small_puts() {
  dav -X MKCOL "$url/dav/$1" -o /dev/null
  for i in $(seq 200); do
    printf 'upload-file = "%s"\nurl = "%s/dav/%s/%d.bin"\noutput = "/dev/null"\n' "$work/4k" "$url" "$1" "$i"
  done > "$work/small.curl"
  dav -K "$work/small.curl" -w '%{http_code} %{time_total}\n' > "$work/small.out"
  awk '$1 != 201 { bad++ } END { exit bad > 0 }' "$work/small.out" || fail "a small upload failed"
  awk '{ print $2 }' "$work/small.out" > "$2"
}
small_puts empty-drive "$work/puts.empty"
record_latency "WebDAV 4 KiB put, empty drive" "$work/puts.empty"

# One curl, eight uploads at a time over kept-alive connections: rclone
# paces itself to a request every 10 ms or more, and would time itself.
for dir in "$tree"/*; do
  printf 'url = "%s/dav/%s/"\nrequest = "MKCOL"\noutput = "/dev/null"\n' "$url" "${dir##*/}"
done > "$work/mkcol.curl"
(cd "$tree" && find . -type f -printf '%P\n') | while read -r path; do
  printf 'upload-file = "%s/%s"\nurl = "%s/dav/%s"\noutput = "/dev/null"\n' "$tree" "$path" "$url" "$path"
done > "$work/put.curl"
dav -K "$work/mkcol.curl" -w '%{http_code}\n' > "$work/mkcol.codes"
start=$(date +%s.%N)
dav --parallel --parallel-max 8 -K "$work/put.curl" -w '%{http_code} %{time_total}\n' > "$work/put.out"
put_secs=$(since "$start")
[ "$(grep -cvx 201 "$work/mkcol.codes" || true)" -eq 0 ] || fail "a folder was not made"
bad=$(awk '$1 != 201' "$work/put.out" | wc -l)
[ "$bad" -eq 0 ] || fail "$bad uploads failed: $(awk '{ print $1 }' "$work/put.out" | sort | uniq -c | tr '\n' ' ')"
awk '{ print $2 }' "$work/put.out" > "$work/puts.parallel"

small_puts full-drive "$work/puts.full"
(cd "$tree" && find . -type f -printf '%P\n') | shuf -n 200 --random-source=<(yes) |
  while read -r path; do printf 'url = "%s/dav/%s"\noutput = "/dev/null"\n' "$url" "$path"; done > "$work/gets.curl"
dav -K "$work/gets.curl" -w '%{http_code} %{time_total}\n' > "$work/gets.out"
awk '$1 != 200 { bad++ } END { exit bad > 0 }' "$work/gets.out" || fail "a small download failed"
awk '{ print $2 }' "$work/gets.out" > "$work/gets.full"

obscured=$(rclone obscure "$(sed -n "s/^user = \"$OWNER:\(.*\)\"\$/\1/p" "$work/curl.auth")")
export RCLONE_CONFIG_ZK_TYPE=webdav RCLONE_CONFIG_ZK_URL=$url/dav/ RCLONE_CONFIG_ZK_VENDOR=other \
  RCLONE_CONFIG_ZK_USER=$OWNER RCLONE_CONFIG_ZK_PASS=$obscured RCLONE_CONFIG=/dev/null
start=$(date +%s.%N)
listed=$(rclone lsf -R --files-only zk: --exclude '/empty-drive/**' --exclude '/full-drive/**' | wc -l)
list_secs=$(since "$start")
[ "$listed" -eq "$files" ] || fail "WebDAV lists $listed files, not $files"
unserve

record "files in the large drive" "$files" files
record "WebDAV put, $files small files, 8 at a time" "$put_secs" s
record_latency "WebDAV small put, 8 at a time" "$work/puts.parallel"
record_latency "WebDAV 4 KiB put, drive of $files files" "$work/puts.full"
record_latency "WebDAV small get, drive of $files files" "$work/gets.full"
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
record "restore, $files files" "$(secs "$work/restore.time")" s
restored=0
for ((f = 0; f <= (files - 1) / 1000; f++)); do
  n=$(on "$home" ls "/folder-$f" | wc -l)
  restored=$((restored + n))
done
[ "$restored" -eq "$files" ] || fail "the restored drive has $restored files, not $files"
on "$home" get /folder-0/file-0.txt - | grep -qx 'file 0' || fail "a restored file reads back wrong"
rm -rf "$home" "$home-blobs" "$tree"

step "4. three capped Storage Accounts at a Replication Factor of 2, filled up"
home=$work/multi
on "$home" init --replication-factor 2 >/dev/null
for a in a:1 b:1 c:2; do
  on "$home" account add "${a%:*}" local-dir --path "$home-${a%:*}" \
    --cap "$((${a#*:} * account_mib))MiB" >/dev/null
done
max_file_mib=$((account_mib / 8 < 64 ? account_mib / 8 : 64))
[ "$max_file_mib" -ge 1 ] || max_file_mib=1
: > "$work/multi.sums"
RANDOM=78
stored=0
start=$(date +%s.%N)
for ((i = 0; ; i++)); do
  size=$(((RANDOM % max_file_mib + 1) * MIB - RANDOM))
  [ "$size" -gt 0 ] || size=1
  if head -c "$size" /dev/urandom | tee >(sha256sum | cut -d' ' -f1 > "$work/one.sum") |
    on "$home" put - "/m/$i.bin" 2> "$work/put.err"; then
    await "$work/one.sum"
    printf '%s %s\n' "$i" "$(cat "$work/one.sum")" >> "$work/multi.sums"
    stored=$((stored + size))
    rm "$work/one.sum"
  else
    break
  fi
done
fill_secs=$(since "$start")
grep -q "can take one" "$work/put.err" || fail "the Put that did not fit failed with: $(cat "$work/put.err")"
on "$home" ls /m | awk -F'\t' -v f="$i.bin" '$1 == f { found = 1 } END { exit !found }' &&
  fail "the Put that did not fit left a file"
count=$(wc -l < "$work/multi.sums")
[ "$(on "$home" ls /m | wc -l)" -eq "$count" ] || fail "the drive lists other than the $count files put"
replicas=$(on "$home" account ls | awk -F'\t' 'NR > 1 { s += $NF } END { print s }')
held=$(for a in a b c; do blobs "$home-$a"; done | wc -l)
[ "$held" -eq "$replicas" ] || fail "the accounts hold $held blobs, the Catalog $replicas Replicas"
record "files filling three capped accounts" "$count" files
record "stored before the drive had no Room" "$((stored / MIB))" MiB
record "CLI put, Replication Factor 2" "$(mibps "$stored" "$fill_secs")" MiB/s
unused=0
for a in a:1 b:1 c:2; do
  cap=$((${a#*:} * account_mib * MIB))
  used=$(blobs "$home-${a%:*}" -printf '%s\n' | awk '{ s += $1 } END { print s + 0 }')
  record "account ${a%:*} filled" "$((used * 100 / cap))" %
  unused=$((unused + cap - used))
done
# Even filling leaves each account less than a Chunk and a file's worth.
[ "$unused" -le $((3 * (9 + max_file_mib) * MIB)) ] ||
  fail "the drive turned Puts away with $((unused / MIB)) MiB of Room left"

ZENKUMO_HOME=$home measured "$work/scrub.time" "$zenkumo" scrub > "$work/scrub.out"
grep -q " 0 missing, 0 corrupt" "$work/scrub.out" || fail "Scrub found: $(cat "$work/scrub.out")"
record "Scrub, $((stored / MIB)) MiB twice over" "$(secs "$work/scrub.time")" s
on "$home" account add d local-dir --path "$home-d" >/dev/null
on "$home" account lost b --yes >/dev/null
ZENKUMO_HOME=$home measured "$work/repair.time" "$zenkumo" repair > /dev/null
on "$home" status | grep -qx "Under-replicated files: 0" || fail "files stayed Under-replicated after Repair"
record "Repair after losing an account" "$(secs "$work/repair.time")" s

rm -rf "$home" "$home-b"
ZENKUMO_HOME=$home measured "$work/restore.time" "$zenkumo" restore local-dir --path "$home-d" > /dev/null
record "restore, three accounts" "$(secs "$work/restore.time")" s
[ "$(on "$home" ls /m | wc -l)" -eq "$count" ] || fail "the restored drive lists other than $count files"
shuf -n 20 --random-source=<(yes) "$work/multi.sums" | while read -r n sum; do
  [ "$(on "$home" get "/m/$n.bin" - | sha256sum | cut -d' ' -f1)" = "$sum" ] ||
    fail "/m/$n.bin reads back different after the restore"
done

echo "--- all good; numbers in $results"
