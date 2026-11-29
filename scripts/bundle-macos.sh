#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BINARY_PATH="${1:-$ROOT_DIR/target/release/glazeclip}"
APP_DIR="$ROOT_DIR/dist/GlazeClip.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"
PLIST_PATH="$ROOT_DIR/crates/glazeclip/Info.plist"
ICON_PATH="$ROOT_DIR/crates/glazeclip/assets/AppIcon.icns"

if [[ ! -f "$BINARY_PATH" ]]; then
  echo "error: release binary not found at $BINARY_PATH" >&2
  echo "hint: run 'cargo build --release -p glazeclip' first" >&2
  exit 1
fi

rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

cp "$BINARY_PATH" "$MACOS_DIR/glazeclip"
chmod +x "$MACOS_DIR/glazeclip"
cp "$PLIST_PATH" "$CONTENTS_DIR/Info.plist"

if [[ -f "$ICON_PATH" ]]; then
  cp "$ICON_PATH" "$RESOURCES_DIR/AppIcon.icns"
else
  echo "note: $ICON_PATH not found; bundling without AppIcon.icns"
fi

codesign --force --deep -s - "$APP_DIR"
echo "Bundled and ad-hoc signed: $APP_DIR"
