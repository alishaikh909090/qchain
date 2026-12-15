#!/usr/bin/env bash
# Live anchor workflow: get a checkpoint payload, wrap it in a Bitcoin-format transaction,
# verify it against the chain, show a tampered anchor being caught, restart with checkpoints.txt.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
FAILED=0
cd "$(dirname "$0")"
cargo build --release -q || exit 1
B=./target/release/qchain; D=net
rm -rf $D; pkill -f "qchain node" 2>/dev/null; sleep 0.5
hr() { echo; echo "=== $* ==="; }
$B init --plaintext --dir $D --validators 4 --wallets alice >/dev/null
$B node --dir $D --key val0 --listen 127.0.0.1:9100 > $D/log0.txt 2>&1 &
for i in 1 2 3; do $B node --dir $D --key val$i --listen 127.0.0.1:910$i --seeds 127.0.0.1:9100 > $D/log$i.txt 2>&1 & done
hr "1. run until height 25"
until [ "$($B status --dir $D --node 127.0.0.1:9100 | sed -n 's/.*height=\([0-9]*\).*/\1/p')" -ge 25 ] 2>/dev/null; do sleep 1; done
$B status --dir $D --node 127.0.0.1:9100
hr "2. latest checkpoint -> OP_RETURN payload"
OUT=$($B checkpoint --dir $D --node 127.0.0.1:9100); echo "$OUT" | head -3
PAYLOAD=$(echo "$OUT" | sed -n 's/^OP_RETURN payload.*: //p')
LINE=$(echo "$OUT" | tail -1 | sed 's/^ *//')
mkraw() { python3 -c "
d=bytes.fromhex('$1')
t=bytes([2,0,0,0,1])+bytes([7]*32)+bytes([0,0,0,0,0,255,255,255,255])+bytes([1,0,0,0,0,0,0,0,0])
s=bytes([0x6a,len(d)])+d
print((t+bytes([len(s)])+s+bytes(4)).hex())"; }
hr "3. as a Bitcoin transaction (format bitcoin-cli produces); verify against the chain"
RAW=$(mkraw $PAYLOAD); echo "raw tx: ${RAW:0:60}..."
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $RAW; rc=$?
[ $rc = 0 ] || { echo "FAIL: genuine anchor not accepted (exit $rc)"; FAILED=1; }
hr "3b. Bitcoin confirmation proof (SPV), checked against a block mined by an independent Python encoder"
python3 tools/regtest_proof.py $RAW $D/proof.hex $D/headers.txt 6
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $RAW --proof @$D/proof.hex --headers $D/headers.txt --network regtest; rc=$?
[ $rc = 0 ] || { echo "FAIL: genuine SPV proof not accepted (exit $rc)"; FAILED=1; }
echo "   ...asking for more confirmations than the proof has:"
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $RAW --proof @$D/proof.hex --headers $D/headers.txt --network regtest --min-confirmations 7; rc=$?
[ $rc = 1 ] || { echo "FAIL: too few confirmations not refused (exit $rc)"; FAILED=1; }
echo "   ...the same regtest-difficulty headers presented as mainnet:"
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $RAW --proof @$D/proof.hex --headers $D/headers.txt --network mainnet; rc=$?
[ $rc = 1 ] || { echo "FAIL: regtest headers accepted as mainnet (exit $rc)"; FAILED=1; }
echo "   ...a header removed from the middle of the chain:"
sed 3d $D/headers.txt > $D/headers_gap.txt
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $RAW --proof @$D/proof.hex --headers $D/headers_gap.txt --network regtest; rc=$?
[ $rc = 1 ] || { echo "FAIL: broken header chain not refused (exit $rc)"; FAILED=1; }
echo "   ...a proof for a different transaction (the tampered one below):"
BADRAW=$(mkraw "${PAYLOAD:0:94}$( [ "${PAYLOAD:94:2}" = ff ] && echo 00 || echo ff)")
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $BADRAW --proof @$D/proof.hex --headers $D/headers.txt --network regtest; rc=$?
[ $rc = 1 ] || { echo "FAIL: proof accepted for another transaction (exit $rc)"; FAILED=1; }
hr "4. a tampered anchor (one wrong byte in the hash) is caught"
# payload = "QCH2"(4) | chain id(4) | height(8) | block hash(32): change the last hash byte
BAD="${PAYLOAD:0:94}$( [ "${PAYLOAD:94:2}" = ff ] && echo 00 || echo ff)"
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $(mkraw $BAD); rc=$?
[ $rc = 1 ] || { echo "FAIL: tampered anchor not reported as mismatch (exit $rc)"; FAILED=1; }
echo "   ...and an anchor for a height the node has not reached yet:"
FUT="${PAYLOAD:0:16}00000000000f4240${PAYLOAD:32}"
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $(mkraw $FUT); rc=$?
[ $rc = 3 ] || { echo "FAIL: future anchor not reported as unknown (exit $rc)"; FAILED=1; }
hr "5. a Bitcoin transaction with no qchain data"
$B verify-anchor --dir $D --node 127.0.0.1:9101 --txhex $(mkraw 68656c6c6f); rc=$?
[ $rc = 1 ] || { echo "FAIL: transaction without anchor not refused (exit $rc)"; FAILED=1; }
hr "6. node restarts with checkpoints.txt: loads it and keeps running"
echo "$LINE" > $D/checkpoints.txt; cat $D/checkpoints.txt
pkill -f "qchain node"; sleep 1
$B node --dir $D --key val0 --listen 127.0.0.1:9100 > $D/log0b.txt 2>&1 &
for i in 1 2 3; do $B node --dir $D --key val$i --listen 127.0.0.1:910$i --seeds 127.0.0.1:9100 > $D/log${i}b.txt 2>&1 & done
sleep 8; grep -h "checkpoints loaded" $D/log0b.txt || { echo "FAIL: checkpoint file not loaded"; FAILED=1; }
$B status --dir $D --node 127.0.0.1:9100 || { echo "FAIL: node not running after restart"; FAILED=1; }
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL ANCHOR CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
