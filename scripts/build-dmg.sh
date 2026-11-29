#!/usr/bin/env bash
set -euo pipefail

# Build a polished macOS Drag-to-Applications .dmg installer for GlazeClip
# with a HiDPI Retina Liquid Glass background, Applications symlink, and custom volume icon.
#
# Usage:
#   ./scripts/build-dmg.sh [path/to/GlazeClip.app] [path/to/output.dmg]

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_PATH="${1:-$ROOT_DIR/dist/GlazeClip.app}"
OUT_DMG="${2:-$ROOT_DIR/dist/GlazeClip.dmg}"
VOL_NAME="${GLAZECLIP_VOL_NAME:-GlazeClip}"
BG_TIFF="$ROOT_DIR/packaging/macos/dmg-background.tiff"
BG_PNG="$ROOT_DIR/packaging/macos/dmg-background.png"
VOL_ICON="$ROOT_DIR/crates/glazeclip/assets/AppIcon.icns"
SETTINGS_PY="$ROOT_DIR/packaging/macos/dmgbuild-settings.py"

if [ ! -d "$APP_PATH" ]; then
  echo "error: app bundle not found at $APP_PATH" >&2
  exit 1
fi

mkdir -p "$(dirname "$OUT_DMG")"
rm -f "$OUT_DMG"

# Prefer headless-safe dmgbuild (deterministic binary .DS_Store, ideal for GitHub Actions CI)
if command -v dmgbuild >/dev/null 2>&1; then
  echo "Building Drag-to-Applications DMG via dmgbuild..."
  dmgbuild \
    -s "$SETTINGS_PY" \
    -D "app=$APP_PATH" \
    -D "background=$BG_TIFF" \
    -D "icon=$VOL_ICON" \
    "$VOL_NAME" \
    "$OUT_DMG"
  echo "Created DMG: $OUT_DMG"
  exit 0
fi

# Fallback: native hdiutil + Finder AppleScript layout (for local macOS without dmgbuild)
echo "Building Drag-to-Applications DMG via native hdiutil + Finder..."
STAGE_DIR="$(mktemp -d)"
RW_DMG="$(mktemp -u /tmp/glazeclip-rw-XXXXXX).dmg"
MOUNT_DIR=""

cleanup() {
  if [ -n "$MOUNT_DIR" ] && [ -d "$MOUNT_DIR" ]; then
    hdiutil detach "$MOUNT_DIR" -quiet || hdiutil detach "$MOUNT_DIR" -force -quiet || true
  fi
  rm -rf "$STAGE_DIR" "$RW_DMG"
}
trap cleanup EXIT

cp -R "$APP_PATH" "$STAGE_DIR/GlazeClip.app"
ln -s /Applications "$STAGE_DIR/Applications"
mkdir -p "$STAGE_DIR/.background"
if [ -f "$BG_TIFF" ]; then
  cp "$BG_TIFF" "$STAGE_DIR/.background/background.tiff"
  BG_FILE="background.tiff"
else
  cp "$BG_PNG" "$STAGE_DIR/.background/background.png"
  BG_FILE="background.png"
fi
if [ -f "$VOL_ICON" ]; then
  cp "$VOL_ICON" "$STAGE_DIR/.VolumeIcon.icns"
fi

hdiutil create \
  -volname "$VOL_NAME" \
  -srcfolder "$STAGE_DIR" \
  -ov -format UDRW \
  "$RW_DMG" >/dev/null

ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen "$RW_DMG")"
MOUNT_DIR="$(echo "$ATTACH_OUT" | awk -F'\t' '/\/Volumes\// {print $NF; exit}')"
if [ -z "$MOUNT_DIR" ]; then
  echo "error: failed to mount read-write DMG" >&2
  exit 1
fi

if [ -f "$MOUNT_DIR/.VolumeIcon.icns" ] && command -v SetFile >/dev/null 2>&1; then
  SetFile -c icnC "$MOUNT_DIR/.VolumeIcon.icns" || true
  SetFile -a C "$MOUNT_DIR" || true
fi

osascript <<APPLESCRIPT || true
tell application "Finder"
  tell disk "$VOL_NAME"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 860, 520}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 128
    set text size of viewOptions to 13
    set background picture of viewOptions to file ".background:$BG_FILE"
    set position of item "GlazeClip.app" of container window to {175, 205}
    set position of item "Applications" of container window to {485, 205}
    update without registering applications
    delay 1
    close
  end tell
end tell
APPLESCRIPT

sync
hdiutil detach "$MOUNT_DIR" -quiet || hdiutil detach "$MOUNT_DIR" -force -quiet
MOUNT_DIR=""

hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -o "$OUT_DMG" >/dev/null
echo "Created DMG: $OUT_DMG"
