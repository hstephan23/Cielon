#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RESOURCES="$1"

if ! xcrun --find actool >/dev/null 2>&1 && [[ -d /Applications/Xcode.app/Contents/Developer ]]; then
  export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

ICONSET="$WORK/cielon.iconset"
mkdir "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$ROOT/dist/macos/icon-1024.png" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  retina=$((size * 2))
  sips -z "$retina" "$retina" "$ROOT/dist/macos/icon-1024.png" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$RESOURCES/cielon.icns"

# Self-hosted and local Community packages can use the standard ICNS with Command Line Tools alone.
if [[ "${CIELON_SELFHOST:-0}" == 1 || "${CIELON_COMMUNITY:-0}" == 1 ]] && ! xcrun --find actool >/dev/null 2>&1; then
  echo "Using cielon.icns (Xcode asset compiler unavailable)" >&2
  exit 0
fi

mkdir "$WORK/car"
xcrun actool "$ROOT/dist/macos/Cielon.icon" \
  --compile "$WORK/car" \
  --platform macosx \
  --minimum-deployment-target 13.0 \
  --app-icon Cielon \
  --output-partial-info-plist "$WORK/partial.plist" >/dev/null
mv "$WORK/car/Assets.car" "$RESOURCES/Assets.car"
