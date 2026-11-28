#!/usr/bin/env bash
# The live Discord round trip with a binary about to be shipped (#84): a
# file of several Chunks is put, read back whole, and read back again from
# a drive restored from the channel alone. The channel is cleared before
# and after.
#
#   discord-binary-test.sh BINARY
#
# Needs ZENKUMO_DISCORD_TOKEN and ZENKUMO_DISCORD_CHANNEL.
set -euo pipefail

bin=$(realpath "$1")
: "${ZENKUMO_DISCORD_TOKEN:?}" "${ZENKUMO_DISCORD_CHANNEL:?}"
here=$(dirname "$(realpath "$0")")
work=$(mktemp -d)
clear_channel() { python3 -I "$here/discord.py" clear "$ZENKUMO_DISCORD_CHANNEL"; }
trap 'clear_channel; rm -rf "$work"' EXIT

export ZENKUMO_PASSPHRASE="discord binary test"
# Two whole 8 MiB Chunks and part of a third.
head -c $((2 * 8 * 1024 * 1024 + 1234567)) /dev/urandom >"$work/big"

clear_channel
echo "--- put and get a file of three Chunks"
export ZENKUMO_HOME="$work/home"
"$bin" init --replication-factor 1
"$bin" account add live discord --channel "$ZENKUMO_DISCORD_CHANNEL"
"$bin" put "$work/big" /big
"$bin" get /big "$work/got"
cmp "$work/big" "$work/got"

echo "--- restored from the channel alone, it reads back the same"
export ZENKUMO_HOME="$work/restored"
"$bin" restore discord --channel "$ZENKUMO_DISCORD_CHANNEL"
"$bin" ls / | grep -qw big
"$bin" get /big "$work/restored-got"
cmp "$work/big" "$work/restored-got"

echo "Discord binary test passed"
