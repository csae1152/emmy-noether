#!/usr/bin/env bash
# Builds the browser version of the analysis into wasm/pkg (or $1), for
# `emmy-noether export --browser-import wasm/pkg`. Needs the Rust target
# wasm32-unknown-unknown, clang (for SQLite) and wasm-bindgen 0.2.130.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-wasm/pkg}
cargo build --locked --profile wasm --target wasm32-unknown-unknown -p emmy-noether-wasm
wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$out" \
  "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm/emmy_noether_wasm.wasm"
ls -l "$out"
