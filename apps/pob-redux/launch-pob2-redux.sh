#!/usr/bin/env bash
# Launch the opt-in pure-Rust (zero-LuaJIT) PoB Redux desktop UI backed by pob2-core.
# Usage: ./launch-pob2-redux.sh [BUILD_FILE]
set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CORE_ROOT="$(cd "${APP_DIR}/../.." && pwd)"

export POB_REDUX_GAME="poe2"
unset POB_REDUX_POB_ROOT

if [[ -z "${POB2_PACK:-}" && -f "${CORE_ROOT}/packs/poe2-0_5.pack" ]]; then
  export POB2_PACK="${CORE_ROOT}/packs/poe2-0_5.pack"
fi

if [[ -z "${POB2_PACK:-}" || ! -f "${POB2_PACK}" ]]; then
  echo "PoE2 data pack not found at ${CORE_ROOT}/packs/poe2-0_5.pack." >&2
  echo "Download it from repo root with: python3 tools/get-pack.py" >&2
  echo "Or build from local PoE2 with: cargo run --release -p pob2-ggpk -- build-pack" >&2
  exit 1
fi

if [[ $# -ge 1 && -f "$1" ]]; then
  export POB_REDUX_OPEN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
elif [[ -z "${POB_REDUX_OPEN:-}" && -f "${CORE_ROOT}/fixtures/moonlaif.char.json" ]]; then
  export POB_REDUX_OPEN="${CORE_ROOT}/fixtures/moonlaif.char.json"
fi

RELEASE_BIN="${APP_DIR}/target/release/pob-redux"
DEBUG_BIN="${APP_DIR}/target/debug/pob-redux"

if [[ -x "${RELEASE_BIN}" ]]; then
  BIN="${RELEASE_BIN}"
elif [[ -x "${DEBUG_BIN}" ]]; then
  BIN="${DEBUG_BIN}"
else
  echo "pob-redux binary not found. Build it first:" >&2
  echo "  cd ${APP_DIR} && bun install && bun run build && cargo build --release -p pob-redux" >&2
  exit 1
fi

echo "Launching PoB Redux (zero-LuaJIT pob2-core): ${BIN}"
echo "  POB2_PACK      = ${POB2_PACK:-<auto-discover>}"
echo "  POB_REDUX_OPEN = ${POB_REDUX_OPEN:-<none>}"
exec "${BIN}"
