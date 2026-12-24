#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "Usage: $0 <version_tag> <bin_dir> <out_dir>" >&2
  exit 1
fi

TAG="$1"
VERSION="${TAG#v}"
RPM_VERSION="${VERSION//-/_}"
BIN_DIR="$(cd "$2" && pwd)"
mkdir -p "$3"
OUT_DIR="$(cd "$3" && pwd)"

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

mkdir -p "$WORK_DIR"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}

SPEC="$WORK_DIR/SPECS/deskmesh.spec"
cat > "$SPEC" <<SPEC
%define debug_package %{nil}
%define _build_id_links none

Name:           deskmesh
Version:        ${RPM_VERSION}
Release:        1
Summary:        LAN-native cross-platform desktop mesh and MCP control plane
License:        MIT
URL:            https://github.com/Leonezz/deskmesh
AutoReq:        no
Requires:       libxcb.so.1()(64bit), libxkbcommon.so.0()(64bit), libxkbcommon-x11.so.0()(64bit), libfontconfig.so.1()(64bit)

%description
DeskMesh lets an AI agent discover, pair with, transfer files to, execute
commands on, and visually test GUI apps across LAN machines over QUIC/mTLS.

%install
mkdir -p %{buildroot}/usr/bin
mkdir -p %{buildroot}/usr/share/applications
mkdir -p %{buildroot}/usr/share/icons/hicolor/256x256/apps
mkdir -p %{buildroot}/usr/lib/systemd/user
install -m 0755 "${BIN_DIR}/deskmesh" %{buildroot}/usr/bin/deskmesh
install -m 0755 "${BIN_DIR}/deskmesh-desktop" %{buildroot}/usr/bin/deskmesh-desktop
install -m 0644 "${REPO_ROOT}/packaging/linux/deskmesh.desktop" %{buildroot}/usr/share/applications/deskmesh.desktop
install -m 0644 "${REPO_ROOT}/packaging/assets/deskmesh-256.png" %{buildroot}/usr/share/icons/hicolor/256x256/apps/deskmesh.png
install -m 0644 "${REPO_ROOT}/packaging/linux/deskmesh-node.service" %{buildroot}/usr/lib/systemd/user/deskmesh-node.service

%files
/usr/bin/deskmesh
/usr/bin/deskmesh-desktop
/usr/share/applications/deskmesh.desktop
/usr/share/icons/hicolor/256x256/apps/deskmesh.png
/usr/lib/systemd/user/deskmesh-node.service

%post
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
SPEC

rpmbuild -bb \
  --define "_topdir $WORK_DIR" \
  --define "_rpmdir $WORK_DIR/RPMS" \
  --target x86_64 \
  "$SPEC"

RPM_SRC="$(find "$WORK_DIR/RPMS" -name "*.rpm" -type f | head -n 1)"
if [ -z "$RPM_SRC" ]; then
  echo "ERROR: rpmbuild did not produce an .rpm file" >&2
  exit 1
fi

RPM_OUT="$OUT_DIR/deskmesh-${RPM_VERSION}-1.x86_64.rpm"
cp -f "$RPM_SRC" "$RPM_OUT"
echo "Created $RPM_OUT"
