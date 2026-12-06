#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026 Polyglot Studio contributors
#
# Build self-contained Linux release archives: a relocatable tar.gz and, when
# dpkg-deb is available, a Debian package. The binary embeds all fonts and
# assets, so end users do not need the source tree or a Rust toolchain.
#
# Usage:
#   ./scripts/package-linux.sh
#
# Environment:
#   SKIP_BUILD=1  reuse an existing target/release/polyglot-studio
#   NO_DEB=1      only build the tar.gz archive

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "error: package-linux.sh must run on Linux" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "error: could not read version from Cargo.toml" >&2
  exit 1
fi

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64 | amd64)
    ARCH="x86_64"
    DEB_ARCH="amd64"
    ;;
  aarch64 | arm64)
    ARCH="aarch64"
    DEB_ARCH="arm64"
    ;;
  armv7l | armv7)
    ARCH="armv7"
    DEB_ARCH="armhf"
    ;;
  *)
    DEB_ARCH="$ARCH"
    ;;
esac

APP_NAME="Polyglot Studio"
BIN_NAME="polyglot-studio"
DIST="$ROOT/dist"
STAGE="$DIST/stage-linux-$ARCH"
PKG_NAME="Polyglot-Studio-$VERSION-linux-$ARCH"
PKG_DIR="$STAGE/$PKG_NAME"
TARBALL="$DIST/$PKG_NAME.tar.gz"
ICON="$STAGE/$BIN_NAME.png"
DEB="$DIST/${BIN_NAME}_${VERSION}_${DEB_ARCH}.deb"
SHA="$DIST/$PKG_NAME.sha256"

rm -rf "$STAGE"
rm -f "$TARBALL" "$DEB" "$SHA"
mkdir -p "$STAGE"

echo "==> Building $APP_NAME $VERSION ($ARCH)"
if [[ "${SKIP_BUILD:-0}" == "1" ]]; then
  BINARY="$ROOT/target/release/$BIN_NAME"
  if [[ ! -x "$BINARY" ]]; then
    echo "error: SKIP_BUILD=1 but $BINARY is missing" >&2
    exit 1
  fi
else
  cargo build --release --locked
  BINARY="$ROOT/target/release/$BIN_NAME"
fi

if command -v file >/dev/null 2>&1 && ! file -b "$BINARY" | grep -q '^ELF'; then
  echo "error: $BINARY is not a Linux ELF binary; run cargo build on Linux" >&2
  exit 1
fi

echo "==> Generating application icon"
cargo run --release --locked --example export_icon -- "$ICON" 512

echo "==> Staging release files"
mkdir -p "$PKG_DIR"
install -m 755 "$BINARY" "$PKG_DIR/$BIN_NAME"
install -m 644 "$ICON" "$PKG_DIR/$BIN_NAME.png"
install -m 644 LICENSE CREDITS.md "$PKG_DIR/"

cat > "$PKG_DIR/$BIN_NAME.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$APP_NAME
GenericName=Opening Book Workshop
Comment=Build, merge, dump and inspect Polyglot opening books
Exec=$BIN_NAME
Icon=$BIN_NAME
Terminal=false
Categories=Game;BoardGame;
Keywords=chess;opening;book;polyglot;pgn;
StartupNotify=true
StartupWMClass=$BIN_NAME
EOF
chmod 644 "$PKG_DIR/$BIN_NAME.desktop"

cat > "$PKG_DIR/INSTALL.txt" <<EOF
$APP_NAME $VERSION (Linux $ARCH)

Run without installing:
  ./$BIN_NAME

Install for the current user:
  install -Dm755 $BIN_NAME ~/.local/bin/$BIN_NAME
  install -Dm644 $BIN_NAME.desktop ~/.local/share/applications/$BIN_NAME.desktop
  install -Dm644 $BIN_NAME.png \\
    ~/.local/share/icons/hicolor/512x512/apps/$BIN_NAME.png
  update-desktop-database ~/.local/share/applications 2>/dev/null || true

Make sure ~/.local/bin is on your PATH. On Debian/Ubuntu, the .deb package
installs the launcher and icon system-wide.

Requirements:
  - A Vulkan or OpenGL graphics driver. The wgpu renderer picks an available
    backend at startup.
  - xdg-desktop-portal for native file dialogs. Minimal window managers may
    need their desktop's portal package or a standalone portal service.

The application embeds all fonts and assets. No source tree, Rust toolchain,
Polyglot installation or pgn-extract installation is required.

License: AGPL-3.0-or-later. See LICENSE.
Credits: see CREDITS.md.
Source code: see the project's GitHub repository.
EOF
chmod 644 "$PKG_DIR/INSTALL.txt"

echo "==> Creating $PKG_NAME.tar.gz"
tar --owner=0 --group=0 -C "$STAGE" -czf "$TARBALL" "$PKG_NAME"

if [[ "${NO_DEB:-0}" != "1" ]] && command -v dpkg-deb >/dev/null 2>&1; then
  echo "==> Creating $(basename "$DEB")"
  DEBROOT="$STAGE/debroot"
  DOC_DIR="$DEBROOT/usr/share/doc/$BIN_NAME"
  mkdir -p \
    "$DEBROOT/DEBIAN" \
    "$DEBROOT/usr/bin" \
    "$DEBROOT/usr/share/applications" \
    "$DEBROOT/usr/share/icons/hicolor/512x512/apps" \
    "$DOC_DIR"

  install -m 755 "$BINARY" "$DEBROOT/usr/bin/$BIN_NAME"
  install -m 644 "$PKG_DIR/$BIN_NAME.desktop" \
    "$DEBROOT/usr/share/applications/$BIN_NAME.desktop"
  install -m 644 "$ICON" \
    "$DEBROOT/usr/share/icons/hicolor/512x512/apps/$BIN_NAME.png"
  install -m 644 LICENSE "$DOC_DIR/copyright"
  install -m 644 CREDITS.md "$DOC_DIR/CREDITS.md"
  install -m 644 "$PKG_DIR/INSTALL.txt" "$DOC_DIR/INSTALL.txt"

  # Derive the minimum glibc version from the symbol table when possible so the
  # package is not installed on systems where the binary cannot start.
  GLIBC_MIN=""
  if command -v objdump >/dev/null 2>&1; then
    GLIBC_MIN="$(objdump -T "$BINARY" 2>/dev/null \
      | grep -o 'GLIBC_[0-9][0-9.]*' \
      | sed 's/^GLIBC_//' \
      | sort -V \
      | tail -n 1 || true)"
  fi
  if [[ -n "$GLIBC_MIN" ]]; then
    DEPENDS="libc6 (>= $GLIBC_MIN), libgcc-s1"
  else
    DEPENDS="libc6, libgcc-s1"
  fi

  INSTALLED_SIZE="$(du -sk "$DEBROOT/usr" | cut -f 1)"
  cat > "$DEBROOT/DEBIAN/control" <<EOF
Package: $BIN_NAME
Version: $VERSION
Section: games
Priority: optional
Architecture: $DEB_ARCH
Maintainer: Polyglot Studio contributors <polyglot-studio@users.noreply.github.com>
Installed-Size: $INSTALLED_SIZE
Depends: $DEPENDS
Recommends: xdg-desktop-portal
Description: visual opening-book workshop for Polyglot books
 Polyglot Studio is a native desktop application for building, merging,
 dumping and inspecting Polyglot opening books. It validates and filters
 PGN archives before compiling them and runs entirely offline.
EOF

  if dpkg-deb --help 2>/dev/null | grep -q -- '--root-owner-group'; then
    dpkg-deb --build --root-owner-group "$DEBROOT" "$DEB" >/dev/null
  else
    dpkg-deb --build "$DEBROOT" "$DEB" >/dev/null
  fi
  rm -rf "$DEBROOT"
else
  if [[ "${NO_DEB:-0}" != "1" ]]; then
    echo "warning: dpkg-deb not found; skipping the Debian package" >&2
  fi
fi

echo "==> Writing checksums"
(
  cd "$DIST"
  files=("$(basename "$TARBALL")")
  if [[ -f "$DEB" ]]; then
    files+=("$(basename "$DEB")")
  fi
  sha256sum "${files[@]}" > "$(basename "$SHA")"
)

rm -rf "$STAGE"

echo
echo "Built:"
echo "  $TARBALL"
if [[ -f "$DEB" ]]; then
  echo "  $DEB"
fi
echo "  $SHA"
