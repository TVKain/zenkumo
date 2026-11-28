#!/usr/bin/env bash
# Runs the Instance image the way it is deployed, with the zenkumo binary
# on the Device side, and checks what a user relies on (#45):
#
#   - init, a Storage Account and a Device, in the volume, as uid 10001;
#   - it starts locked, and refuses an unknown Device;
#   - a Device unlocks it, and puts and gets a file over WebDAV;
#   - an upload of several Chunks is kept in the volume while it arrives,
#     since the container's own disk is read-only;
#   - restarted, it is locked again, and still has the file once unlocked;
#   - behind a TLS reverse proxy (Caddy), remote admin and WebDAV work,
#     and a Device refuses the proxy until it trusts its certificate;
#   - stopped, it leaves a Catalog Snapshot that restores the drive.
#
# Usage: image-test.sh IMAGE ZENKUMO_BINARY
set -euo pipefail

image=$1
zenkumo=$(realpath "$2")
name=zenkumo-image-test-$$
volume=$name
port=${PORT:-7880}
tls_port=${TLS_PORT:-7881}
url=http://127.0.0.1:$port
caddy=caddy:2.10.2
work=$(mktemp -d)

cleanup() {
  docker rm -f "$name" "$name-caddy" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  docker volume rm "$volume" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

step() { echo "--- $*"; }
fail() { echo "FAILED: $*" >&2; [ -n "$(docker ps -aq -f name="^$name$")" ] && docker logs "$name" >&2; exit 1; }
on_the_box() { docker run --rm -e ZENKUMO_PASSPHRASE=pw -v "$volume:/data" "$image" "$@"; }
on_a_device() {
  env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_DEVICE_TOKEN="$token" ZENKUMO_PASSPHRASE=pw \
    HOME="$(mktemp -d)" "$zenkumo" "$@"
}
dav() { curl -sS -u "laptop:$token" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }
start() {
  # Read-only, so the Instance writes nothing outside the volume.
  docker run -d --read-only --name "$name" --network "$name" --network-alias zenkumo \
    -p "127.0.0.1:$port:7878" -v "$volume:/data" "$image" >/dev/null
  for _ in $(seq 50); do
    docker logs "$name" 2>&1 | grep -q "Listening on" && return
    sleep 0.2
  done
  fail "the Instance did not start"
}

docker network create "$name" >/dev/null

step "init, a Storage Account and a Device, in the volume"
on_the_box init --replication-factor 1 >/dev/null
on_the_box account add disk local-dir --path /data/blobs >/dev/null
token=$(on_the_box device add laptop | sed -n 's/^Device Token: //p')
[ -n "$token" ] || fail "no Device Token"

step "it starts locked, as uid 10001, and refuses an unknown Device"
start
[ "$(docker exec "$name" id -u)" = 10001 ] || fail "not running as uid 10001"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$url/api/status")" = 401 ] || fail "an unknown Device was served"
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked at startup"

step "a Device unlocks it, and puts and gets a file over WebDAV"
on_a_device unlock >/dev/null
[ "$(dav -T - "$url/dav/notes.txt" <<< "remember the milk")" = 201 ] || fail "PUT"
got=$(curl -sS -u "laptop:$token" "$url/dav/notes.txt")
[ "$got" = "remember the milk" ] || fail "GET gave: $got"
on_a_device status | grep -q "Under-replicated files: 0" || fail "status"

step "an upload of several Chunks is kept in the volume while it arrives"
big=$(mktemp)
head -c 25M /dev/urandom > "$big"
[ "$(dav -T "$big" "$url/dav/big.bin")" = 201 ] || fail "PUT of several Chunks"
[ "$(out=$big.got dav "$url/dav/big.bin")" = 200 ] || fail "GET of several Chunks"
cmp -s "$big" "$big.got" || fail "GET of several Chunks gave other bytes"
rm "$big" "$big.got"

step "restarted, it is locked again, and still has the file once unlocked"
docker restart "$name" >/dev/null
for _ in $(seq 50); do [ "$(dav "$url/dav/")" != 000 ] && break; sleep 0.2; done
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked after a restart"
on_a_device unlock >/dev/null
got=$(curl -sS -u "laptop:$token" "$url/dav/notes.txt")
[ "$got" = "remember the milk" ] || fail "after a restart GET gave: $got"

step "behind a TLS reverse proxy, remote admin and WebDAV work"
# As a home server might run it: Caddy, with a certificate from its own CA.
docker run -d --name "$name-caddy" --network "$name" -p "127.0.0.1:$tls_port:443" "$caddy" \
  caddy reverse-proxy --from localhost --to zenkumo:7878 --internal-certs >/dev/null
root=$work/caddy-root.crt
for _ in $(seq 100); do
  docker cp "$name-caddy:/data/caddy/pki/authorities/local/root.crt" "$root" >/dev/null 2>&1 &&
    curl -s -o /dev/null --cacert "$root" "https://localhost:$tls_port/" && break
  sleep 0.2
done
curl -s -o /dev/null --cacert "$root" "https://localhost:$tls_port/" || fail "Caddy did not start"
tls=https://localhost:$tls_port
# Until the Device trusts Caddy's CA, it will not send its Device Token there.
if said=$(url=$tls on_a_device status 2>&1); then fail "a Device trusted an unknown certificate"; fi
grep -q "a certificate this Device trusts" <<< "$said" || fail "an untrusted certificate gave: $said"
# Trusted the way the system's CA bundle is, it works through the proxy.
through_tls() { url=$tls SSL_CERT_FILE=$root on_a_device "$@"; }
through_tls status | grep -q "Under-replicated files: 0" || fail "status through TLS"
through_tls account ls | grep -q "^disk" || fail "account ls through TLS"
tls_dav() { curl -sS --cacert "$root" -u "laptop:$token" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }
[ "$(tls_dav -T - "$tls/dav/proxied.txt" <<< "through the proxy")" = 201 ] || fail "PUT through TLS"
[ "$(tls_dav -X PROPFIND -H 'Depth: 1' "$tls/dav/")" = 207 ] || fail "PROPFIND through TLS"
# A MOVE names its Destination by the proxy's https URL, not the Instance's.
[ "$(tls_dav -X MOVE -H "Destination: $tls/dav/moved.txt" "$tls/dav/proxied.txt")" = 201 ] ||
  fail "MOVE through TLS"
got=$(curl -sS --cacert "$root" -u "laptop:$token" "$tls/dav/moved.txt")
[ "$got" = "through the proxy" ] || fail "GET through TLS gave: $got"
docker rm -f "$name-caddy" >/dev/null

step "stopped, it leaves a Catalog Snapshot that restores the drive"
[ "$(dav -T - "$url/dav/later.txt" <<< "and the eggs")" = 201 ] || fail "PUT"
docker stop "$name" >/dev/null
[ "$(docker inspect -f '{{.State.ExitCode}}' "$name")" = 0 ] || fail "it did not stop cleanly"
docker rm "$name" >/dev/null
# The Catalog is lost; only the Storage Account is left.
docker run --rm -v "$volume:/data" --entrypoint sh "$image" \
  -c 'find /data -mindepth 1 -maxdepth 1 ! -name blobs -exec rm -rf {} +'
on_the_box restore local-dir --path /data/blobs >/dev/null
listing=$(on_the_box ls /)
for file in later.txt notes.txt; do
  grep -q "^$file" <<< "$listing" || fail "restored drive lists: $listing"
done

echo "image test passed"
