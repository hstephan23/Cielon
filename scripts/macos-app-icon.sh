#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RESOURCES="$1"

if ! xcrun --find actool >/dev/null 2>&1; then
  export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

ICON_PNG="${ZGX_ICON_PNG:-}"
if [[ -z "$ICON_PNG" ]]; then
  if [[ -f "$ROOT/dist/macos/icon-tcd-1024.png" ]]; then
    ICON_PNG="$ROOT/dist/macos/icon-tcd-1024.png"
  else
    ICON_PNG="$ROOT/dist/macos/icon-1024.png"
  fi
fi

ICON_COMPOSER="${ZGX_ICON_COMPOSER:-}"
if [[ -z "$ICON_COMPOSER" ]]; then
  if [[ -d "$ROOT/dist/macos/ZeronTCD.icon" ]]; then
    ICON_COMPOSER="$ROOT/dist/macos/ZeronTCD.icon"
  elif [[ "$ICON_PNG" == "$ROOT/dist/macos/icon-1024.png" ]]; then
    ICON_COMPOSER="$ROOT/dist/macos/Zeron.icon"
  fi
fi

ICONSET="$WORK/zeron.iconset"
mkdir "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  retina=$((size * 2))
  sips -z "$retina" "$retina" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$RESOURCES/zeron.icns"

if [[ -n "$ICON_COMPOSER" && -d "$ICON_COMPOSER" ]]; then
  ICON_NAME="$(basename "$ICON_COMPOSER" .icon)"
  mkdir "$WORK/car"
  xcrun actool "$ICON_COMPOSER" \
    --compile "$WORK/car" \
    --platform macosx \
    --minimum-deployment-target 13.0 \
    --app-icon "$ICON_NAME" \
    --output-partial-info-plist "$WORK/partial.plist" >/dev/null
  mv "$WORK/car/Assets.car" "$RESOURCES/Assets.car"
fi
