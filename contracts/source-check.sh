#!/usr/bin/env bash
# Does a contract on the chain have the code that this source gives? Builds a copy of the source and compares the hashes.
#   contracts/source-check.sh <folder with build.sh or Cargo.toml> <contract address> [node, default http://127.0.0.1:8080]
# Needs: curl, qchain (or QCHAIN=<path>), Rust. Ends with 0 if they are the same, 1 if not, 2 if it could not find out. See SOURCE_CHECK.md.
# Building runs code from the source (Rust build scripts, macros). For a stranger's source use a computer or container without your keys.
set -u
[ $# -ge 2 ] || { sed -n '2,5p' "$0" | cut -c3-; exit 2; }
SRC=$(cd "$1" 2>/dev/null && pwd) || { echo "no such folder: $1"; exit 2; }; ADDR=$2; NODE=${3:-http://127.0.0.1:8080}
Q=${QCHAIN:-qchain}; command -v "$Q" > /dev/null || Q=$(cd "$(dirname "$0")/.." && pwd)/target/release/qchain
info=$(curl -sf -m 20 "$NODE/api/contract/$ADDR") || { echo "the node $NODE has no contract $ADDR, or does not answer"; exit 2; }
field() { echo "$info" | grep -o "\"$1\":\"[^\"]*\"" | head -1 | cut -d'"' -f4; }
want=$(field code_hash); [ ${#want} = 64 ] || { echo "the node's answer has no code hash"; exit 2; }
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT; cp -r "$SRC" "$W/src"; cd "$W/src" || exit 2; rm -rf target ./*.wasm
echo "building with $(rustc --version) ..."
if [ -x build.sh ]; then ./build.sh > "$W/log" 2>&1
elif rustup target list --installed 2>/dev/null | grep -q '^wasm32-unknown-unknown$'; then cargo build --release --target wasm32-unknown-unknown > "$W/log" 2>&1
else RUSTC_BOOTSTRAP=1 cargo build --release -Zbuild-std=core,alloc --target wasm32-unknown-unknown > "$W/log" 2>&1; fi || { tail -20 "$W/log"; echo "the source does not build"; exit 2; }
found=; n=0
while read -r f; do
  h=$("$Q" about --wasm "$f" 2>/dev/null | sed -n 's/^SHA3-256 of the code: //p'); [ -n "$h" ] || continue; n=$((n+1)); echo "  $h  $(basename "$f")"
  [ "$h" = "$want" ] && found=$(basename "$f")
done < <(find . "${CARGO_TARGET_DIR:-./target}" -path '*/deps' -prune -o -name '*.wasm' -print 2>/dev/null | sort -u)
[ $n -gt 0 ] || { echo "the build made no contract file, or qchain is missing (QCHAIN=<path>)"; exit 2; }
echo "on the chain: $want"
admin=$(field admin); [ -z "$admin" ] || echo "NOTE: $admin can replace this code at any time. What is compared here is the code of this moment."
if [ -n "$found" ]; then echo "THE SAME: $ADDR has exactly the code of $found"; else
  echo "DIFFERENT: the source gives another code. That proves nothing bad yet: another compiler version does it, too (SOURCE_CHECK.md)."; exit 1; fi
