#!/usr/bin/env bash
# Memory over a long chain (v0.20 Phase 0 gate): 4 validators on this machine produce BLOCKS idle
# blocks as fast as they can (block time 100 ms), while node 0's resident memory (RSS) is sampled
# with its height. Then node 0 is restarted to time a start from its state snapshot.
# Usage: BLOCKS=10000 [B=path/to/qchain] [CACHE_MB=64] bash tests/memory_flat.sh
# Writes $D/rss.csv (seconds, height, rss_kb, block log bytes) and prints a summary.
set -u
B=${B:-./target/release/qchain}; BLOCKS=${BLOCKS:-10000}; CACHE_MB=${CACHE_MB:-64}
D=${D:-/tmp/claude-0/memflat}; rm -rf $D; mkdir -p $D
export QCHAIN_BLOCK_TIME_MS=100 QCHAIN_IDLE_BLOCK_MS=100
N(){ echo 127.0.0.1:$((9500 + $1)); }
start(){
  local peers=""; for j in 0 1 2 3; do [ $j != $1 ] && peers="$peers$(N $j),"; done
  $B node --dir $D --key val$1 --listen $(N $1) --peers "${peers%,}" --block-cache-mb $CACHE_MB >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1
}
h(){ $B status --dir $D --node $(N 0) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
$B init --plaintext --dir $D --validators 4 --wallets alice > /dev/null
for i in 0 1 2 3; do start $i; done
t0=$(date +%s); echo "secs,height,rss_kb,block_log_bytes" > $D/rss.csv
while :; do
  sleep 20
  ht=$(h); [ -z "$ht" ] && continue
  rss=$(awk '/VmRSS/{print $2}' /proc/$(cat $D/pid0)/status)
  echo "$(( $(date +%s) - t0 )),$ht,$rss,$(cat $D/node-val0/blocks/*.qlog 2>/dev/null | wc -c)" >> $D/rss.csv
  [ "$ht" -ge "$BLOCKS" ] && break
done
kill -9 $(cat $D/pid0); sleep 1
ts=$(date +%s.%N); start 0
until h > /dev/null && [ -n "$(h)" ]; do sleep 0.2; done
echo "restart from the snapshot: answering after $(echo "$(date +%s.%N) - $ts" | bc) s; $(grep -E 'state snapshot|replayed' $D/log0.txt | tail -2 | tr '\n' ' ')"
kill -9 $(cat $D/pid0); sleep 1
ts=$(date +%s.%N)
peers=""; for j in 1 2 3; do peers="$peers$(N $j),"; done
$B node --dir $D --key val0 --listen $(N 0) --peers "${peers%,}" --block-cache-mb $CACHE_MB --verify-all >> $D/log0.txt 2>&1 & echo $! > $D/pid0
until [ -n "$(h)" ]; do sleep 0.2; done
echo "restart with --verify-all (every block from genesis): answering after $(echo "$(date +%s.%N) - $ts" | bc) s; $(grep 'replayed' $D/log0.txt | tail -1)"
pkill -f "qchain node"
python3 - "$D/rss.csv" <<'EOF'
import csv, sys
rows = [tuple(map(int, r.values())) for r in csv.DictReader(open(sys.argv[1]))]
print(f"{len(rows)} samples, heights {rows[0][1]}..{rows[-1][1]} in {rows[-1][0]} s")
for frac in (0.1, 0.25, 0.5, 0.75, 1.0):
    s, ht, rss, bb = rows[max(0, int(len(rows) * frac) - 1)]
    print(f"  height {ht:>6}: RSS {rss/1024:7.1f} MiB, block log {bb/1e6:7.1f} MB")
half = [r for r in rows if r[1] >= rows[-1][1] // 2]
slope = (half[-1][2] - half[0][2]) / max(1, half[-1][1] - half[0][1])
print(f"RSS growth over the second half: {slope*1024:.0f} bytes per block "
      f"({(half[-1][2]-half[0][2])/1024:.1f} MiB over {half[-1][1]-half[0][1]} blocks)")
EOF
