#!/usr/bin/env bash
# Builds the contract into <name>.wasm beside this file. Needs Rust, and once: rustup target add wasm32-unknown-unknown
set -euo pipefail
cd "$(dirname "$0")"; NAME=$(sed -n 's/^name = "\(.*\)"/\1/p' Cargo.toml | head -1)
if rustup target list --installed 2>/dev/null | grep -q '^wasm32-unknown-unknown$'; then
  cargo build --release --target wasm32-unknown-unknown
else # without that target: the core library from source (needs the rust-src component)
  RUSTC_BOOTSTRAP=1 cargo build --release -Zbuild-std=core,alloc --target wasm32-unknown-unknown
fi
cp "target/wasm32-unknown-unknown/release/$(echo "$NAME" | tr - _).wasm" "$NAME.wasm"; ls -l "$NAME.wasm"
