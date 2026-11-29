#!/bin/sh
# Render assets/icon.svg (edit it in macSVG) to assets/icon.png and assets/AppIcon.icns.
# Uses only macOS built-ins: Quick Look (qlmanage) to rasterise, sips to resize, iconutil.
set -eu
cd "$(dirname "$0")/.."
SVG=assets/icon.svg
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

qlmanage -t -s 1024 -o "$TMP" "$SVG" >/dev/null 2>&1
PNG="$TMP/icon.svg.png"
[ -f "$PNG" ] || { echo "Quick Look could not render $SVG" >&2; exit 1; }
cp "$PNG" assets/icon.png

SET="$TMP/AppIcon.iconset"
mkdir "$SET"
for size in 16 32 128 256 512; do
  sips -z $size $size "$PNG" --out "$SET/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double "$PNG" --out "$SET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o assets/AppIcon.icns
echo "wrote assets/icon.png and assets/AppIcon.icns"
