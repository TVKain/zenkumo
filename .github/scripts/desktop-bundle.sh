#!/usr/bin/env bash
# Packs the release build of the desktop app for one OS into dist/, and
# prints the file's name:
#   linux    zenkumo-desktop-<version>-x86_64.AppImage
#   macos    zenkumo-desktop-<version>-aarch64-apple-darwin.dmg
#   windows  zenkumo-desktop-<version>-x86_64-pc-windows-msvc.zip
# Unsigned (#136).
set -euo pipefail

os=$1
version=$2
here=$(cd "$(dirname "$0")/../.." && pwd)
desktop=$here/crates/zenkumo-desktop
packaging=$desktop/packaging
icons=$packaging/icons
bin=$desktop/target/release/zenkumo-desktop
work=$(mktemp -d)
mkdir -p "$here/dist"

case $os in
  linux)
    name=zenkumo-desktop-$version-x86_64.AppImage
    # Pinned, and checked against the digests GitHub gives for them.
    curl -fsSL -o "$work/appimagetool" \
      https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
    curl -fsSL -o "$work/runtime" \
      https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
    sha256sum --quiet -c - <<SUMS
ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  $work/appimagetool
2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $work/runtime
SUMS
    chmod +x "$work/appimagetool"
    app=$work/Zenkumo.AppDir
    mkdir -p "$app/usr/bin"
    cp "$bin" "$app/usr/bin/"
    cp "$packaging/zenkumo-desktop.desktop" "$packaging/zenkumo-desktop.svg" "$app/"
    cp "$icons/zenkumo-desktop.png" "$app/.DirIcon"
    mkdir -p "$app/usr/share/icons/hicolor/256x256/apps" "$app/usr/share/icons/hicolor/scalable/apps"
    cp "$icons/zenkumo-desktop.png" "$app/usr/share/icons/hicolor/256x256/apps/"
    cp "$packaging/zenkumo-desktop.svg" "$app/usr/share/icons/hicolor/scalable/apps/"
    cat > "$app/AppRun" <<'RUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/zenkumo-desktop" "$@"
RUN
    chmod +x "$app/AppRun"
    ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" --no-appstream \
      --runtime-file "$work/runtime" "$app" "$here/dist/$name" >&2
    ;;
  macos)
    name=zenkumo-desktop-$version-aarch64-apple-darwin.dmg
    app=$work/dmg/Zenkumo.app
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$bin" "$app/Contents/MacOS/"
    iconset=$work/AppIcon.iconset
    mkdir "$iconset"
    for px in 16 32 128 256 512; do
      sips -z $px $px "$icons/zenkumo-desktop-1024.png" --out "$iconset/icon_${px}x${px}.png" >/dev/null
      sips -z $((px * 2)) $((px * 2)) "$icons/zenkumo-desktop-1024.png" --out "$iconset/icon_${px}x${px}@2x.png" >/dev/null
    done
    iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$iconset"
    sed "s/@VERSION@/$version/g" "$packaging/Info.plist" > "$app/Contents/Info.plist"
    # Ad hoc: no identity, but a bundle Apple Silicon will run.
    codesign --force --deep --sign - "$app" >&2
    ln -s /Applications "$work/dmg/Applications"
    hdiutil create -quiet -volname Zenkumo -srcfolder "$work/dmg" -ov -format UDZO "$here/dist/$name"
    ;;
  windows)
    name=zenkumo-desktop-$version-x86_64-pc-windows-msvc.zip
    mkdir "$work/Zenkumo"
    # Its icon is in the .exe (build.rs).
    cp "$bin.exe" "$work/Zenkumo/"
    (cd "$work" && 7z a -tzip -bso0 "$here/dist/$name" Zenkumo >&2)
    ;;
  *)
    echo "usage: $0 linux|macos|windows <version>" >&2
    exit 2
    ;;
esac
echo "$name"
