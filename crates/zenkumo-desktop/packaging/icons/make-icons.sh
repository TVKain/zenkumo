#!/usr/bin/env bash
# Makes the app's icons from zenkumo-desktop.svg, with ImageMagick 7:
#   zenkumo-desktop.png       256 px: the X11 window icon and the AppImage's
#   zenkumo-desktop-1024.png  macOS's .icns is made from it, on a Mac
#   zenkumo-desktop.ico       16 to 256 px: the Windows .exe's icon
# Run it again whenever the SVG changes, and commit what it makes.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
svg=$here/../zenkumo-desktop.svg
render() { magick -background none -density 1200 "$svg" -resize "$1x$1" -depth 8 "PNG32:$2"; }
render 256 "$here/zenkumo-desktop.png"
render 1024 "$here/zenkumo-desktop-1024.png"
magick -background none -density 1200 "$svg" -define icon:auto-resize=256,64,48,32,24,16 "$here/zenkumo-desktop.ico"
