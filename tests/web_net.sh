#!/usr/bin/env bash
# A network with people, payments, tokens and contracts for the page tests, then the tests named (from this folder):
#   bash tests/web_net.sh explorer_ui.py wallet_ui.py       keep it running to look at it: KEEP=1 (http://127.0.0.1:8590)
# under the draft of protocol 4: PROTOCOL=4
# other ports, to run beside another one: HTTP=8591 P=969 (the nodes then listen on 9690 to 9693)
set -u
cd "$(dirname "$0")/.."; B=${B:-$PWD/target/release/qchain}; D=$(mktemp -d /tmp/qchain-web-XXXX); BAD=0; HTTP=${HTTP:-8590}; P=${P:-959}
export QCHAIN_IDLE_BLOCK_MS=2500
trap '[ -n "${KEEP:-}" ] || { kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; rm -rf "$D"; }' EXIT
"$B" init --plaintext --protocol "${PROTOCOL:-3}" --dir "$D" --validators 4 --wallets faucet,alice,bob,carol,dave > "$D/init.txt" || exit 1
n() { "$B" node --dir "$D" --key "val$1" --listen "127.0.0.1:$P$1" --seeds "127.0.0.1:${P}0,127.0.0.1:${P}1" "${@:2}" > "$D/log$1.txt" 2>&1 & }
n 0 --http "127.0.0.1:$HTTP" --faucet faucet --role rpc; n 1; n 2; n 3; sleep 6
T=(--dir "$D" --node "127.0.0.1:${P}0")
{
  for i in 1 2 3; do
    "$B" send "${T[@]}" --from alice --to bob --amount $((i * 1250)); "$B" send "${T[@]}" --from bob --to carol --amount $((i * 300))
  done
  "$B" deploy "${T[@]}" --from alice --wasm contracts/build/token.wasm --arg u64:1000000 --arg str:QTK --name qtk
  "$B" call "${T[@]}" --from alice --contract qtk --method transfer --arg addr:bob --arg u64:250
  "$B" call "${T[@]}" --from bob --contract qtk --method transfer --arg addr:carol --arg u64:99999   # fails: not enough tokens
  "$B" deploy "${T[@]}" --from bob --wasm contracts/build/counter.wasm --admin bob --name ctr
  "$B" call "${T[@]}" --from bob --contract ctr --method increment
  "$B" loadtest "${T[@]}" --from alice --txs 300
  # tokens of the standard: one that is used, and one with the same symbol that somebody sends to everybody
  "$B" deploy "${T[@]}" --from alice --wasm contracts/build/standard_token.wasm --arg u64:100000000 --arg u64:2 --arg u64:1 --arg 'str:RUPI Digital Rupi' --name rupi
  "$B" call "${T[@]}" --from alice --contract rupi --method transfer --arg addr:bob --arg u64:125050
  "$B" call "${T[@]}" --from bob --contract rupi --method transfer --arg addr:carol --arg u64:5000
  "$B" call "${T[@]}" --from alice --contract rupi --method mint --arg addr:dave --arg u64:777
  "$B" call "${T[@]}" --from bob --contract rupi --method burn --arg u64:50
  "$B" deploy "${T[@]}" --from carol --wasm contracts/build/standard_token.wasm --arg u64:900 --arg u64:0 --arg u64:0 --arg 'str:RUPI Digital Rupi' --name copy
  "$B" call "${T[@]}" --from carol --contract copy --method transfer --arg addr:bob --arg u64:900
  # a shared wallet that its maker could replace
  "$B" deploy "${T[@]}" --from carol --wasm contracts/build/multisig.wasm --admin carol --arg u64:1 --arg addr:carol --arg addr:bob --name trap
  # a contract that tries to be HTML
  "$B" deploy "${T[@]}" --from carol --wasm contracts/build/token.wasm --arg u64:5 --arg 'str:<img src=x onerror=BAD=1>' --name evil
  "$B" call "${T[@]}" --from carol --contract evil --method '<img src=x onerror=BAD=1>'
  "$B" call "${T[@]}" --from carol --contract evil --method name
} > "$D/setup.txt" 2>&1
for t in "$@"; do
  API=http://127.0.0.1:$HTTP NODE=127.0.0.1:${P}0 DIR=$D B=$B timeout 300 python3 "tests/$t" || { echo "  FAIL: $t"; BAD=1; }
done
[ -z "${KEEP:-}" ] || echo "running: http://127.0.0.1:$HTTP, files in $D"
[ $BAD = 0 ] && echo "WEB PAGES: ALL PASS" || { echo "WEB PAGES: FAILED"; exit 1; }
