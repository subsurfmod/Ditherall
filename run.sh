#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ ! -f "$ROOT/rust-core/target/release/libdither_core.so" ]] || [[ "${1:-}" == "--rebuild" ]]; then
  echo "[Undithered] Building Rust core (release)..."
  (cd "$ROOT/rust-core" && cargo build --release)
  if [[ "${1:-}" == "--rebuild" ]]; then shift; fi
fi

exec love "$ROOT/love-ui" "$@"
