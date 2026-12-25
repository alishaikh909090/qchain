#!/usr/bin/env bash
# Live qchain proof-of-stake testnet on localhost:
# transfers, a new validator joins by staking, double-sign slashing, downtime jailing,
# auto-unjail, unbonding, hostile-client attacks, and full agreement across nodes.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
FAILED=0
ok() { echo "  PASS: $*"; }
bad() { echo "  FAIL: $*"; FAILED=1; }
cd "$(dirname "$0")"
cargo build --release -q || exit 1
B=./target/release/qchain
D=net
rm -rf $D
pkill -f "qchain node" 2>/dev/null; sleep 0.5

KEYS=(val0 val1 val2 val3 dave)
port() { echo $((9100 + $1)); }
N() { echo 127.0.0.1:$(port $1); }
start() { # node i dials all lower-numbered nodes
  local peers=""; for ((j=0;j<$1;j++)); do peers+="$(N $j),"; done
  env "${SHIFT[@]}" $B node --dir $D --key ${KEYS[$1]} --listen $(N $1) --peers "${peers%,}" >> $D/log-${KEYS[$1]}.txt 2>&1 &
  echo $! > $D/pid$1
}
# From protocol 5 on jail lasts ten minutes and coins come back after seven days: these nodes stop and go on with clocks that are ahead
SHIFT=(); FAKE=/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1
timed() { [ "${QCHAIN_NEW_CHAIN_PROTOCOL:-3}" -ge 5 ]; }
later() { # later <how much ahead of the real time> <node> ...
  [ -e $FAKE ] || { bad "libfaketime is not installed"; return; }
  SHIFT=(LD_PRELOAD=$FAKE FAKETIME="$1" FAKETIME_DONT_FAKE_MONOTONIC=1); shift
  for i in "$@"; do stop $i; done; sleep 2; for i in "$@"; do start $i; done; sleep 4
}
stop() { kill "$(cat $D/pid$1)" 2>/dev/null; }
hr() { echo; echo "=== $* ==="; }
statusall() { for i in "$@"; do $B status --dir $D --node $(N $i) 2>/dev/null || echo "$(N $i)  DOWN"; done; }
vals() { $B validators --dir $D --node $(N 0); }
waitfor() { # waitfor <pattern> <seconds>
  for ((s=0;s<$2;s++)); do vals | grep -q "$1" && return 0; sleep 1; done; echo "  (timed out waiting for: $1)"; return 1; }

hr "1. genesis: 4 validators x 100k stake"
$B init --plaintext --dir $D --validators 4 --wallets alice,bob,carol,dave
for i in 0 1 2 3; do start $i; done
sleep 4
statusall 0 1 2 3

hr "2. transfers"
for args in "0 alice bob 1000" "2 bob carol 250"; do set -- $args
  out=$($B send --dir $D --node $(N $1) --from $2 --to $3 --amount $4); echo "$out"
  echo "$out" | grep -q FINALIZED && ok "$2 -> $3 final" || bad "$2 -> $3 not final"
done

hr "3. dave joins: stakes 150k and starts a node"
$B stake --dir $D --node $(N 1) --from dave --amount 150000
start 4; sleep 4
vals
waitfor "dave.*active" 20 && ok "dave is an active validator" || bad "dave did not become active"
$B send --dir $D --node $(N 4) --from carol --to alice --amount 77
grep -h "FINAL" $D/log-val0.txt | tail -1

hr "4. val3 double-signs  ->  network detects it, submits evidence, slashes 100%"
$B equivocate --dir $D --node $(N 0) --key val3
waitfor "SLASHED" 20 && ok "double-signer slashed" || bad "val3 not slashed"
vals
grep -h "DOUBLE-SIGN\|SLASHED" $D/log-*.txt | sort -u | head -4
$B balance --dir $D --node $(N 0) --who val0

hr "5. val2 goes offline  ->  jailed once it has missed more than 50 of its last 100 blocks (1% slashed)"
stop 2
$B send --dir $D --node $(N 1) --from alice --to carol --amount 42
waitfor "JAILED" 150 && ok "offline val2 jailed" || bad "val2 not jailed"
vals

hr "6. val2 comes back  ->  syncs, auto-unjails when jail period ends"
timed && later +11m 0 1 3 4
start 2
waitfor "val2.*active" 90 && ok "val2 back and active" || bad "val2 did not return"
vals
grep -h "Unjail\|ACTIVE" $D/log-val2.txt | tail -2

hr "7. dave unstakes 50k  ->  locked for 20 blocks, from protocol 5 on for 7 days (still slashable), then returned"
bal() { $B balance --dir $D --node $(N 0) --who $1 | sed -n 's/.*balance=\([0-9]*\).*/\1/p'; }
d1=$(bal dave)
$B unstake --dir $D --node $(N 4) --from dave --amount 50000
vals | grep -i "unbonding\|dave"
vals | grep -qi unbonding && ok "50000 is unbonding (locked)" || bad "no unbonding entry"
if timed; then
  later +6d 0 1 2 3 4; sleep 8; vals | grep -q unbonding && ok "after six days still locked" || bad "back too early"
  later +8d 0 1 2 3 4
fi
for ((s=0;s<60;s++)); do vals | grep -q unbonding || break; sleep 1; done
d2=$(bal dave); echo "dave balance $d1 -> $d2"
[ $((d2 - d1)) -ge 49999 ] && ok "unbonded coins returned (+$((d2 - d1)), includes block rewards)" || bad "coins not returned ($d1 -> $d2)"

hr "8. hostile client"
r0=$(cat $D/log-*.txt | grep -c "REJECT block")
[ "$r0" = 0 ] && ok "no honest block was rejected before the attack" || bad "$r0 blocks rejected before the attack"
out=$($B attack --dir $D --node $(N 1)); echo "$out"
n=$(echo "$out" | grep -cE "^  [0-9]\. .*-> (rejected|refused)")
[ "$n" = 5 ] && echo "$out" | grep -q UNTOUCHED && ok "all 5 attacks refused, alice untouched" || bad "an attack was not refused ($n/5)"

hr "9. all 5 nodes agree (slashed val3 still runs as a full node)"
sleep 2
statusall 0 1 2 3 4
hs=$(for i in 0 1 2 3 4; do $B status --dir $D --node $(N $i) 2>/dev/null | sed -n 's/.*height=\([0-9]*\).*/\1/p'; done | sort -n)
[ $(echo "$hs" | wc -l) = 5 ] && [ $(( $(echo "$hs" | tail -1) - $(echo "$hs" | head -1) )) -le 2 ] && ok "5 nodes within 2 blocks ($(echo $hs))" || bad "nodes disagree ($(echo $hs))"
rej=$(cat $D/log-*.txt | grep -c "REJECT block"); [ "$rej" = 1 ] && ok "only the attacker's forged block was rejected" || bad "$rej blocks rejected (expected only the attacker's 1)"
for w in alice bob carol dave; do $B balance --dir $D --node $(N 3) --who $w; done

for i in 0 1 2 3 4; do stop $i; done
echo; echo "logs: $D/log-*.txt"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
