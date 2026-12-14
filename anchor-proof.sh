#!/usr/bin/env bash
# Fetch everything `qchain verify-anchor --proof` needs for a published anchor transaction:
# the raw transaction, its merkle proof, and the block headers from its block up to the tip.
#
#   ./anchor-proof.sh <txid> [mainnet|testnet4|testnet|signet] [out-dir]
#
# The data comes from mempool.space's public API, but it is NOT trusted: qchain checks the
# merkle proof, the header links and the proof-of-work itself. A lying server can only make the
# check fail (or, on mainnet, would have to spend real mining work to fake confirmations).
# With your own Bitcoin Core node instead:
#   bitcoin-cli getrawtransaction <txid>            > tx.hex
#   bitcoin-cli gettxoutproof '["<txid>"]'           > proof.hex
#   for each block from the tx's block to the tip:  bitcoin-cli getblockheader <hash> false >> headers.txt
set -euo pipefail
TXID=${1:?usage: anchor-proof.sh <txid> [network] [out-dir]}
NET=${2:-mainnet}
OUT=${3:-anchor-$TXID}
MAXH=${MAXH:-12}   # headers to fetch (block + confirmations), capped to keep it quick
case "$NET" in
  mainnet) API=https://mempool.space/api ;;
  testnet4) API=https://mempool.space/testnet4/api ;;
  testnet|testnet3) API=https://mempool.space/testnet/api ;;
  signet) API=https://mempool.space/signet/api ;;
  *) echo "unknown network $NET"; exit 2 ;;
esac
mkdir -p "$OUT"
get() { curl -fsS --retry 2 "$API/$1"; }
get "tx/$TXID/hex" > "$OUT/tx.hex"
STATUS=$(get "tx/$TXID/status")
echo "$STATUS" | grep -q '"confirmed":true' || { echo "not confirmed yet: $STATUS"; exit 1; }
HEIGHT=$(echo "$STATUS" | sed -n 's/.*"block_height":\([0-9]*\).*/\1/p')
TIP=$(get "blocks/tip/height")
get "tx/$TXID/merkleblock-proof" > "$OUT/proof.hex"
: > "$OUT/headers.txt"
H=$HEIGHT
while [ "$H" -le "$TIP" ] && [ $((H - HEIGHT)) -lt "$MAXH" ]; do
  HASH=$(get "block-height/$H")
  echo "$(get "block/$HASH/header")  # height $H" >> "$OUT/headers.txt"
  H=$((H + 1))
done
N=$(grep -c . "$OUT/headers.txt")
echo "tx $TXID: block $HEIGHT, tip $TIP, $N headers written to $OUT/"
VN=$NET; [ "$NET" = testnet4 ] && VN=testnet
echo "now run:"
echo "  qchain verify-anchor --node <node> --network $VN --txhex @$OUT/tx.hex --proof @$OUT/proof.hex --headers $OUT/headers.txt"
