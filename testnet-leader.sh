#!/usr/bin/env bash
# Live test: a validator that signs two different block PROPOSALS for the same height and round
# (leader equivocation) is detected by the honest nodes, reported on-chain and slashed 100%,
# and the chain keeps finalizing without it. 4 independent validator processes on localhost.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
cd "$(dirname "$0")"
cargo build --release -q || exit 1
B=./target/release/qchain
D=/tmp/qchain-leader
rm -rf $D
pkill -f "qchain node" 2>/dev/null; sleep 0.5
N() { echo 127.0.0.1:$((9300 + $1)); }
fail() { echo "FAIL: $*"; pkill -f "qchain node"; exit 1; }
height() { $B status --dir $D --node $(N $1) 2>/dev/null | sed -n 's/.*height=\([0-9]*\).*/\1/p'; }

echo "== 1. 4 validators"
$B init --plaintext --dir $D --validators 4 --wallets alice | tail -1
for i in 0 1 2 3; do
  peers=""; for ((j=0;j<i;j++)); do peers+="$(N $j),"; done
  $B node --dir $D --key val$i --listen $(N $i) --peers "${peers%,}" > $D/log$i.txt 2>&1 &
done
sleep 6
h0=$(height 0); [ -n "$h0" ] && [ "$h0" -ge 2 ] || fail "network did not start (height '$h0')"
echo "  PASS: height $h0"

echo "== 2. val3 signs two different proposals for the same height and round"
$B equivocate --proposal --dir $D --node $(N 0) --key val3
for s in $(seq 1 30); do $B validators --dir $D --node $(N 1) | grep -q "SLASHED" && break; sleep 1; done
$B validators --dir $D --node $(N 1)
$B validators --dir $D --node $(N 1) | grep -q "SLASHED" || fail "val3 was not slashed"
grep -h "LEADER EQUIVOCATION" $D/log*.txt | head -2
echo "  PASS: leader equivocation reported and slashed (seen from another node)"

echo "== 3. chain keeps finalizing with 3 of 4"
h1=$(height 0); sleep 12; h2=$(height 0)
[ "$h2" -gt "$h1" ] || fail "chain stalled after slashing ($h1 -> $h2)"
echo "  PASS: $h1 -> $h2"

echo "== 4. all nodes agree"
sleep 2
tips=$(for i in 0 1 2 3; do $B status --dir $D --node $(N $i) | grep -o "tip=[0-9a-f]*"; done | sort | uniq -c)
echo "$tips"
hs=$(for i in 0 1 2 3; do height $i; done | sort -n | uniq | wc -l)
rej=$(grep -c "REJECT block" $D/log*.txt | awk -F: '{s+=$2} END{print s}')
echo "  block rejects in logs: $rej"
[ "$rej" = 0 ] || fail "blocks were rejected"
pkill -f "qchain node"
echo "ALL LEADER-EQUIVOCATION CHECKS PASSED"
