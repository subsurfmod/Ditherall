#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

FORCE_REBUILD=0
if [[ "${1:-}" == "--rebuild" ]]; then
  FORCE_REBUILD=1
  shift
fi

LIB_UI="$ROOT/love-ui/libdither_core.so"
LIB_REL="$ROOT/rust-core/target/release/libdither_core.so"

NEEDS_BUILD=0
if [[ "$FORCE_REBUILD" == "1" ]] || [[ ! -f "$LIB_UI" && ! -f "$LIB_REL" ]]; then
  NEEDS_BUILD=1
elif [[ -f "$LIB_UI" ]] && find "$ROOT/rust-core/src" -type f -newer "$LIB_UI" -print -quit | grep -q .; then
  NEEDS_BUILD=1
elif [[ -f "$ROOT/rust-core/Cargo.toml" && ( ! -f "$LIB_UI" || "$ROOT/rust-core/Cargo.toml" -nt "$LIB_UI" ) ]]; then
  NEEDS_BUILD=1
elif [[ -f "$ROOT/rust-core/Cargo.lock" && ( ! -f "$LIB_UI" || "$ROOT/rust-core/Cargo.lock" -nt "$LIB_UI" ) ]]; then
  NEEDS_BUILD=1
elif [[ -f "$LIB_UI" && -f "$LIB_REL" && "$LIB_REL" -nt "$LIB_UI" ]]; then
  cp "$LIB_REL" "$LIB_UI"
fi

if [[ "$NEEDS_BUILD" == "1" ]]; then
  echo "[Ditherall] Building Rust core (release)..."
  (cd "$ROOT/rust-core" && cargo build --release --lib)
  cp "$LIB_REL" "$LIB_UI"
fi

if [[ -f "$LIB_UI" ]]; then
  export DITHERALL_LIB_PATH="$LIB_UI"
  export UNDITHERED_LIB_PATH="$LIB_UI"
elif [[ -f "$LIB_REL" ]]; then
  export DITHERALL_LIB_PATH="$LIB_REL"
  export UNDITHERED_LIB_PATH="$LIB_REL"
fi

exec love "$ROOT/love-ui" "$@"
