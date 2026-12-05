#!/usr/bin/env bash
# Runs the Instance image the way it is deployed, with the zenkumo binary
# on a signed-in machine, and checks what a user relies on (#45):
#
#   - init and a Storage Account in the volume, as uid 10001;
#   - it starts locked, makes its Owner with the Setup Code it logs, and
#     refuses a machine that never signed in;
#   - the Owner unlocks it, and puts and gets a file over WebDAV;
#   - an upload of several Chunks is kept in the volume while it arrives,
#     since the container's own disk is read-only;
#   - restarted, it is locked again, and still has the file once unlocked;
#   - behind a TLS reverse proxy (Caddy), remote admin and WebDAV work,
#     and the CLI refuses the proxy until it trusts its certificate;
#   - stopped, it leaves a Catalog Snapshot that restores the drive.
#
# Usage: image-test.sh IMAGE ZENKUMO_BINARY
set -euo pipefail
. "$(dirname "$(realpath "$0")")/owner.sh"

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
on_the_box() { docker run --rm -e ZENKUMO_PASSPHRASE=pw-for-the-ci-run -v "$volume:/data" "$image" "$@"; }
signed_in() {
  env -u ZENKUMO_HOME ZENKUMO_INSTANCE="$url" ZENKUMO_TOKEN="$token" ZENKUMO_PASSPHRASE=pw-for-the-ci-run \
    HOME="$(mktemp -d)" "$zenkumo" "$@"
}
dav() { curl -sS -u "$OWNER:$app" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }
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

step "init and a Storage Account, in the volume"
on_the_box init --replication-factor 1 >/dev/null
on_the_box account add disk local-dir --path /data/blobs >/dev/null

step "it starts locked, as uid 10001, makes its Owner, and refuses a stranger"
start
token=$(make_owner "$url" docker logs "$name") || fail "making the Owner"
app=$(app_password "$url" "$token" curl) || fail "making an App Password"
[ "$(docker exec "$name" id -u)" = 10001 ] || fail "not running as uid 10001"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$url/api/status")" = 401 ] || fail "a stranger was served"
[ "$(dav "$url/dav/")" = 423 ] || fail "not locked at startup"

step "the Owner unlocks it, and puts and gets a file over WebDAV"
signed_in unlock >/dev/null
[ "$(dav -T - "$url/dav/notes.txt" <<< "remember the milk")" = 201 ] || fail "PUT"
got=$(curl -sS -u "$OWNER:$app" "$url/dav/notes.txt")
[ "$got" = "remember the milk" ] || fail "GET gave: $got"
signed_in status | grep -q "Under-replicated files: 0" || fail "status"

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
signed_in unlock >/dev/null
got=$(curl -sS -u "$OWNER:$app" "$url/dav/notes.txt")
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
# Until the machine trusts Caddy's CA, it will not send its Sign-in secret there.
if said=$(url=$tls signed_in status 2>&1); then fail "the CLI trusted an unknown certificate"; fi
grep -q "a certificate this machine trusts" <<< "$said" || fail "an untrusted certificate gave: $said"
# Trusted the way the system's CA bundle is, it works through the proxy.
through_tls() { url=$tls SSL_CERT_FILE=$root signed_in "$@"; }
through_tls status | grep -q "Under-replicated files: 0" || fail "status through TLS"
through_tls account ls | grep -q "^disk" || fail "account ls through TLS"
tls_dav() { curl -sS --cacert "$root" -u "$OWNER:$app" -o "${out:-/dev/null}" -w '%{http_code}' "$@"; }
[ "$(tls_dav -T - "$tls/dav/proxied.txt" <<< "through the proxy")" = 201 ] || fail "PUT through TLS"
[ "$(tls_dav -X PROPFIND -H 'Depth: 1' "$tls/dav/")" = 207 ] || fail "PROPFIND through TLS"
# A MOVE names its Destination by the proxy's https URL, not the Instance's.
[ "$(tls_dav -X MOVE -H "Destination: $tls/dav/moved.txt" "$tls/dav/proxied.txt")" = 201 ] ||
  fail "MOVE through TLS"
got=$(curl -sS --cacert "$root" -u "$OWNER:$app" "$tls/dav/moved.txt")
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
