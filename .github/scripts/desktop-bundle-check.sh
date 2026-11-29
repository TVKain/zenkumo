#!/usr/bin/env bash
# Unpacks a shipped desktop bundle the way a user would, checks the app in
# it is <version> and carries the app's icon, and launches it: a missing
# system library stops it.
set -euo pipefail

bundle=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2
scripts=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
icons=$scripts/../../crates/zenkumo-desktop/packaging/icons

case $bundle in
  *.AppImage)
    chmod +x "$bundle"
    # Without FUSE, as on a runner; users with libfuse2 needn't.
    export APPIMAGE_EXTRACT_AND_RUN=1
    app=$bundle
    (cd "$work" && "$bundle" --appimage-extract .DirIcon >/dev/null)
    cmp "$work/squashfs-root/.DirIcon" "$icons/zenkumo-desktop.png"
    ;;
  *.dmg)
    hdiutil attach -quiet -nobrowse -readonly -mountpoint "$work/mnt" "$bundle"
    trap 'hdiutil detach -quiet "$work/mnt" || true' EXIT
    test -L "$work/mnt/Applications"
    codesign --verify --deep "$work/mnt/Zenkumo.app"
    icon=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIconFile" "$work/mnt/Zenkumo.app/Contents/Info.plist")
    test -s "$work/mnt/Zenkumo.app/Contents/Resources/$icon.icns"
    app=$work/mnt/Zenkumo.app/Contents/MacOS/zenkumo-desktop
    ;;
  *.zip)
    (cd "$work" && 7z x -bso0 "$bundle")
    app=$work/Zenkumo/zenkumo-desktop.exe
    python "$scripts/exe-has-icon.py" "$app" "$icons/zenkumo-desktop.ico"
    ;;
  *)
    echo "Not a desktop bundle: $bundle" >&2
    exit 2
    ;;
esac

said=$("$app" --version)
if [ "$said" != "zenkumo-desktop $version" ]; then
  echo "The bundle says '$said', not zenkumo-desktop $version" >&2
  exit 1
fi
"$scripts/desktop-launch-test.sh" "$app"
