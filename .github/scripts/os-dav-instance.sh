#!/usr/bin/env bash
# Starts an unlocked Instance on this machine for the OS WebDAV client tests
# (#74): a drive on a local folder, its Owner signed in, served on HOST:PORT.
# Leaves the Owner's name in $work/user, an App Password for the OS's client
# in $work/app-password, and the server's pid in $work/pid.
#
#   os-dav-instance.sh ZENKUMO_BINARY WORK_DIR PORT [HOST]
#
# HOST defaults to 127.0.0.1. Any other is served over plain HTTP, for a
# client in a VM on this machine.
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

bin=$1
work=$2
port=$3
host=${4:-127.0.0.1}
[ "$host" = 127.0.0.1 ] || export ZENKUMO_ALLOW_PLAIN_HTTP=true
mkdir -p "$work"
export ZENKUMO_HOME="$work/home" ZENKUMO_PASSPHRASE=pw-for-the-ci-run

"$bin" init --replication-factor 1 >/dev/null
"$bin" account add disk local-dir --path "$work/blobs" >/dev/null
"$bin" serve --listen "$host:$port" >"$work/serve.log" 2>&1 &
echo $! >"$work/pid"
for _ in $(seq 50); do
  grep -q "Listening on" "$work/serve.log" && break
  sleep 0.2
done
grep -q "Listening on" "$work/serve.log" || { cat "$work/serve.log"; exit 1; }
token=$(make_owner "http://$host:$port" cat "$work/serve.log" | tr -d '\r')
app_password "http://$host:$port" "$token" "the OS's WebDAV client" >"$work/app-password"
echo "$OWNER" >"$work/user"

ZENKUMO_TOKEN=$token "$bin" unlock --instance "http://$host:$port"
echo "Instance unlocked on $host:$port"
