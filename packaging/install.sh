#!/usr/bin/env sh
set -eu

REPO="${DESKMESH_REPO:-Leonezz/deskmesh}"
INSTALL_DIR="${DESKMESH_INSTALL_DIR:-$HOME/.local/bin}"
REQUESTED_VERSION="${DESKMESH_VERSION:-}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS/$ARCH" in
  Darwin/arm64|Darwin/aarch64)
    TARGET="aarch64-apple-darwin"
    ;;
  Linux/x86_64|Linux/amd64)
    USE_MUSL=0
    if [ "${DESKMESH_CLI_ONLY:-0}" = "1" ] || [ "${DESKMESH_LIBC:-}" = "musl" ]; then
      USE_MUSL=1
    elif command -v ldd >/dev/null 2>&1; then
      LDD_VER="$(ldd --version 2>&1 | head -n 1 || true)"
      if printf '%s' "$LDD_VER" | grep -qi musl; then
        USE_MUSL=1
      else
        GLIBC_VER="$(printf '%s' "$LDD_VER" | grep -oE '[0-9]+\.[0-9]+$' || true)"
        if [ -n "$GLIBC_VER" ]; then
          HIGHEST="$(printf '2.35\n%s\n' "$GLIBC_VER" | sort -V | tail -n 1)"
          if [ "$HIGHEST" != "$GLIBC_VER" ]; then
            echo "Detected glibc ${GLIBC_VER} (< 2.35); installing static CLI-only musl build."
            USE_MUSL=1
          fi
        fi
      fi
    else
      USE_MUSL=1
    fi
    if [ "$USE_MUSL" = "1" ]; then
      TARGET="x86_64-unknown-linux-musl"
    else
      TARGET="x86_64-unknown-linux-gnu"
    fi
    ;;
  *)
    echo "Unsupported platform: $OS/$ARCH" >&2
    exit 1
    ;;
esac

if [ -n "$REQUESTED_VERSION" ]; then
  TAG="$REQUESTED_VERSION"
  BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
else
  TAG="$(curl -fsSL -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest" | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
  if [ -z "$TAG" ]; then
    echo "Failed to resolve latest release tag from GitHub." >&2
    exit 1
  fi
  BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
fi

ARCHIVE="deskmesh-${TAG}-${TARGET}.tar.gz"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading DeskMesh ${TAG} (${TARGET})..."
curl -fsSL -o "${TMP_DIR}/${ARCHIVE}" "${BASE_URL}/${ARCHIVE}"
curl -fsSL -o "${TMP_DIR}/SHA256SUMS.txt" "${BASE_URL}/SHA256SUMS.txt"

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && grep " ${ARCHIVE}$" SHA256SUMS.txt | sha256sum -c -)
elif command -v shasum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && grep " ${ARCHIVE}$" SHA256SUMS.txt | shasum -a 256 -c -)
else
  echo "Warning: no sha256sum/shasum tool found; skipping checksum verification" >&2
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
mkdir -p "$INSTALL_DIR"
INSTALL_DIR="$(cd "$INSTALL_DIR" && pwd)"
install -m 0755 "${TMP_DIR}/deskmesh" "${INSTALL_DIR}/deskmesh"
if [ -f "${TMP_DIR}/deskmesh-desktop" ]; then
  install -m 0755 "${TMP_DIR}/deskmesh-desktop" "${INSTALL_DIR}/deskmesh-desktop"
fi

if [ "$OS" = "Linux" ] && [ -f "${INSTALL_DIR}/deskmesh-desktop" ]; then
  DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
  if [ -f "${TMP_DIR}/deskmesh.png" ]; then
    mkdir -p "${DATA_HOME}/icons/hicolor/256x256/apps"
    install -m 0644 "${TMP_DIR}/deskmesh.png" "${DATA_HOME}/icons/hicolor/256x256/apps/deskmesh.png"
  fi
  mkdir -p "${DATA_HOME}/applications"
  cat > "${DATA_HOME}/applications/deskmesh.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=DeskMesh
Comment=LAN-native cross-platform desktop mesh & unified MCP control plane for AI agents
Exec=${INSTALL_DIR}/deskmesh-desktop
Icon=deskmesh
Terminal=false
Categories=Development;Utility;Network;
StartupNotify=true
StartupWMClass=deskmesh-desktop
DESKTOP
  chmod 0644 "${DATA_HOME}/applications/deskmesh.desktop"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "${DATA_HOME}/applications" || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "${DATA_HOME}/icons/hicolor" || true
  fi
  if [ -x /usr/bin/deskmesh-desktop ] && [ "$INSTALL_DIR" != "/usr/bin" ]; then
    echo "Updated desktop launcher to ${INSTALL_DIR}/deskmesh-desktop (an older /usr/bin/deskmesh-desktop was detected; remove the system package with 'sudo apt remove deskmesh' or 'sudo dnf remove deskmesh' if unused)."
  fi
fi

if [ "$OS" = "Darwin" ]; then
  xattr -d com.apple.quarantine "${INSTALL_DIR}/deskmesh" "${INSTALL_DIR}/deskmesh-desktop" 2>/dev/null || true
fi

echo "Installed DeskMesh ${TAG} to ${INSTALL_DIR}"
"${INSTALL_DIR}/deskmesh" --version
case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo "Add ${INSTALL_DIR} to your PATH:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
