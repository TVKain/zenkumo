#!/bin/sh
# Installs Zenkumo on this Linux box: fetches the zenkumo binary for it
# from a GitHub Release, checks it against the Release's SHA256SUMS, and
# runs `zenkumo install`, which sets up or upgrades the service and makes
# every choice. Read it before you run it:
#
#   curl -fsSL https://github.com/TVKain/zenkumo/releases/latest/download/install.sh | sh
#
# Arguments go to `zenkumo install`, as in `sh -s -- --user`.
# ZENKUMO_VERSION=1.5.0 pins a version; the default is the latest.
set -eu

releases=https://github.com/TVKain/zenkumo/releases

fail() {
  echo "install.sh: $*" >&2
  exit 1
}

[ "$(uname -s)" = Linux ] || fail "this is for Linux; for $(uname -s), see $releases"
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) fail "there is no Zenkumo for $(uname -m), only for x86_64 and aarch64" ;;
esac
command -v curl > /dev/null || fail "it needs curl"
command -v sha256sum > /dev/null || fail "it needs sha256sum"

version=${ZENKUMO_VERSION:-}
if [ -z "$version" ]; then
  # The latest Release's page is .../releases/tag/v<version>.
  latest=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest") ||
    fail "cannot reach $releases"
  version=${latest##*/}
fi
version=${version#v}
binary=zenkumo-$version-$arch-unknown-linux-musl

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "Fetching Zenkumo $version for $arch."
curl -fsSL -o "$work/$binary" "$releases/download/v$version/$binary" ||
  fail "there is no $binary in Release $version"
curl -fsSL -o "$work/SHA256SUMS" "$releases/download/v$version/SHA256SUMS" ||
  fail "there is no SHA256SUMS in Release $version"
(cd "$work" && grep " $binary\$" SHA256SUMS | sha256sum --strict --status -c) ||
  fail "$binary doesn't match the Release's SHA256SUMS, so it was not run"
chmod +x "$work/$binary"

# Its questions go to the terminal: this script's own input is curl's.
if (: < /dev/tty) 2> /dev/null; then
  "$work/$binary" install "$@" < /dev/tty
else
  "$work/$binary" install "$@" < /dev/null
fi
