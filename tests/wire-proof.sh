#!/usr/bin/env bash
# Run tests/wire_proof.py between two real nodes in three modes and print the evidence.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
cd "$(dirname "$0")/.."
B=./target/release/qchain; D=/tmp/qchain-wire; OUT=${OUT:-/tmp/qchain-wire-out}
mkdir -p $OUT
for mode in record tamper-traffic tamper-kem; do
  pkill -f "qchain node" 2>/dev/null; sleep 0.5; rm -rf $D
  $B init --dir $D --validators 2 --wallets alice > /dev/null
  $B node --dir $D --key val0 --listen 127.0.0.1:9700 > $D/a.log 2>&1 &
  python3 tests/wire_proof.py 9701 9700 $mode $OUT/$mode.json &
  sleep 0.5
  $B node --dir $D --key val1 --listen 127.0.0.1:9702 --seeds 127.0.0.1:9701 > $D/b.log 2>&1 &
  sleep 22
  cp $D/a.log $OUT/$mode-a.log; cp $D/b.log $OUT/$mode-b.log
  $B keygen --dir $D --name val0 | sed 's/.*Address: /val0 address: /' > $OUT/$mode-addr.txt
  $B keygen --dir $D --name val1 | sed 's/.*Address: /val1 address: /' >> $OUT/$mode-addr.txt
done
pkill -f "qchain node"
echo done
