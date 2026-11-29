#!/bin/sh
# Build Polyref.app (release) into target/. Usage: scripts/bundle-macos.sh [install-dir]
# With an install dir (e.g. ~/Applications), the bundle is copied there too.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --bin polyref-gui
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=target/Polyref.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp target/release/polyref-gui "$APP/Contents/MacOS/Polyref"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Polyref</string>
  <key>CFBundleDisplayName</key><string>Polyref</string>
  <key>CFBundleIdentifier</key><string>local.polyref</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>Polyref</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
echo "built $APP"
if [ $# -ge 1 ]; then
  mkdir -p "$1"
  rm -rf "$1/Polyref.app"
  cp -R "$APP" "$1/"
  echo "installed $1/Polyref.app"
fi
