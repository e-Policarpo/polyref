#!/bin/sh
# Build an installer package: target/Polyref-<version>-<arch>.pkg
# It installs Polyref.app into /Applications. Same POLYREF_TARGET rules as bundle-macos.sh.
set -eu
cd "$(dirname "$0")/.."

scripts/bundle-macos.sh
TARGET=${POLYREF_TARGET:-aarch64-apple-darwin}
case "$TARGET" in aarch64-*) ARCH=arm64; HOSTS=arm64 ;; *) ARCH=x86_64; HOSTS=x86_64,arm64 ;; esac
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ID=io.github.e-policarpo.polyref
OUT=target/Polyref-$VERSION-$ARCH.pkg

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir "$WORK/root"
cp -R "target/bundle.noindex/$ARCH/Polyref.app" "$WORK/root/"

# Never relocate: otherwise Installer may "update" some other copy of the app
# with the same bundle id (e.g. a build folder) instead of /Applications.
pkgbuild --analyze --root "$WORK/root" "$WORK/components.plist" >/dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$WORK/components.plist"

pkgbuild --root "$WORK/root" --component-plist "$WORK/components.plist" \
  --identifier "$ID" --version "$VERSION" --install-location /Applications \
  "$WORK/polyref-app.pkg" >/dev/null

cat > "$WORK/distribution.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>Polyref $VERSION ($ARCH)</title>
  <options customize="never" require-scripts="false" hostArchitectures="$HOSTS"/>
  <domains enable_localSystem="true"/>
  <volume-check>
    <allowed-os-versions><os-version min="11.0"/></allowed-os-versions>
  </volume-check>
  <choices-outline>
    <line choice="default"><line choice="$ID"/></line>
  </choices-outline>
  <choice id="default"/>
  <choice id="$ID" visible="false"><pkg-ref id="$ID"/></choice>
  <pkg-ref id="$ID" version="$VERSION" onConclusion="none">polyref-app.pkg</pkg-ref>
</installer-gui-script>
XML

productbuild --distribution "$WORK/distribution.xml" --package-path "$WORK" "$OUT" >/dev/null
echo "built $OUT"
