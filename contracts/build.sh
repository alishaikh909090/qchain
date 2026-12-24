#!/usr/bin/env bash
# Build the example contracts into contracts/build/*.wasm.
# With the wasm target installed (rustup target add wasm32-unknown-unknown) this is a plain cargo
# build; without it, it builds core/alloc from source (needs the rust-src component).
set -euo pipefail
cd "$(dirname "$0")"
if rustup target list --installed 2>/dev/null | grep -q '^wasm32-unknown-unknown$'; then
  cargo build --release --target wasm32-unknown-unknown
else
  RUSTC_BOOTSTRAP=1 cargo build --release -Zbuild-std=core,alloc --target wasm32-unknown-unknown
fi
mkdir -p build
for n in counter counter_v2 token piggybank dripper standard_token multisig timelock escrow collection exchange; do
  cp "target/wasm32-unknown-unknown/release/$n.wasm" "build/$n.wasm"
done
( cd build && sha256sum *.wasm )
