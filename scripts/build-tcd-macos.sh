#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(grep -m1 '^version' "$ROOT/Cargo.toml" | sed 's/.*"\(.*\)".*/\1/')"

LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeron --bin zeron-engine

ZGX_VERSION="$VERSION" \
ZGX_ENGINE="$ROOT/target/release/zeron-engine" \
ZGX_DMG="${ZGX_DMG:-1}" \
  "$ROOT/scripts/package-zgx-macos.sh"

echo ""
echo "Ready:"
echo "  App: $ROOT/target/package-zgx/Zeron - TCD Edition.app"
if [[ "${ZGX_DMG:-1}" != "0" ]]; then
  echo "  DMG: $ROOT/target/package-zgx/zeron-tcd-$VERSION-macos-$(uname -m).dmg"
fi
