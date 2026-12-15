#!/usr/bin/env bash
# Live delegation: alice and bob back validators without running servers; rewards flow;
# a validator double-signs and its delegator loses her coins too.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
FAILED=0
ok() { echo "  PASS: $*"; }
bad() { echo "  FAIL: $*"; FAILED=1; }
cd "$(dirname "$0")"
cargo build --release -q || exit 1
B=./target/release/qchain; D=net
rm -rf $D; pkill -f "qchain node" 2>/dev/null; sleep 0.5
hr() { echo; echo "=== $* ==="; }
N() { echo 127.0.0.1:$((9100+$1)); }
$B init --plaintext --dir $D --validators 4 --wallets alice,bob >/dev/null
$B node --dir $D --key val0 --listen $(N 0) > $D/log0.txt 2>&1 &
for i in 1 2 3; do $B node --dir $D --key val$i --listen $(N $i) --seeds $(N 0) > $D/log$i.txt 2>&1 & done
sleep 6
hr "1. alice delegates 100000 to val0; bob delegates 60000 to val3 (neither runs a node)"
$B delegate --dir $D --node $(N 1) --from alice --validator val0 --amount 100000
$B delegate --dir $D --node $(N 2) --from bob   --validator val3 --amount 60000
hr "   (validators need a few coins for fees: alice sends 100 each)"
$B send --dir $D --node $(N 1) --from alice --to val0 --amount 100 | tail -1
$B send --dir $D --node $(N 1) --from alice --to val3 --amount 100 | tail -1
$B commission --dir $D --node $(N 3) --from val3 --bps 500
V=$($B validators --dir $D --node $(N 0)); echo "$V"
echo "$V" | grep -q "delegation: alice -> val0 : 100000" && echo "$V" | grep -q "delegation: bob -> val3 : 60000" \
  && ok "both delegations recorded" || bad "delegations missing"
hr "2. a validator can't take its delegators' coins, and commission is capped"
o1=$($B unstake --dir $D --node $(N 0) --from val0 --amount 150000); echo "$o1"
o2=$($B commission --dir $D --node $(N 0) --from val0 --bps 9000); echo "$o2"
echo "$o1" | grep -q "rejected" && echo "$o2" | grep -q "rejected: BadCommission" && ok "both refused" || bad "validator took delegators' coins or set 90%"
hr "3. delegators earn rewards without running a node (protocol 2: collected with a claim)"
bal() { $B balance --dir $D --node $(N 0) --who $1 | sed -n 's/.*balance=\([0-9]*\).*/\1/p'; }
a1=$(bal alice); sleep 30
$B claim --dir $D --node $(N 0) --from alice --validator val0 | tail -1
a2=$(bal alice); echo "alice $a1 -> $a2"
[ "$a2" -gt "$a1" ] && ok "alice earned $((a2 - a1)) without running a node" || bad "no delegator rewards"
hr "4. val3 double-signs; bob, who backed it, loses his delegation too"
$B balance --dir $D --node $(N 0) --who bob
$B equivocate --dir $D --node $(N 0) --key val3
for s in $(seq 1 20); do $B validators --dir $D --node $(N 0) | grep -q SLASHED && break; sleep 1; done
V=$($B validators --dir $D --node $(N 0)); echo "$V"
echo "$V" | grep -q "val3 .*SLASHED" && ok "val3 slashed" || bad "val3 not slashed"
echo "$V" | grep -q "bob -> val3" && bad "bob's delegation survived the slash" || ok "bob's delegation to val3 is gone"
hr "5. alice undelegates half; coins return after the unbonding period"
$B undelegate --dir $D --node $(N 0) --from alice --validator val0 --amount 50000
V=$($B validators --dir $D --node $(N 0) | grep -i "unbonding\|delegation"); echo "$V"
echo "$V" | grep -q "alice -> val0 : 50000" && echo "$V" | grep -q "unbonding: alice 50000" && ok "half undelegated, 50000 unbonding" || bad "undelegation not recorded"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
