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
ICON_SRC="$REPO_ROOT/packaging/assets/deskmesh.png"
PLIST_TEMPLATE="$REPO_ROOT/packaging/macos/Info.plist.template"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

APP_DIR="$WORK_DIR/DeskMesh.app"
DMG_STAGE="$WORK_DIR/dmg"
ICONSET="$WORK_DIR/DeskMesh.iconset"

mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$DMG_STAGE" "$ICONSET" "$OUT_DIR"

# Generate multi-resolution DeskMesh.icns from 1024x1024 PNG
for sz in 16 32 128 256 512; do
  sips -z "$sz" "$sz" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
  sz2=$((sz * 2))
  sips -z "$sz2" "$sz2" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP_DIR/Contents/Resources/DeskMesh.icns"

# Copy binaries and render Info.plist
install -m 0755 "$BIN_DIR/deskmesh-desktop" "$APP_DIR/Contents/MacOS/deskmesh-desktop"
install -m 0755 "$BIN_DIR/deskmesh" "$APP_DIR/Contents/MacOS/deskmesh"
sed "s/__VERSION__/${VERSION}/g" "$PLIST_TEMPLATE" > "$APP_DIR/Contents/Info.plist"

# Optional Developer ID code signing (inside-out)
if [ -n "${APPLE_SIGN_IDENTITY:-}" ]; then
  echo "Signing DeskMesh binaries and app bundle with identity: $APPLE_SIGN_IDENTITY"
  codesign --force --options runtime --timestamp --sign "$APPLE_SIGN_IDENTITY" \
    "$APP_DIR/Contents/MacOS/deskmesh"
  codesign --force --options runtime --timestamp --sign "$APPLE_SIGN_IDENTITY" \
    "$APP_DIR/Contents/MacOS/deskmesh-desktop"
  codesign --force --options runtime --timestamp --sign "$APPLE_SIGN_IDENTITY" \
    "$APP_DIR"
  codesign --verify --deep --strict --verbose=2 "$APP_DIR"
else
  echo "APPLE_SIGN_IDENTITY not set; producing unsigned DeskMesh.app"
fi

# Package OTA tarball from the (signed when enabled) binaries inside DeskMesh.app
TAR_OUT="$OUT_DIR/deskmesh-${TAG}-aarch64-apple-darwin.tar.gz"
tar -czf "$TAR_OUT" -C "$APP_DIR/Contents/MacOS" deskmesh deskmesh-desktop
echo "Created $TAR_OUT"

# Build drag-and-drop DMG
cp -R "$APP_DIR" "$DMG_STAGE/DeskMesh.app"
ln -s /Applications "$DMG_STAGE/Applications"

DMG_OUT="$OUT_DIR/DeskMesh-${TAG}-aarch64-apple-darwin.dmg"
hdiutil create -volname "DeskMesh" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG_OUT" >/dev/null
echo "Created $DMG_OUT"

if [ -n "${APPLE_SIGN_IDENTITY:-}" ]; then
  codesign --force --timestamp --sign "$APPLE_SIGN_IDENTITY" "$DMG_OUT"
  codesign --verify --verbose=2 "$DMG_OUT"
fi

# Optional Apple Notarization + Stapling
if [ -n "${APPLE_NOTARY_PROFILE:-}" ]; then
  echo "Submitting DMG for notarization (keychain profile: $APPLE_NOTARY_PROFILE)..."
  xcrun notarytool submit "$DMG_OUT" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG_OUT"
  xcrun stapler validate "$DMG_OUT"
  spctl --assess --type open --context context:primary-signature -v "$DMG_OUT"
elif [ -n "${APPLE_API_KEY_PATH:-}" ] && [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "${APPLE_API_ISSUER_ID:-}" ]; then
  echo "Submitting DMG for notarization (ASC API key: $APPLE_API_KEY_ID)..."
  xcrun notarytool submit "$DMG_OUT" \
    --key "$APPLE_API_KEY_PATH" \
    --key-id "$APPLE_API_KEY_ID" \
    --issuer "$APPLE_API_ISSUER_ID" \
    --wait
  xcrun stapler staple "$DMG_OUT"
  xcrun stapler validate "$DMG_OUT"
  spctl --assess --type open --context context:primary-signature -v "$DMG_OUT"
else
  echo "Notarization credentials not set; skipping notarytool/stapler"
fi
