#!/usr/bin/env bash
# Explorer's WebDAV client against an Instance (#74), in a Windows 11 VM.
# GitHub's Windows runners are Windows Server, where the WebClient service
# needs a reboot to install, so a Linux runner boots desktop Windows under
# KVM instead (dockur/windows). The Instance runs on this machine. The VM
# runs windows-webdav-test.ps1 at the end of its setup, and hands back the
# log and exit code through the shared folder.
#
#   windows-vm-webdav-test.sh ZENKUMO_BINARY
#
# Needs docker and /dev/kvm. STORAGE (default /mnt/windows) holds the
# install, some 20 GB.
set -euo pipefail

bin=$(realpath "$1")
here=$(dirname "$(realpath "$0")")
storage=${STORAGE:-/mnt/windows}
work=$(mktemp -d)
port=7884
name=zenkumo-windows

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  sudo pkill tcpdump 2>/dev/null || true
  [ -f "$work/pid" ] && kill "$(cat "$work/pid")" 2>/dev/null || true
}
trap cleanup EXIT
step() { echo "--- $*"; }

step "an Instance on the docker bridge, where the VM reaches this machine"
bridge=$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}')
"$here/os-dav-instance.sh" "$bin" "$work" "$port" "$bridge"
# What Windows sends, to show when the test fails.
sudo tcpdump -i any -U -s 0 -w "$work/dav.pcap" "tcp port $port" 2>/dev/null &

step "the test, to run at the end of Windows setup"
mkdir -p "$work/oem" "$work/shared"
chmod 777 "$work/shared"
cp "$here/windows-webdav-test.ps1" "$work/oem/"
cat >"$work/oem/install.bat" <<EOF
@echo off
rem Straight into the shared folder, so a test that hangs still shows how far it got.
powershell -NoProfile -ExecutionPolicy Bypass -File C:\\OEM\\windows-webdav-test.ps1 -Server $bridge -Port $port -User $(cat "$work/user") -AppPassword $(cat "$work/app-password") > \\\\host.lan\\Data\\log.txt 2>&1
echo %ERRORLEVEL% > \\\\host.lan\\Data\\exit.txt
EOF
sed -i 's/$/\r/' "$work/oem/install.bat"

step "Windows 11, downloaded and installed"
sudo mkdir -p "$storage"
docker run -d --name "$name" \
  -e VERSION=11 -e RAM_SIZE=8G -e CPU_CORES=4 -e DISK_SIZE=40G \
  --device=/dev/kvm --device=/dev/net/tun --cap-add NET_ADMIN \
  -v "$storage:/storage" -v "$work/oem:/oem" -v "$work/shared:/shared" \
  --stop-timeout 120 dockurr/windows:6.06 >/dev/null

# What went on, when the test fails or hangs.
diagnose() {
  step "the Instance's messages"
  cat "$work/serve.log"
  step "the requests Windows made, and the answers"
  sudo pkill -INT tcpdump || true
  sleep 2
  methods='OPTIONS|PROPFIND|PROPPATCH|MKCOL|PUT|GET|HEAD|UNLOCK|LOCK|DELETE|MOVE|COPY'
  sudo tcpdump -r "$work/dav.pcap" -A 2>/dev/null | tr -d '\r' |
    grep -aoE "($methods) /[^ ]* HTTP/1\.1|^HTTP/1\.1 [0-9]{3}|[^A-Z]HTTP/1\.1 [0-9]{3}" |
    sed -E 's/^[^A-Z]//' | uniq | cat -v
  step "what the drive holds, as the Instance sees it"
  for dir in / /tree /tree/docs /tree/docs/deeper; do
    echo "$dir:"
    curl -s -u "$(cat "$work/user"):$(cat "$work/app-password")" -X PROPFIND -H 'Depth: 1' "http://$bridge:$port/dav$dir" |
      grep -oE '<D:href>[^<]*</D:href>' || true
  done
}

# Setup takes 20 to 40 minutes, and the job's timeout bounds it. The test
# itself takes a few; one still going after 20 has hung.
started=
until [ -f "$work/shared/exit.txt" ]; do
  if [ -z "$(docker ps -q -f name="^$name$")" ]; then
    docker logs "$name" 2>&1 | tail -40
    if [ ! -f "$work/shared/log.txt" ]; then
      echo "FAILED: the VM stopped before the test ran" >&2
      exit 1
    fi
    step "what the test in Windows said, before the VM stopped"
    tr -d '\r' <"$work/shared/log.txt"
    echo "FAILED: the VM stopped while the test ran" >&2
    diagnose
    exit 1
  fi
  if [ -z "$started" ] && [ -f "$work/shared/log.txt" ]; then
    started=$SECONDS
    step "the test is running in Windows"
  fi
  if [ -n "$started" ] && [ $((SECONDS - started)) -gt 1200 ]; then
    step "what the test in Windows said, before it hung"
    tr -d '\r' <"$work/shared/log.txt"
    echo "FAILED: the test in Windows hung" >&2
    diagnose
    exit 1
  fi
  sleep 30
done
sleep 5

step "what the test in Windows said"
tr -d '\r' <"$work/shared/log.txt"
code=$(tr -dc '0-9' <"$work/shared/exit.txt")
echo "exit code: $code"
if [ "$code" != 0 ]; then
  diagnose
  exit 1
fi
