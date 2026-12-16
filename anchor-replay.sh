#!/usr/bin/env bash
# Re-check qchain's first public Bitcoin anchor yourself, offline:
#   - replays the anchored qchain network (tests/fixtures/chain-v0.15.1: genesis + blocks, public data only)
#     in a fresh observer node with a throwaway key,
#   - checks the Bitcoin testnet4 transaction fff94e32...348c against it, with its SPV proof
#     (docs/anchor-testnet4: raw tx, merkle proof, 12 headers from blockstream.info/testnet4/api).
# Nothing here is trusted: the proof and headers are verified by qchain itself.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -euo pipefail
cd "$(dirname "$0")"
Q=./target/release/qchain
[ -x "$Q" ] || cargo build --release -q
D=$(mktemp -d)
trap 'kill $NODE 2>/dev/null || true; rm -rf "$D"' EXIT
cp tests/fixtures/chain-v0.15.1/genesis.bin "$D/"
mkdir -p "$D/node-observer"
cp tests/fixtures/chain-v0.15.1/{blocks.bin,tip.bin} "$D/node-observer/"
$Q keygen --plaintext --dir "$D" --name observer > /dev/null
# the fixture is in the v0.15-v0.20 layout: convert the copy once (v0.21; re-executes and checks every block)
$Q db migrate --dir "$D" --key observer | tail -1
PORT=${PORT:-9390}
$Q node --dir "$D" --key observer --listen 127.0.0.1:$PORT > "$D/log.txt" 2>&1 &
NODE=$!
sleep 4
P=docs/anchor-testnet4
OUT=$($Q verify-anchor --dir "$D" --node 127.0.0.1:$PORT --network testnet \
  --txhex @$P/tx.hex --proof @$P/proof.hex --headers $P/headers.txt)
echo "$OUT"
echo "$OUT" | grep -q '^MATCH' && echo "$OUT" | grep -q 'confirmations' \
  && echo "ANCHOR VERIFIED: qchain block 30 is committed in Bitcoin testnet4 block 166456" \
  || { echo "ANCHOR CHECK FAILED"; exit 1; }
