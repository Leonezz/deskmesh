#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "Usage: $0 <version_tag> <bin_dir> <out_dir>" >&2
  exit 1
fi

TAG="$1"
BIN_DIR="$(cd "$2" && pwd)"
mkdir -p "$3"
OUT_DIR="$(cd "$3" && pwd)"

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

APPDIR="$WORK_DIR/DeskMesh.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib"

install -m 0755 "$BIN_DIR/deskmesh" "$APPDIR/usr/bin/deskmesh"
install -m 0755 "$BIN_DIR/deskmesh-desktop" "$APPDIR/usr/bin/deskmesh-desktop"

# Bundle only non-core intermediate XKB libraries; keep libc, libm, libgcc_s,
# libxcb, libX11, Vulkan/GL, Wayland, fontconfig, and ALSA from the host OS.
LDD_OUT="$(ldd "$BIN_DIR/deskmesh-desktop")"
for SONAME in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
  LIB_PATH="$(printf '%s\n' "$LDD_OUT" | awk -v name="$SONAME" '$1 == name && $2 == "=>" && $3 ~ /^\// { print $3; exit }')"
  if [ -n "$LIB_PATH" ] && [ -f "$LIB_PATH" ]; then
    cp -L "$LIB_PATH" "$APPDIR/usr/lib/$SONAME"
  fi
done

cat > "$APPDIR/AppRun" <<'APPRUN'
#!/usr/bin/env sh
set -eu
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="${HERE}/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${HERE}/usr/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
if [ "${1:-}" = "--cli" ]; then
  shift
  exec "${HERE}/usr/bin/deskmesh" "$@"
fi
exec "${HERE}/usr/bin/deskmesh-desktop" "$@"
APPRUN
chmod 0755 "$APPDIR/AppRun"

cat > "$APPDIR/deskmesh.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=DeskMesh
Comment=LAN-native cross-platform desktop mesh & unified MCP control plane for AI agents
Exec=deskmesh-desktop
Icon=deskmesh
Terminal=false
Categories=Development;Utility;Network;
StartupNotify=true
StartupWMClass=deskmesh-desktop
DESKTOP

install -m 0644 "$REPO_ROOT/packaging/assets/deskmesh-256.png" "$APPDIR/deskmesh.png"
install -m 0644 "$REPO_ROOT/packaging/assets/deskmesh-256.png" "$APPDIR/.DirIcon"

TOOL="${APPIMAGETOOL:-}"
if [ -z "$TOOL" ]; then
  TOOL="$WORK_DIR/appimagetool-x86_64.AppImage"
  curl -fsSL -o "$TOOL" "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
  chmod 0755 "$TOOL"
fi

APPIMAGE_OUT="$OUT_DIR/DeskMesh-${TAG}-x86_64.AppImage"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$APPIMAGE_OUT"
chmod 0755 "$APPIMAGE_OUT"
echo "Created $APPIMAGE_OUT"
