#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
unset CIELON_APP ZERON_ORIGIN CIELON_MANAGED_ENGINE CIELON_DATA_DIR CIELON_IPC_PORT \
  CIELON_EDGE_URL CIELON_WORKOS_CLIENT_ID CIELON_CALLBACK_PORT CIELON_IPC_TOKEN CIELON_IPC_TOKEN_FILE

(cd "$ROOT" && LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p cielon --bin cielon-engine)
cd "$ROOT/apps/zgx"
CIELON_ZGX_ENGINE_BIN="$ROOT/target/release/cielon-engine" exec cargo run --release -- "${@:-main}"
