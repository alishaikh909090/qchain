#!/usr/bin/env bash
# A chain with tokens made by a version that had no token index: the new version makes the index from what is stored, once, and it
# says the same as an index made block by block and as the contracts. Then the old version runs in between and the new one
# notices. Then a node that keeps no indexes.   OLD=<binary of v0.24.1 or before> bash tests/token_index.sh
set -u
cd "$(dirname "$0")/.."; B=${B:-$PWD/target/release/qchain}; D=$(mktemp -d /tmp/qchain-tokidx-XXXX); BAD=0; H=127.0.0.1:8620; P=127.0.0.1:962
export QCHAIN_IDLE_BLOCK_MS=1000
trap 'kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; rm -rf "$D"' EXIT
ok() { echo "  PASS: $*"; }; bad() { echo "  FAIL: $*"; BAD=1; }
up() { # binary, extra arguments of node 0
  local b=$1; shift
  "$b" node --dir "$D" --key val0 --listen ${P}0 --seeds ${P}1,${P}2 --http $H "$@" > "$D/log0.txt" 2>&1 &
  for i in 1 2 3; do "$b" node --dir "$D" --key val$i --listen $P$i --seeds ${P}0,${P}1 > "$D/log$i.txt" 2>&1 & done
  for _ in $(seq 60); do curl -sf http://$H/api/status > "$D/st" && [ "$(jq .height "$D/st")" -gt "${1:+0}0" ] 2>/dev/null && break; sleep 0.5; done; sleep 2
}
down() { kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; }
T=(--dir "$D" --node ${P}0)
call() { "$B" call "${T[@]}" --from "$1" --contract "$2" --method "$3" "${@:4}" | grep -q SUCCEEDED || bad "$*"; }
api() { curl -s "http://$H/api/$1"; }
# everything the index says about these addresses and tokens, without the heights of the answers
said() { for a in "$ALICE" "$BOB" "$TOK" "$OLDT"; do api "account/$a/tokens" | jq -cS 'del(.height)'; api "account/$a/token-transfers" | jq -cS .transfers; api "token/$a/transfers" | jq -cS .transfers; done; }
"$B" init --plaintext --dir "$D" --validators 4 --wallets alice,bob > "$D/init.txt" || exit 1
ALICE=$(awk '/wallet alice/{print $3}' "$D/init.txt"); BOB=$(awk '/wallet bob/{print $3}' "$D/init.txt")

echo "1. $("$OLD" --version): two tokens, seven movements"
up "$OLD"
"$B" deploy "${T[@]}" --from alice --wasm contracts/build/token.wasm --arg u64:1000 --arg str:QTK --name old | grep -q SUCCEEDED || bad deploy
"$B" deploy "${T[@]}" --from alice --wasm contracts/build/standard_token.wasm --arg u64:5000 --arg u64:2 --arg u64:1 --arg 'str:RUPI Rupi' --name std | grep -q SUCCEEDED || bad deploy
OLDT=$(cat "$D/contracts/old"); TOK=$(cat "$D/contracts/std")
call alice old transfer --arg addr:bob --arg u64:10; call alice std transfer --arg addr:bob --arg u64:1050; call bob std transfer --arg addr:alice --arg u64:50
"$B" deploy "${T[@]}" --from alice --wasm contracts/build/piggybank.wasm --name pig | grep -q SUCCEEDED || bad deploy; PIG=$(cat "$D/contracts/pig")
call bob pig deposit --amount 500; call bob pig withdraw --arg u64:100
call alice std mint --arg addr:bob --arg u64:7; call bob std burn --arg u64:7
[ "$(api "account/$BOB/tokens" | jq -r .error)" = "not found" ] && ok "the old version has no such list" || bad "old version: $(api "account/$BOB/tokens")"
down

echo "2. the new version on the same folders"
up "$B"
grep "token index made" "$D/log0.txt" && ok "made from the stored receipts" || bad "no index was made"
[ "$(api "account/$BOB/tokens" | jq -c '[.tokens[]|[.address,.balance,.used_by_holder]]')" = "[[\"$TOK\",\"1000\",true],[\"$OLDT\",\"10\",false]]" ] && ok "bob: 10.00 RUPI and 10 QTK, as the contracts say" || bad "bob: $(api "account/$BOB/tokens")"
[ "$(api "token/$TOK/transfers" | jq '.transfers|length')" = 5 ] && [ "$(api "token/$OLDT/transfers" | jq '.transfers|length')" = 2 ] && ok "7 movements" || bad "movements: $(api "token/$TOK/transfers")"
paid() { api "account/$BOB/contract-payments" | jq -c "[.from_block,[.payments[]|[.from,.to,.amount]]]"; }
F=$(paid | jq ".[0]"); [ "$F" -gt 1 ] && [ "$(paid)" = "[$F,[]]" ] && grep -q "coins that contracts pay are listed from block $F on" "$D/log0.txt" && ok "coins paid by contracts: from block $F on, and it says so" || bad "payments: $(paid)"
call bob pig withdraw --arg u64:50; sleep 1; [ "$(paid)" = "[$F,[[\"$PIG\",\"$BOB\",50]]]" ] && ok "the next one is in the list" || bad "payments: $(paid)"
call bob std transfer --arg addr:alice --arg u64:100   # one more, block by block this time
sleep 1; said > "$D/filled"
down; up "$B"
grep -q "token index made" "$D/log0.txt" && bad "made again although nothing was missing" || ok "not made again at the next start"
said | cmp -s - "$D/filled" && ok "the same after a restart" || bad "another answer after a restart"
down

echo "3. compared with an index made block by block (db rebuild), and db verify"
"$B" db rebuild --dir "$D" --key val0 > "$D/rebuild.txt" 2>&1 || { tail -3 "$D/rebuild.txt"; bad rebuild; }
"$B" db verify --deep --dir "$D" --key val0 > "$D/verify.txt" 2>&1 && ok "$(tail -1 "$D/verify.txt")" || { tail -5 "$D/verify.txt"; bad verify; }
up "$B"; said | cmp - "$D/filled" && ok "identical" || bad "the two indexes differ"
[ "$(paid)" = "[1,[[\"$PIG\",\"$BOB\",50],[\"$PIG\",\"$BOB\",100]]]" ] && ok "after the rebuild all coins paid by contracts are there" || bad "payments: $(paid)"
down

echo "4. the old version runs in between, then the new one again"
up "$OLD"; call alice std transfer --arg addr:bob --arg u64:3; down
"$B" db verify --dir "$D" --key val0 > "$D/verify.txt" 2>&1 && ok "db verify is content with that" || { tail -5 "$D/verify.txt"; bad verify; }
up "$B"
grep -q "token index made" "$D/log0.txt" && [ "$(api "token/$TOK/transfers" | jq -r '.transfers[0].amount')" = 3 ] && ok "it noticed, and the movement is there" || bad "missed: $(api "token/$TOK/transfers")"
down

echo "5. a node without indexes"
up "$B" --role validator
api "account/$BOB/tokens" | grep -q "ask an RPC node" && [ "$(api "token/$TOK?holder=$BOB" | jq -r .token.balance)" = 903 ] && ok "no lists, but one token can be asked for" || bad "$(api "token/$TOK?holder=$BOB")"
[ "$(api "token/$BOB" | jq -r .error)" = "no contract at this address" ] && [ "$(api "token/xyz" | jq -r .error | cut -c1-11)" = "bad address" ] && ok "nonsense is refused" || bad nonsense
down; up "$B" --role rpc
[ "$(api "account/$BOB/tokens" | jq -r '.tokens|length')" = 2 ] && [ "$(api "token/$TOK/transfers" | jq '.transfers|length')" = 7 ] && ok "back to rpc: built again from the blocks" || bad "after the role change: $(api "token/$TOK/transfers")"
grep -h "REJECT block\|BadStateRoot\|panicked" "$D"/log*.txt && bad "a node rejected a block" || ok "no block was rejected"
[ $BAD = 0 ] && echo "TOKEN INDEX: ALL PASS" || { echo "TOKEN INDEX: FAILED"; exit 1; }
