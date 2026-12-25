#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "Usage: $0 <version_tag> <bin_dir> <out_dir>" >&2
  exit 1
fi

TAG="$1"
VERSION="${TAG#v}"
BIN_DIR="$2"
OUT_DIR="$3"

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

PKG_ROOT="$WORK_DIR/deskmesh_${VERSION}_amd64"
mkdir -p \
  "$PKG_ROOT/DEBIAN" \
  "$PKG_ROOT/usr/bin" \
  "$PKG_ROOT/usr/share/applications" \
  "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps" \
  "$PKG_ROOT/usr/lib/systemd/user" \
  "$OUT_DIR"

install -m 0755 "$BIN_DIR/deskmesh" "$PKG_ROOT/usr/bin/deskmesh"
install -m 0755 "$BIN_DIR/deskmesh-desktop" "$PKG_ROOT/usr/bin/deskmesh-desktop"
install -m 0644 "$REPO_ROOT/packaging/linux/deskmesh.desktop" "$PKG_ROOT/usr/share/applications/deskmesh.desktop"
install -m 0644 "$REPO_ROOT/packaging/assets/deskmesh-256.png" "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps/deskmesh.png"
install -m 0644 "$REPO_ROOT/packaging/linux/deskmesh-node.service" "$PKG_ROOT/usr/lib/systemd/user/deskmesh-node.service"

cat > "$PKG_ROOT/DEBIAN/control" <<CONTROL
Package: deskmesh
Version: ${VERSION}
Section: devel
Priority: optional
Architecture: amd64
Maintainer: Leonezz <https://github.com/Leonezz/deskmesh>
Homepage: https://github.com/Leonezz/deskmesh
Depends: libc6 (>= 2.35), libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libfontconfig1, libvulkan1, libasound2t64 | libasound2
Recommends: scrot, xdotool, xclip, gnome-screenshot, wl-clipboard, libwayland-client0
Description: LAN-native cross-platform desktop mesh and MCP control plane
 DeskMesh lets an AI agent discover, pair with, transfer files to, execute
 commands on, and visually test GUI apps across LAN machines over QUIC/mTLS.
CONTROL

cat > "$PKG_ROOT/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
POSTINST
chmod 0755 "$PKG_ROOT/DEBIAN/postinst"

DEB_OUT="$OUT_DIR/deskmesh_${VERSION}_amd64.deb"
dpkg-deb --build --root-owner-group "$PKG_ROOT" "$DEB_OUT" >/dev/null
echo "Created $DEB_OUT"

TAR_STAGE="$WORK_DIR/tar-stage"
mkdir -p "$TAR_STAGE"
install -m 0755 "$BIN_DIR/deskmesh" "$TAR_STAGE/deskmesh"
install -m 0755 "$BIN_DIR/deskmesh-desktop" "$TAR_STAGE/deskmesh-desktop"
install -m 0644 "$REPO_ROOT/packaging/assets/deskmesh-256.png" "$TAR_STAGE/deskmesh.png"
TAR_OUT="$OUT_DIR/deskmesh-${TAG}-x86_64-unknown-linux-gnu.tar.gz"
tar -czf "$TAR_OUT" -C "$TAR_STAGE" deskmesh deskmesh-desktop deskmesh.png
echo "Created $TAR_OUT"
