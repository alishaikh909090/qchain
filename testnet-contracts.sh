#!/usr/bin/env bash
# Live smart contracts (protocol 3, or another with QCHAIN_NEW_CHAIN_PROTOCOL) on a 4-validator network: deploy a token, move tokens, read
# them for free, see a failing call keep only its fee, park real coins in a contract and take them
# back, let one contract call another, upgrade a contract as its admin, and check every node
# computed the same state (they would stop finalizing otherwise). Then a standard token, a multisig, a time lock,
# an escrow, a collection of things that exist once, and an exchange.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
FAILED=0
ok() { echo "  PASS: $*"; }
bad() { echo "  FAIL: $*"; FAILED=1; }
cd "$(dirname "$0")"
cargo build --release -q || exit 1
B=./target/release/qchain; D=net
W=contracts/build
rm -rf $D; pkill -f "qchain node" 2>/dev/null; sleep 0.5
hr() { echo; echo "=== $* ==="; }
N() { echo 127.0.0.1:$((9100+$1)); }
H() { echo 127.0.0.1:$((8080+$1)); }
$B init --plaintext --dir $D --validators 4 --wallets alice,bob >/dev/null
$B node --dir $D --key val0 --listen $(N 0) --http $(H 0) > $D/log0.txt 2>&1 &
for i in 1 2 3; do $B node --dir $D --key val$i --listen $(N $i) --seeds $(N 0) > $D/log$i.txt 2>&1 & done
sleep 6
COIN=$(curl -s http://$(H 0)/api/status | grep -o '"coin":[0-9]*' | cut -d: -f2); [ $COIN = 1 ] && FEE=2 || FEE=$((4 * COIN)) # units in a coin, and what a call costs if nobody says how much gas
bal() { $B balance --dir $D --node $(N 0) --who $1 | sed -n 's/.*balance=\([0-9.]*\).*/\1/p' | awk -v c=$COIN '{printf "%.0f\n", $1 * c}'; }

hr "1. alice deploys a token: 1,000,000 QTK, all hers"
o=$($B deploy --dir $D --node $(N 1) --from alice --wasm $W/token.wasm --arg u64:1000000 --arg str:QTK --name qtk); echo "$o"
echo "$o" | grep -q "contract SUCCEEDED" && [ -f $D/contracts/qtk ] && ok "deployed at $(cat $D/contracts/qtk)" || bad "deploy failed"
o=$($B view --dir $D --node $(N 2) --contract qtk --method name); echo "$o"
echo "$o" | grep -q '"QTK"' && ok "any node answers a free read" || bad "view name"

hr "2. alice sends bob 250,000 QTK"
o=$($B call --dir $D --node $(N 0) --from alice --contract qtk --method transfer --arg addr:bob --arg u64:250000); echo "$o"
echo "$o" | grep -q "event Transfer" && ok "transfer event" || bad "no transfer event"
a=$($B view --dir $D --node $(N 3) --contract qtk --method balance_of --arg addr:alice)
b=$($B view --dir $D --node $(N 1) --contract qtk --method balance_of --arg addr:bob)
echo "$a"; echo "$b"
echo "$a" | grep -q "u64: 750000" && echo "$b" | grep -q "u64: 250000" && ok "balances 750000 / 250000 on two other nodes" || bad "token balances"

hr "3. bob tries to send 300,000 (he has 250,000): the call fails, only the fee is paid"
b1=$(bal bob)
o=$($B call --dir $D --node $(N 0) --from bob --contract qtk --method transfer --arg addr:alice --arg u64:300000); echo "$o"
b2=$(bal bob)
echo "$o" | grep -q "FAILED: abort: insufficient token balance" && ok "refused by the contract" || bad "overdraft not refused"
[ $((b1 - b2)) = $FEE ] && ok "bob paid exactly the fee ($FEE units)" || bad "bob paid $((b1 - b2))"
b=$($B view --dir $D --node $(N 0) --contract qtk --method balance_of --arg addr:bob); echo "$b"
echo "$b" | grep -q "u64: 250000" && ok "token balance unchanged" || bad "failed call changed state"

hr "4. a contract holding real coins: bob deposits 5,000 into a piggy bank, takes 2,000 back"
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/piggybank.wasm --name piggy | grep -E "SUCCEEDED|FAILED"
b1=$(bal bob)
$B call --dir $D --node $(N 0) --from bob --contract piggy --method deposit --amount 5000 | grep -E "SUCCEEDED|FAILED|event"
$B call --dir $D --node $(N 0) --from bob --contract piggy --method withdraw --arg coins:2000 | grep -E "SUCCEEDED|FAILED|event"
b2=$(bal bob)
pb=$(curl -s http://$(H 0)/api/contract/$(cat $D/contracts/piggy)); echo "$pb"
echo "$pb" | grep -q "\"balance\":$((3000 * COIN))\b" && ok "contract holds 3000 coins" || bad "contract balance"
# from protocol 5 on also a deposit for his entry: 64, the key and the value are 106 bytes, a thousandth of a coin each
[ $((b1 - b2)) = $((3000 * COIN + 2 * FEE + 106 * (COIN / 1000))) ] && ok "bob: -5000 +2000, two fees and a deposit" || bad "bob changed by $((b1 - b2))"
o=$($B call --dir $D --node $(N 0) --from alice --contract piggy --method withdraw --arg u64:1); echo "$o" | grep -E "FAILED"
echo "$o" | grep -q "FAILED" && ok "alice cannot take bob's coins" || bad "alice took bob's coins"

hr "5. receipts and contract data through the HTTP API"
id=$(curl -s "http://$(H 0)/api/account/$(cat $D/contracts/qtk)/txs" | grep -o '"id":"[0-9a-f]*"' | head -1 | cut -d'"' -f4)
r=$(curl -s http://$(H 0)/api/receipt/$id); echo "$r"
echo "$r" | grep -q '"ok":' && ok "receipt served" || bad "no receipt"
v=$(curl -s -X POST http://$(H 0)/api/view -d "{\"contract\":\"$(cat $D/contracts/qtk)\",\"method\":\"total_supply\"}"); echo "$v"
echo "$v" | grep -q '"return":"40420f0000000000"' && ok "view over HTTP: total supply 1000000" || bad "http view"

hr "6. contracts calling contracts: a dripper pays out tokens by calling the token"
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/dripper.wasm --arg addr:$(cat $D/contracts/qtk) --name drip | grep -E "SUCCEEDED|FAILED"
$B call --dir $D --node $(N 0) --from alice --contract qtk --method transfer --arg addr:$(cat $D/contracts/drip) --arg u64:1000 | grep -E "SUCCEEDED|FAILED"
o=$($B call --dir $D --node $(N 2) --from bob --contract drip --method drip); echo "$o"
echo "$o" | grep -q "contract SUCCEEDED" && echo "$o" | grep -q "event Transfer" && echo "$o" | grep -q "event Drip" && ok "dripper called the token (both events)" || bad "drip failed"
b=$($B view --dir $D --node $(N 1) --contract qtk --method balance_of --arg addr:bob); echo "$b"
echo "$b" | grep -q "u64: 250100" && ok "bob got 100 QTK from the dripper" || bad "bob's tokens"
l=$($B view --dir $D --node $(N 3) --contract drip --method left); echo "$l"
echo "$l" | grep -q "u64: 900" && ok "read-only call through two contracts: 900 left" || bad "dripper balance"
o=$($B call --dir $D --node $(N 0) --from bob --contract drip --method drip); echo "$o" | grep FAILED
echo "$o" | grep -q "already dripped" && ok "second drip refused" || bad "dripped twice"

hr "7. upgrades: only the admin can replace a contract's code, and the storage stays"
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/counter.wasm --admin alice --name ctr | grep -E "SUCCEEDED|upgradeable"
$B call --dir $D --node $(N 0) --from bob --contract ctr --method increment | grep -E "SUCCEEDED|FAILED"
$B call --dir $D --node $(N 0) --from bob --contract ctr --method increment | grep -E "SUCCEEDED|FAILED"
o=$($B upgrade --dir $D --node $(N 1) --from bob --contract ctr --wasm $W/counter_v2.wasm 2>&1); echo "$o" | head -2
echo "$o" | grep -q "NotAdmin" && ok "bob (not the admin) is refused" || bad "bob could upgrade"
o=$($B upgrade --dir $D --node $(N 1) --from alice --contract ctr --wasm $W/counter_v2.wasm); echo "$o"
echo "$o" | grep -q "contract SUCCEEDED" && echo "$o" | grep -q "event Migrated" && ok "alice upgraded it (migrate ran)" || bad "upgrade failed"
o=$($B call --dir $D --node $(N 2) --from bob --contract ctr --method add --arg u64:5); echo "$o" | grep returned
echo "$o" | grep -q "u64: 7" && ok "new method works on the old count (2 + 5 = 7)" || bad "storage lost or method missing"
$B set-admin --dir $D --node $(N 0) --from alice --contract ctr --admin none | grep -E "FINALIZED|rejected"
o=$($B upgrade --dir $D --node $(N 0) --from alice --contract ctr --wasm $W/counter.wasm 2>&1)
echo "$o" | grep -q "NotAdmin" && ok "after giving up the admin role nobody can upgrade" || bad "still upgradeable"
curl -s http://$(H 0)/api/contract/$(cat $D/contracts/ctr) | grep -q '"admin":null' && ok "explorer API shows it immutable" || bad "admin still set"

hr "8. a token of the standard (QTS-1): decimals, an allowance, minting"
o=$($B deploy --dir $D --node $(N 0) --from alice --wasm $W/standard_token.wasm --arg u64:100000 --arg u64:2 --arg u64:1 --arg "str:RUPI Digital Rupi" --name rupi); echo "$o"
echo "$o" | grep -q "contract SUCCEEDED" && ok "deployed with the default gas" || bad "standard token"
$B view --dir $D --node $(N 1) --contract rupi --method standard | grep -q '"QTS-1"' && ok "it says QTS-1" || bad "standard"
$B call --dir $D --node $(N 0) --from alice --contract rupi --method approve --arg addr:bob --arg u64:0 --arg u64:500 | grep -E "SUCCEEDED|FAILED"
o=$($B call --dir $D --node $(N 1) --from bob --contract rupi --method transfer_from --arg addr:alice --arg addr:bob --arg u64:400); echo "$o" | grep -E "SUCCEEDED|FAILED"
o=$($B call --dir $D --node $(N 1) --from alice --contract rupi --method approve --arg addr:bob --arg u64:500 --arg u64:50); echo "$o" | grep -E "SUCCEEDED|FAILED"
echo "$o" | grep -q "the allowance is not what you think it is" && ok "bob took 400 first, so changing 500 to 50 is refused" || bad "approve race"
o=$($B call --dir $D --node $(N 2) --from bob --contract rupi --method mint --arg addr:bob --arg u64:1); echo "$o" | grep -q "only the owner" && ok "bob cannot mint" || bad "bob minted"
t=$(curl -s "http://$(H 0)/api/token/$(cat $D/contracts/rupi)?holder=$(curl -s http://$(H 0)/api/token/$(cat $D/contracts/rupi)/transfers | grep -o '"to":"[0-9a-f]*"' | head -1 | cut -d'"' -f4)"); echo "$t"
echo "$t" | grep -q '"balance":"400"' && echo "$t" | grep -q '"symbol":"RUPI"' && ok "the API: RUPI, bob has 4.00" || bad "token API"

hr "9. a multisig: 2 of 3 must agree before it pays"
C() { $B call --dir $D --node $(N $((RANDOM % 4))) --from $1 --contract $2 --method $3 "${@:4}"; }
o=$($B deploy --dir $D --node $(N 0) --from alice --wasm $W/multisig.wasm --arg u64:2 --arg addr:alice --arg addr:bob --arg addr:val1 --name safe); echo "$o" | grep -E "SUCCEEDED|FAILED"
SAFE=$(cat $D/contracts/safe); $B send --dir $D --node $(N 0) --from alice --to $SAFE --amount 900 | grep -E "FINAL|rejected"
C alice safe propose_pay --arg addr:val2 --arg coins:700 | grep -E "SUCCEEDED|FAILED"
o=$(C alice safe execute --arg u64:0); echo "$o" | grep -q "not enough owners have approved it" && ok "alice alone cannot pay" || bad "one signature was enough: $o"
seen=$($B view --dir $D --node $(N 2) --contract safe --method proposal --arg u64:0 | grep -oE '[0-9a-f]{64,}' | head -1 | cut -c1-64); echo "digest bob sees: $seen"
o=$(C bob safe approve --arg u64:0 --arg hex:$(echo "$seen" | tr 0-9a-f 1-9a-f0)); echo "$o" | grep -q "not the proposal you were shown" && ok "an approval of something else is refused" || bad "wrong digest: $o"
C bob safe approve --arg u64:0 --arg hex:$seen | grep -E "SUCCEEDED|FAILED"
v=$(bal val2); C bob safe execute --arg u64:0 | grep -E "SUCCEEDED|FAILED"; [ $(( $(bal val2) - v )) -ge $((700 * COIN)) ] && [ "$(curl -s http://$(H 0)/api/account/$SAFE | grep -o '"balance":[0-9]*')" = "\"balance\":$((200 * COIN))" ] && ok "alice and bob together: 700 paid, 200 left" || bad "multisig payment"
o=$(C alice safe execute --arg u64:0); echo "$o" | grep -q "no such open proposal" && ok "it cannot be paid twice" || bad "paid twice: $o"

hr "10. a time lock: coins that bob gets later"
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/timelock.wasm --name lock | grep -E "SUCCEEDED|FAILED"
e=$(( $(curl -s http://$(H 0)/api/status | grep -o '"height":[0-9]*' | cut -d: -f2) + 12 ))
$B call --dir $D --node $(N 0) --from alice --contract lock --method lock_coins --amount 300 --arg addr:bob --arg u64:$e --arg u64:$e --arg u64:$e --arg u64:0 | grep -E "SUCCEEDED|FAILED"
o=$(C bob lock claim --arg u64:0); echo "$o" | grep -q "nothing can be taken yet" && ok "before block $e: nothing" || bad "too early: $o"
while [ $(curl -s http://$(H 0)/api/status | grep -o '"height":[0-9]*' | cut -d: -f2) -lt $e ]; do sleep 1; done
b1=$(bal bob); C bob lock claim --arg u64:0 | grep -E "SUCCEEDED|FAILED"; [ $(( $(bal bob) - b1 )) = $((300 * COIN - FEE)) ] && ok "from block $e on: 300, less the fee" || bad "bob got $(( $(bal bob) - b1 ))"

hr "11. an escrow: alice buys from bob, val2 decides if they do not agree"
NONE=$(printf '0%.0s' $(seq 64)); FAR=$(( $(curl -s http://$(H 0)/api/status | grep -o '"height":[0-9]*' | cut -d: -f2) + 5000 ))
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/escrow.wasm --name escrow | grep -E "SUCCEEDED|FAILED"
buy() { C alice escrow open --amount 500 --arg hex:$NONE --arg coins:500 --arg addr:bob --arg addr:val2 --arg hex:$(printf '%064d' 7) --arg u64:$FAR --arg u64:1000; }
digest() { $B view --dir $D --node $(N 2) --contract escrow --method deal --arg u64:$1 | grep -oE '[0-9a-f]{64,}' | head -1 | cut -c1-64; }
buy | grep -E "SUCCEEDED|FAILED"
o=$(C alice escrow release --arg u64:0); echo "$o" | grep -q "the seller has not accepted it" && ok "nothing is paid before bob agrees" || bad "paid early: $o"
C bob escrow accept --arg u64:0 --arg hex:$(digest 0) | grep -E "SUCCEEDED|FAILED"
o=$(C alice escrow cancel --arg u64:0); echo "$o" | grep -q "the seller has accepted it" && ok "alice cannot take it back any more" || bad "taken back: $o"
o=$(C bob escrow claim --arg u64:0); echo "$o" | grep -q "the buyer still has time" && ok "bob cannot take it either" || bad "taken: $o"
b1=$(bal bob); C alice escrow release --arg u64:0 | grep -E "SUCCEEDED|FAILED"; [ $(( $(bal bob) - b1 )) = $((500 * COIN)) ] && ok "alice is satisfied: bob has his 500" || bad "bob got $(( $(bal bob) - b1 ))"
buy | grep -E "SUCCEEDED|FAILED"; C bob escrow accept --arg u64:1 --arg hex:$(digest 1) | grep -E "SUCCEEDED|FAILED"
C alice escrow dispute --arg u64:1 | grep -E "SUCCEEDED|FAILED"
o=$(C bob escrow decide --arg u64:1 --arg u64:500); echo "$o" | grep -q "only the arbiter can do this" && ok "bob cannot decide for himself" || bad "bob decided: $o"
b1=$(bal bob); a1=$(bal alice); C val2 escrow decide --arg u64:1 --arg coins:200 | grep -E "SUCCEEDED|FAILED"
[ "$(( $(bal bob) - b1 )) $(( $(bal alice) - a1 ))" = "$((200 * COIN)) $((300 * COIN + 274 * (COIN / 1000)))" ] && ok "the arbiter splits it: 200 for bob, 300 back to alice (and her deposit)" || bad "split $(( $(bal bob) - b1 )) $(( $(bal alice) - a1 ))"

hr "12. a collection: things that exist once"
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/collection.wasm --arg u64:2 --arg "str:BIRD Two Birds" --name birds | grep -E "SUCCEEDED|FAILED"
C alice birds mint --arg addr:bob --arg hex:$(printf '%064d' 1) --arg str:https://example.org/1.png | grep -E "SUCCEEDED|FAILED"
o=$(C bob birds mint --arg addr:bob --arg hex:$(printf '%064d' 2)); echo "$o" | grep -q "only the owner can do this" && ok "bob cannot make one" || bad "bob made one: $o"
o=$(C alice birds transfer --arg addr:alice --arg u64:0); echo "$o" | grep -q "it belongs to somebody else" && ok "alice cannot take bob's, although she made it" || bad "taken: $o"
C bob birds transfer --arg addr:alice --arg u64:0 | grep -E "SUCCEEDED|FAILED"
C alice birds mint --arg addr:bob --arg hex:$(printf '%064d' 2) | grep -E "SUCCEEDED|FAILED"
o=$(C alice birds mint --arg addr:bob --arg hex:$(printf '%064d' 3)); echo "$o" | grep -q "all items of this collection were made" && ok "two were promised, there is no third" || bad "a third: $o"

hr "13. an exchange: coins against the token of section 8"
TOK=$(cat $D/contracts/rupi)
$B deploy --dir $D --node $(N 0) --from alice --wasm $W/exchange.wasm --arg hex:$NONE --arg hex:$TOK --arg "str:LP Rupi Pool" --name swap | grep -E "SUCCEEDED|FAILED"
C alice rupi approve --arg addr:$(cat $D/contracts/swap) --arg u64:0 --arg u64:50000 | grep -E "SUCCEEDED|FAILED"
C alice swap add --amount 10000 --arg coins:10000 --arg u64:50000 --arg u64:0 --arg u64:$FAR | grep -E "SUCCEEDED|FAILED"
R() { $B view --dir $D --node $(N 1) --contract rupi --method balance_of --arg addr:$1 | sed -n 's/.*u64: \([0-9]*\).*/\1/p' | head -1; }
o=$(C bob swap swap --amount 1000 --arg u64:0 --arg coins:1000 --arg u64:4534 --arg u64:$FAR); echo "$o" | grep -q "less than you asked for" && ok "bob names the least he accepts, and it is kept" || bad "sold for less: $o"
t1=$(R bob); C bob swap swap --amount 1000 --arg u64:0 --arg coins:1000 --arg u64:4533 --arg u64:$FAR | grep -E "SUCCEEDED|FAILED"
[ $(( $(R bob) - t1 )) = 4533 ] && ok "1,000 coins bought 45.33 RUPI" || bad "bob got $(( $(R bob) - t1 ))"
o=$($B view --dir $D --node $(N 3) --contract swap --method quote --arg u64:0 --arg coins:1000); echo "$o" | grep -q "u64: 3778" && ok "the next 1,000 would buy less: 37.78" || bad "quote: $o"

hr "14. every validator agrees (same height, same state root)"
sleep 3
for i in 0 1 2 3; do $B status --dir $D --node $(N $i); done | tee $D/st.txt
[ $(awk '{print $3}' $D/st.txt | sort -u | wc -l) -le 2 ] && ok "all nodes finalizing together" || bad "nodes diverged"
grep -h "REJECT block\|BadStateRoot" $D/log*.txt && bad "a node rejected a block" || ok "no node rejected a block"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
