#!/bin/sh
# Render assets/icon.svg (edit it in macSVG) to assets/icon.png and assets/AppIcon.icns.
# Uses only macOS built-ins: Quick Look (qlmanage) to rasterise, swift, sips, iconutil.
# Quick Look renders onto opaque white, which turned the rounded corners and the
# shadow into a white square. So the artwork is rendered twice, over white and
# over black, and scripts/matte.swift recovers the real transparency.
set -eu
cd "$(dirname "$0")/.."
SVG=assets/icon.svg
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

mkdir "$TMP/white" "$TMP/black"
cp "$SVG" "$TMP/white/icon.svg"
# Same artwork with a black backdrop as the first thing drawn.
sed 's|<g id="background">|<rect width="1024" height="1024" fill="#000"/><g id="background">|' "$SVG" > "$TMP/black/icon.svg"
grep -q 'fill="#000"/><g id="background">' "$TMP/black/icon.svg" || { echo "icon.svg has no <g id=\"background\">" >&2; exit 1; }
for v in white black; do
  qlmanage -t -s 1024 -o "$TMP/$v" "$TMP/$v/icon.svg" >/dev/null 2>&1
  [ -f "$TMP/$v/icon.svg.png" ] || { echo "Quick Look could not render $SVG" >&2; exit 1; }
done
PNG="$TMP/icon.png"
swift scripts/matte.swift "$TMP/white/icon.svg.png" "$TMP/black/icon.svg.png" "$PNG"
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
