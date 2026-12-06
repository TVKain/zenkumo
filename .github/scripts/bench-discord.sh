#!/usr/bin/env bash
# How Zenkumo holds up on Discord Storage Accounts (#268), timed and
# checked, over WebDAV as a signed-in machine sends it. Four scenarios,
# each on a fresh drive and emptied channels:
#
#   1. A file of BIG_FILE bytes on the account: put and get throughput,
#      time to first byte and its SHA-256; a rename, a folder listing and
#      a small download while it uploads; deleting it, until the Instance
#      answers and until its Chunks are gone from the channel; the pins
#      left.
#   2. The same size at a Replication Factor of 2 over two channels: put
#      and get throughput.
#   3. A drive of FILES small files on the account: putting them one after
#      another, a listing, a Catalog Snapshot, a restore from the channel
#      alone, the pins left.
#   4. FILES small files on the account again, put eight at a time as a
#      folder copied in is: how long, and in how many messages.
#
# The account of scenarios 1 and 3 is the first channel, or with CHANNELS
# above 1 a category of that many channels the bot makes in the first
# channel's server (#288), deleted again at the end.
#
# How often Discord rate limited the Instance, and how long it waited, is
# summed from the Instance's log. Only a wrong result fails the run: a
# file that comes back different or is missing, a restore that doesn't
# bring everything back. Every timing is reported, for comparing runs.
#
# Each number is printed and appended to RESULTS (bench.json) as a line of
# JSON, and to $GITHUB_STEP_SUMMARY as a table when there is one. Both
# channels are emptied of the bot's messages at the start and at the end.
#
# Usage: bench-discord.sh ZENKUMO_BINARY
#   ZENKUMO_DISCORD_TOKEN           the bot's token
#   ZENKUMO_DISCORD_BENCH_CHANNEL   the channel of scenarios 1 and 3, and
#                                   the server of their category
#   ZENKUMO_DISCORD_BENCH_CHANNEL_2 the second channel of scenario 2
#   FAKE_DISCORD  instead, the fake-discord example of zenkumo-core: two of
#                 them stand in for the channels, and ZENKUMO_BINARY must
#                 be built with zenkumo-core/test-providers
#   BIG_FILE      size of the large file, as numfmt --from=iec takes it
#                 (default 256M)
#   FILES         how many small files (default 200)
#   CHANNELS      how many channels the account of scenarios 1 and 3 has
#                 (default 1: the first channel alone)
#   RESULTS       where to write the numbers (default bench.json)
# Needs curl, python3 and GNU coreutils.
set -euo pipefail
here=$(dirname "$(realpath "$0")")
. "$here/owner.sh"

zenkumo=$(realpath "$1")
big_file=${BIG_FILE:-256M}
big_bytes=$(numfmt --from=iec "$big_file")
files=${FILES:-200}
channels=${CHANNELS:-1}
category=zenkumo-bench
results=$(realpath "${RESULTS:-bench.json}")
port=${PORT:-7883}
url=http://127.0.0.1:$port
work=$(mktemp -d)
instance=
fakes=()
MIB=1048576

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; exit 1; }

# The channels, and the API each is reached on: a fake each, or Discord.
if [ -n "${FAKE_DISCORD:-}" ]; then
  export ZENKUMO_DISCORD_TOKEN=fake-bot-token
  channel=(4242 4242)
  api=()
  for i in 0 1; do
    "$FAKE_DISCORD" > "$work/fake-$i" &
    fakes+=($!)
    for _ in $(seq 100); do [ -s "$work/fake-$i" ] && break; sleep 0.1; done
    api+=("$(head -1 "$work/fake-$i")")
    [ -n "${api[$i]}" ] || fail "the fake Discord did not start"
  done
else
  : "${ZENKUMO_DISCORD_TOKEN:?}" "${ZENKUMO_DISCORD_BENCH_CHANNEL:?}" "${ZENKUMO_DISCORD_BENCH_CHANNEL_2:?}"
  channel=("$ZENKUMO_DISCORD_BENCH_CHANNEL" "$ZENKUMO_DISCORD_BENCH_CHANNEL_2")
  api=("" "")
fi
# discord_py N ARGS...: discord.py on channel N's API.
discord_py() {
  local n=$1
  shift
  ZENKUMO_DISCORD_API=${api[$n]} python3 -I "$here/discord.py" "$@"
}
# discord N COMMAND: discord.py's COMMAND on channel N.
discord() { discord_py "$1" "$2" "${channel[$1]}"; }
if [ "$channels" -gt 1 ]; then
  server=$(discord 0 server)
fi
# The channels of scenarios 1 and 3's account, its home first.
account_channels() {
  if [ "$channels" -gt 1 ]; then
    discord_py 0 category "$server" "$category"
  else
    echo "${channel[0]}"
  fi
}
home_channel() { account_channels | head -1; }
# on_account COMMAND: discord.py's COMMAND on each of the account's
# channels, its numbers summed.
on_account() {
  local c
  for c in $(account_channels); do
    ZENKUMO_DISCORD_API=${api[0]} python3 -I "$here/discord.py" "$1" "$c"
  done | awk '{ n += $1 } END { print n + 0 }'
}
clear_channels() {
  discord 0 clear >/dev/null && discord 1 clear >/dev/null &&
    if [ "$channels" -gt 1 ]; then discord_py 0 drop "$server" "$category" >/dev/null; fi
}

cleanup() {
  [ -n "$instance" ] && kill "$instance" 2>/dev/null || true
  clear_channels || echo "the channels were not emptied" >&2
  [ "${#fakes[@]}" -gt 0 ] && kill "${fakes[@]}" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

: > "$results"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  printf '| Measure | Value |\n|---|---|\n' >> "$GITHUB_STEP_SUMMARY"
fi
# record NAME VALUE UNIT
record() {
  echo "$1: $2 $3"
  printf '{"name":"%s","value":%s,"unit":"%s"}\n' "Discord: $1" "$2" "$3" >> "$results"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    printf '| Discord: %s | %s %s |\n' "$1" "$2" "$3" >> "$GITHUB_STEP_SUMMARY"
  fi
}
# mibps BYTES SECONDS
mibps() { awk -v b="$1" -v s="$2" 'BEGIN { printf "%.2f", b / 1048576 / (s > 0 ? s : 0.01) }'; }
ms() { awk -v s="$1" 'BEGIN { printf "%.0f", s * 1000 }'; }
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
# new_drive HOME N...: a drive at a Replication Factor of one per channel
# N, with a Storage Account on each.
# new_drive HOME account: a drive on scenarios 1 and 3's account.
new_drive() {
  local home=$1 n
  shift
  on "$home" init --replication-factor $# >/dev/null
  for n in "$@"; do
    if [ "$n" = account ] && [ "$channels" -gt 1 ]; then
      ZENKUMO_DISCORD_API=${api[0]} on "$home" account add "$category" discord \
        --server "$server" --channels "$channels" >/dev/null
    elif [ "$n" = account ]; then
      new_drive_account "$home" 0
    else
      new_drive_account "$home" "$n"
    fi
  done
}
new_drive_account() {
  ZENKUMO_DISCORD_API=${api[$2]} on "$1" account add "channel-$2" discord \
    --channel "${channel[$2]}" >/dev/null
}
# serve HOME: an Instance on the drive, unlocked, with an App Password of
# its Owner for curl. Its log is kept for its rate limits.
serve() {
  local home=$1 token app
  ZENKUMO_HOME=$home "$zenkumo" serve --listen "127.0.0.1:$port" > "$work/serve.log" 2>&1 &
  instance=$!
  for _ in $(seq 100); do
    grep -q "Listening on" "$work/serve.log" && break
    sleep 0.2
  done
  grep -q "Listening on" "$work/serve.log" || fail "the Instance did not start"
  token=$(make_owner "$url" cat "$work/serve.log" 2>/dev/null ||
    sign_in_as_owner "$url" bench) || fail "signing in as the Owner"
  app=$(app_password "$url" "$token" bench) || fail "making an App Password"
  printf 'user = "%s:%s"\n' "$OWNER" "$app" > "$work/curl.auth"
}
unserve() {
  kill -TERM "$instance"
  wait "$instance" || fail "the Instance did not stop cleanly"
  instance=
  cat "$work/serve.log" >> "$work/all-serve.log"
}
dav() { curl -sS -K "$work/curl.auth" "$@"; }
# timed CODE COMMAND...: runs a curl COMMAND made to print
# "%{http_code} %{time_total}", checks the code, and echoes the seconds.
timed() {
  local want=$1 code secs
  shift
  read -r code secs < <("$@" -o /dev/null -w '%{http_code} %{time_total}\n')
  [ "$code" = "$want" ] || fail "$* answered $code, not $want"
  echo "$secs"
}

clear_channels
record "large file size" "$((big_bytes / MIB))" MiB
record "channels" "$channels" channels

step "1. a file of $big_file on $channels channel(s)"
home=$work/big
new_drive "$home" account
serve "$home"
dav -X MKCOL "$url/dav/during" -o /dev/null
printf 'a small file\n' | dav -T - "$url/dav/during/a.txt" -o /dev/null
head -c "$big_bytes" /dev/urandom |
  tee -p >(sha256sum | cut -d' ' -f1 > "$work/big.sum") |
  dav -T - "$url/dav/big.bin" -o /dev/null -w '%{http_code} %{time_total}\n' > "$work/put.out" &
upload=$!
# Under way once its first Chunk is on the channel, beside the small file's.
for _ in $(seq 600); do
  [ "$(on_account count)" -ge 2 ] && break
  kill -0 "$upload" 2>/dev/null || break
  sleep 0.2
done
rename_secs=$(timed 201 dav -X MOVE -H "Destination: $url/dav/during/b.txt" "$url/dav/during/a.txt")
list_secs=$(timed 207 dav -X PROPFIND -H 'Depth: 1' "$url/dav/")
small_secs=$(timed 200 dav "$url/dav/during/b.txt")
kill -0 "$upload" 2>/dev/null || echo "warning: the upload ended before the rename, listing and download"
wait "$upload"
read -r code put_secs < "$work/put.out"
[ "$code" = 201 ] || fail "the large upload got $code"
dav "$url/dav/big.bin" -o >(sha256sum | cut -d' ' -f1 > "$work/big.back") \
  -w '%{http_code} %{time_starttransfer} %{time_total}\n' > "$work/get.out"
read -r code ttfb get_secs < "$work/get.out"
[ "$code" = 200 ] || fail "the large download got $code"
await "$work/big.sum"
await "$work/big.back"
[ "$(cat "$work/big.back")" = "$(cat "$work/big.sum")" ] || fail "the large file came back different"
record "WebDAV put, large file" "$(mibps "$big_bytes" "$put_secs")" MiB/s
record "WebDAV get, large file" "$(mibps "$big_bytes" "$get_secs")" MiB/s
record "WebDAV get, large file, time to first byte" "$(ms "$ttfb")" ms
record "rename during the upload" "$(ms "$rename_secs")" ms
record "folder listing during the upload" "$(ms "$list_secs")" ms
record "small download during the upload" "$(ms "$small_secs")" ms

chunks=$(on_account count)
start=$(date +%s.%N)
answer_secs=$(timed 204 dav -X DELETE "$url/dav/big.bin")
# Its Chunks are gone once only the small file's is left.
left=$chunks
for _ in $(seq 900); do
  left=$(on_account count)
  [ "$left" -le 1 ] && break
  sleep 2
done
[ "$left" -le 1 ] || fail "the large file's Chunks were still on the account after 30 minutes: $left"
gone_secs=$(since "$start")
record "Chunks of the large file" "$((chunks - 1))" messages
record "delete large file, until the Instance answers" "$(awk -v s="$answer_secs" 'BEGIN { printf "%.2f", s }')" s
record "delete large file, until its Chunks are gone" "$gone_secs" s
unserve
record "pins after a large file" "$(on_account pins)" pins
clear_channels

step "2. a file of $big_file at a Replication Factor of 2, over two channels"
home=$work/rf2
new_drive "$home" 0 1
serve "$home"
head -c "$big_bytes" /dev/urandom |
  tee -p >(sha256sum | cut -d' ' -f1 > "$work/rf2.sum") |
  dav -T - "$url/dav/big.bin" -o /dev/null -w '%{http_code} %{time_total}\n' > "$work/put.out"
read -r code put_secs < "$work/put.out"
[ "$code" = 201 ] || fail "the large upload at a Replication Factor of 2 got $code"
dav "$url/dav/big.bin" -o >(sha256sum | cut -d' ' -f1 > "$work/rf2.back") \
  -w '%{http_code} %{time_starttransfer} %{time_total}\n' > "$work/get.out"
read -r code ttfb get_secs < "$work/get.out"
[ "$code" = 200 ] || fail "the large download at a Replication Factor of 2 got $code"
await "$work/rf2.sum"
await "$work/rf2.back"
[ "$(cat "$work/rf2.back")" = "$(cat "$work/rf2.sum")" ] ||
  fail "the large file came back different at a Replication Factor of 2"
[ "$(discord 0 count)" -gt 0 ] && [ "$(discord 1 count)" -gt 0 ] ||
  fail "a channel holds none of the file's Replicas"
record "WebDAV put, large file, Replication Factor 2" "$(mibps "$big_bytes" "$put_secs")" MiB/s
record "WebDAV get, large file, Replication Factor 2" "$(mibps "$big_bytes" "$get_secs")" MiB/s
unserve
clear_channels

step "3. a drive of $files small files on $channels channel(s)"
home=$work/many
new_drive "$home" account
serve "$home"
dav -X MKCOL "$url/dav/files" -o /dev/null
for ((i = 0; i < files; i++)); do
  printf 'file %d\n' "$i" > "$work/file-$i.txt"
  printf 'upload-file = "%s"\nurl = "%s/dav/files/file-%d.txt"\noutput = "/dev/null"\n' \
    "$work/file-$i.txt" "$url" "$i"
done > "$work/put.curl"
start=$(date +%s.%N)
dav -K "$work/put.curl" -w '%{http_code}\n' > "$work/put.codes"
put_secs=$(since "$start")
bad=$(grep -cvx 201 "$work/put.codes" || true)
[ "$bad" -eq 0 ] || fail "$bad small uploads failed"
list_secs=$(timed 207 dav -X PROPFIND -H 'Depth: 1' "$url/dav/files/")
listed=$(dav -X PROPFIND -H 'Depth: 1' "$url/dav/files/" | grep -o '<D:href>[^<]*file-[0-9]*\.txt</D:href>' | wc -l)
[ "$listed" -eq "$files" ] || fail "WebDAV lists $listed files, not $files"
record "WebDAV put, $files small files, one after another" "$put_secs" s
record "WebDAV put, small file, average" "$(awk -v s="$put_secs" -v n="$files" 'BEGIN { printf "%.0f", s * 1000 / n }')" ms
record "list a folder of $files" "$(ms "$list_secs")" ms
unserve
start=$(date +%s.%N)
on "$home" snapshot >/dev/null
record "Catalog Snapshot, $files files" "$(since "$start")" s
record "pins after $files files" "$(on_account pins)" pins
restored=$work/restored
start=$(date +%s.%N)
ZENKUMO_DISCORD_API=${api[0]} on "$restored" restore discord --channel "$(home_channel)" >/dev/null
record "restore, $files files" "$(since "$start")" s
[ "$(on "$restored" ls /files | wc -l)" -eq "$files" ] || fail "the restored drive lists other than $files files"
[ "$(on "$restored" get /files/file-7.txt -)" = "file 7" ] || fail "a restored file reads back wrong"
clear_channels

step "4. $files small files on $channels channel(s), eight at a time"
home=$work/together
new_drive "$home" account
serve "$home"
dav -X MKCOL "$url/dav/files" -o /dev/null
start=$(date +%s.%N)
dav --parallel --parallel-max 8 -K "$work/put.curl" -w '%{http_code}\n' > "$work/put.codes"
put_secs=$(since "$start")
bad=$(grep -cvx 201 "$work/put.codes" || true)
[ "$bad" -eq 0 ] || fail "$bad small uploads at once failed"
[ "$(dav "$url/dav/files/file-7.txt")" = "file 7" ] || fail "a small file put at once reads back wrong"
record "WebDAV put, $files small files, eight at a time" "$put_secs" s
record "messages for $files small files, eight at a time" "$(on_account count)" messages
unserve

# Every Instance run's own count, from its log when it stopped.
read -r limited waited < <(sed -n 's/.*Discord rate limited \([0-9]*\) request(s); waited \([0-9.]*\)s.*/\1 \2/p' \
  "$work/all-serve.log" | awk '{ n += $1; s += $2 } END { printf "%d %.1f\n", n, s }')
record "rate limited (429)" "$limited" requests
record "waited for rate limits" "$waited" s
# Which limits they were, by the scope Discord gave (#297).
for scope in user shared global unstated; do
  n=$(sed -n "s/.*Discord rate limited.* $scope \([0-9]*\)[,;].*/\1/p" "$work/all-serve.log" |
    awk '{ n += $1 } END { printf "%d\n", n }')
  record "429s of scope $scope" "$n" requests
done
longest=$(sed -n 's/.*longest asked \([0-9.]*\)s.*/\1/p' "$work/all-serve.log" |
  awk 'BEGIN { m = 0 } $1 > m { m = $1 } END { printf "%.1f\n", m }')
record "longest wait a 429 asked for" "$longest" s

echo "Discord bench passed"
