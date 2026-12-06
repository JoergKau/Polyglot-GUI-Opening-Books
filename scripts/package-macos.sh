#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026 Polyglot Studio contributors
#
# Build a self-contained macOS .app bundle and compressed release archives.
# No source tree is needed by the end user: the binary embeds its fonts and
# assets, and the bundle includes the license/credits files.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "error: could not read version from Cargo.toml" >&2
  exit 1
fi

ARCH="$(uname -m)"
if [[ "${UNIVERSAL:-0}" == "1" ]]; then
  ARCH="universal"
fi
APP_NAME="Polyglot Studio"
BUNDLE_ID="org.polyglotstudio.app"
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"
STAGE="$DIST/stage"
ICON_PNG="$DIST/AppIcon-1024.png"
ICONSET="$DIST/AppIcon.iconset"
ZIP="$DIST/Polyglot-Studio-$VERSION-macos.zip"
DMG="$DIST/Polyglot-Studio-$VERSION-macos.dmg"
SHA="$DIST/Polyglot-Studio-$VERSION-macos.sha256"

rm -rf "$DIST"
mkdir -p "$DIST"

echo "==> Building Polyglot Studio $VERSION ($ARCH)"
if [[ "${UNIVERSAL:-0}" == "1" ]]; then
  if ! command -v rustup >/dev/null 2>&1 || ! command -v lipo >/dev/null 2>&1; then
    echo "error: UNIVERSAL=1 requires rustup and lipo" >&2
    exit 1
  fi
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  cargo build --release --locked --target aarch64-apple-darwin
  cargo build --release --locked --target x86_64-apple-darwin
  mkdir -p "$DIST"
  BINARY="$DIST/polyglot-studio-universal"
  lipo -create \
    "target/aarch64-apple-darwin/release/polyglot-studio" \
    "target/x86_64-apple-darwin/release/polyglot-studio" \
    -output "$BINARY"
else
  cargo build --release --locked
  BINARY="target/release/polyglot-studio"
fi

echo "==> Preparing app bundle"
rm -rf "$APP" "$STAGE" "$ICONSET" "$ZIP" "$DMG" "$SHA"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BINARY" "$APP/Contents/MacOS/polyglot-studio"
chmod 755 "$APP/Contents/MacOS/polyglot-studio"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>$APP_NAME</string>
    <key>CFBundleExecutable</key>
    <string>polyglot-studio</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.board-games</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright (c) 2026 Polyglot Studio contributors. AGPL-3.0-or-later.</string>
</dict>
</plist>
EOF

echo "==> Generating application icon"
if command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
  mkdir -p "$ICONSET"
  cargo run --release --locked --example export_icon -- "$ICON_PNG" 1024
  for spec in "16 icon_16x16.png" "32 icon_16x16@2x.png" "32 icon_32x32.png" \
              "64 icon_32x32@2x.png" "128 icon_128x128.png" "256 icon_128x128@2x.png" \
              "256 icon_256x256.png" "512 icon_256x256@2x.png" "512 icon_512x512.png" \
              "1024 icon_512x512@2x.png"; do
    size="${spec%% *}"
    name="${spec#* }"
    sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/$name" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
  rm -rf "$ICONSET" "$ICON_PNG"
else
  echo "warning: iconutil/sips not available; continuing without a bundle icon" >&2
fi

echo "==> Ad-hoc signing"
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || \
    echo "warning: ad-hoc codesign failed; the app should still run locally" >&2
fi

echo "==> Staging documentation"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
cp LICENSE CREDITS.md "$STAGE/"
cat > "$STAGE/INSTALL.txt" <<EOF
Polyglot Studio $VERSION (macOS $ARCH)

Install:
  1. Drag "Polyglot Studio.app" into /Applications.
  2. On first launch, right-click the app and choose Open. The build is
     ad-hoc signed, not notarized, so macOS may show a Gatekeeper warning.
  3. If macOS still blocks it, run:
       xattr -dr com.apple.quarantine "/Applications/Polyglot Studio.app"

The application embeds all fonts and assets. No source tree, Rust toolchain,
Polyglot installation or pgn-extract installation is required.

License: AGPL-3.0-or-later. See LICENSE.
Credits: see CREDITS.md.
Source code: see the project's GitHub repository.
EOF

echo "==> Creating archives"
# Archive the staged contents so LICENSE, CREDITS and INSTALL sit next to the app.
ditto -c -k --norsrc "$STAGE" "$ZIP"
if command -v hdiutil >/dev/null 2>&1; then
  hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
fi

echo "==> Writing checksums"
(
  cd "$DIST"
  shasum -a 256 "$(basename "$ZIP")" > "$(basename "$SHA")"
  if [[ -f "$DMG" ]]; then
    shasum -a 256 "$(basename "$DMG")" >> "$(basename "$SHA")"
  fi
)

rm -rf "$STAGE"

echo
echo "Built:"
echo "  $APP"
echo "  $ZIP"
if [[ -f "$DMG" ]]; then
  echo "  $DMG"
fi
echo "  $SHA"
echo
echo "Note: the app is ad-hoc signed, not notarized. See INSTALL.txt in the archives."
