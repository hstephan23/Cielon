#!/usr/bin/env bash
set -euo pipefail
shopt -s nullglob

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RESOURCES="$1"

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

# Compiling dist/macos/Cielon.icon (macOS 26 Icon Composer format) requires
# Xcode 26+ actool. macOS 15 CI runners default to Xcode 16.4 while also
# shipping Xcode 26.x side-by-side under /Applications/Xcode_26*.app.
xcode_version_for() {
  local dev="$1"
  local plist="${dev%/Contents/Developer}/Contents/version.plist"
  [[ -f "$plist" ]] || return 1
  plutil -extract CFBundleShortVersionString raw "$plist" 2>/dev/null
}

canonical_dir() {
  (cd "$1" 2>/dev/null && pwd -P)
}

collect_actool_candidates() {
  local active=""
  if [[ -n "${DEVELOPER_DIR:-}" ]]; then
    active="$DEVELOPER_DIR"
  else
    active="$(xcode-select -p 2>/dev/null || true)"
  fi

  local -a raw_devs=()
  [[ -n "$active" ]] && raw_devs+=("$active")
  local app
  for app in /Applications/Xcode*.app; do
    raw_devs+=("$app/Contents/Developer")
  done

  local -a modern=()
  local -a fallback=()
  local seen=$'\n'

  if (( ${#raw_devs[@]} > 0 )); then
    local dev real ver v1 v2 v3 major sort_key
    for dev in "${raw_devs[@]}"; do
      [[ -d "$dev" ]] || continue
      real="$(canonical_dir "$dev" || true)"
      [[ -n "$real" ]] || continue
      [[ "$seen" == *$'\n'"$real"$'\n'* ]] && continue
      DEVELOPER_DIR="$real" xcrun --find actool >/dev/null 2>&1 || continue
      seen+="$real"$'\n'
      ver="$(xcode_version_for "$real" || true)"
      IFS='.' read -r v1 v2 v3 _ <<<"$ver"
      v1="${v1//[^0-9]/}"
      v2="${v2//[^0-9]/}"
      v3="${v3//[^0-9]/}"
      major="${v1:-0}"
      if (( 10#$major >= 26 )); then
        printf -v sort_key '%04d.%04d.%04d' "$((10#${v1:-0}))" "$((10#${v2:-0}))" "$((10#${v3:-0}))"
        modern+=("${sort_key}"$'\t'"${real}")
      else
        fallback+=("$real")
      fi
    done
  fi

  if (( ${#modern[@]} > 0 )); then
    printf '%s\n' "${modern[@]}" | LC_ALL=C sort -r | cut -f2-
  fi
  if (( ${#fallback[@]} > 0 )); then
    printf '%s\n' "${fallback[@]}"
  fi
}

CANDIDATES=()
while IFS= read -r cand; do
  [[ -n "$cand" ]] && CANDIDATES+=("$cand")
done < <(collect_actool_candidates)

if (( ${#CANDIDATES[@]} == 0 )); then
  if [[ "${CIELON_SELFHOST:-0}" == 1 || "${CIELON_COMMUNITY:-0}" == 1 ]]; then
    echo "Using cielon.icns (Xcode asset compiler unavailable)" >&2
    exit 0
  fi
  echo "Xcode asset compiler (actool) unavailable; cannot compile Cielon.icon" >&2
  exit 1
fi

ACTOOL_LOG="$WORK/actool.log"
for dev in "${CANDIDATES[@]}"; do
  rm -rf "$WORK/car"
  mkdir "$WORK/car"
  if DEVELOPER_DIR="$dev" xcrun actool "$ROOT/dist/macos/Cielon.icon" \
    --compile "$WORK/car" \
    --platform macosx \
    --minimum-deployment-target 13.0 \
    --app-icon Cielon \
    --output-partial-info-plist "$WORK/partial.plist" >"$ACTOOL_LOG" 2>&1; then
    :
  fi
  if [[ -f "$WORK/car/Assets.car" ]]; then
    mv "$WORK/car/Assets.car" "$RESOURCES/Assets.car"
    exit 0
  fi
done

if [[ "${CIELON_SELFHOST:-0}" == 1 || "${CIELON_COMMUNITY:-0}" == 1 ]]; then
  echo "Using cielon.icns (installed Xcode actool did not emit Assets.car from Cielon.icon)" >&2
  exit 0
fi

cat "$ACTOOL_LOG" >&2
echo "actool did not emit Assets.car from Cielon.icon (requires Xcode 26+)" >&2
exit 1
