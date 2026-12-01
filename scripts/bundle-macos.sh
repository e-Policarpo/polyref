#!/bin/sh
# Build Polyref.app (release) into target/bundle.noindex/<arch>/.
# Usage: scripts/bundle-macos.sh [install-dir]   e.g. scripts/bundle-macos.sh /Applications
#
# Architecture: main builds x86_64 (runs under Rosetta on Apple Silicon); the
# arm64 branch builds native aarch64. Override with POLYREF_TARGET=<rust target>.
set -eu
cd "$(dirname "$0")/.."

TARGET=${POLYREF_TARGET:-x86_64-apple-darwin}
case "$TARGET" in
  aarch64-*) ARCH=arm64 ;;
  x86_64-*)  ARCH=x86_64 ;;
  *) echo "unsupported target $TARGET" >&2; exit 1 ;;
esac

cargo build --release --bin polyref-gui --target "$TARGET"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# ".noindex" keeps Spotlight out, and the build copy is unregistered below, so
# only the installed app shows up in Launchpad, Spotlight and "Open With".
APP=target/bundle.noindex/$ARCH/Polyref.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cp "target/$TARGET/release/polyref-gui" "$APP/Contents/MacOS/Polyref"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Polyref</string>
  <key>CFBundleDisplayName</key><string>Polyref</string>
  <key>CFBundleIdentifier</key><string>io.github.e-policarpo.polyref</string>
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
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$APP" >/dev/null 2>&1 || true
echo "built $APP ($ARCH)"
if [ $# -ge 1 ]; then
  mkdir -p "$1"
  rm -rf "$1/Polyref.app"
  cp -R "$APP" "$1/"
  echo "installed $1/Polyref.app"
fi
