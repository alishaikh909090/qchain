#!/usr/bin/env bash
# Memory plateau under load (v0.21.1 follow-up to the Phase 1 review, O25).
# Four validators: val0 runs --role rpc (all indexes), val1..3 --role validator (ROLE0, ROLE1 change
# the roles of val0 and val1). The load goes to val0. Transfers are streamed
# in batches (qchain loadtest, a fixed set of funded wallets, so the account state stays small) until
# val0's state.redb is well past the database cache, then the load stops and the chain idles.
# val0 and val1 are sampled every 15 s: RSS, height, state.redb size, block log size.
# The prediction tested: RSS stops growing once the block cache and the database cache are both full,
# at about block cache + database cache + a baseline, and stays there while the database keeps growing.
# Usage: BLOCK_MB=64 DB_MB=64 TARGET_MB=100 IDLE_SECS=600 [MAX_SECS=9000] [ROLE0=rpc ROLE1=validator] bash tests/memory_plateau.sh
set -u
B=${B:-./target/release/qchain}; BLOCK_MB=${BLOCK_MB:-64}; DB_MB=${DB_MB:-64}
TARGET_MB=${TARGET_MB:-100}; IDLE_SECS=${IDLE_SECS:-600}; MAX_SECS=${MAX_SECS:-9000}
D=${D:-/tmp/claude-0/plateau}; rm -rf $D; mkdir -p $D
export QCHAIN_IDLE_BLOCK_MS=1000
N(){ echo 127.0.0.1:$((9600 + $1)); }
HP(){ echo 127.0.0.1:$((9700 + $1)); }
start(){
  local peers=""; for j in 0 1 2 3; do [ $j != $1 ] && peers="$peers$(N $j),"; done
  $B node --dir $D --key val$1 --listen $(N $1) --peers "${peers%,}" --http $(HP $1) --role $2 \
     --block-cache-mb $BLOCK_MB --db-cache-mb $DB_MB >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1
}
h(){ $B status --dir $D --node $(N 0) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
rss(){ awk '/VmRSS/{print $2}' /proc/$(cat $D/pid$1)/status 2>/dev/null; }
hwm(){ awk '/VmHWM/{print $2}' /proc/$(cat $D/pid$1)/status 2>/dev/null; }
$B init --plaintext --dir $D --validators 4 --wallets faucet > /dev/null
start 0 ${ROLE0:-rpc}; start 1 ${ROLE1:-validator}; for i in 2 3; do start $i validator; done
until [ -n "$(h)" ]; do sleep 1; done
grep -h caches $D/log0.txt | head -1
echo "secs,phase,height,rss0_kb,rss1_kb,redb0_bytes,redb1_bytes,log0_bytes,anon0_kb,threads0" > $D/rss.csv
t0=$(date +%s); echo load > $D/phase
sample(){
  echo "$(( $(date +%s) - t0 )),$(cat $D/phase),$(h),$(rss 0),$(rss 1),$(stat -c %s $D/node-val0/state.redb),$(stat -c %s $D/node-val1/state.redb),$(cat $D/node-val0/blocks/*.qlog 2>/dev/null | wc -c),$(awk '/^Anonymous:/{print $2}' /proc/$(cat $D/pid0)/smaps_rollup 2>/dev/null),$(ls /proc/$(cat $D/pid0)/task 2>/dev/null | wc -l)" >> $D/rss.csv
}
( while :; do sample; sleep 15; done ) & SAMPLER=$!
# load in batches until state.redb passes TARGET_MB (or MAX_SECS)
batch=0
while [ $(stat -c %s $D/node-val0/state.redb) -lt $(( TARGET_MB << 20 )) ] && [ $(( $(date +%s) - t0 )) -lt $MAX_SECS ]; do
  batch=$((batch + 1))
  if ! $B loadtest --dir $D --node $(N 0) --from faucet --txs 20000 --conns 4 > $D/load$batch.txt 2>&1; then
    echo "batch $batch: loadtest FAILED: $(tail -2 $D/load$batch.txt | tr '\n' ' ' | cut -c1-200)"; break
  fi
  echo "batch $batch: $(tail -1 $D/load$batch.txt | cut -c1-120); state.redb $(( $(stat -c %s $D/node-val0/state.redb) >> 20 )) MiB, height $(h), RSS val0 $(( $(rss 0) >> 10 )) MiB"
done
echo idle > $D/phase; echo "load stopped at $(( $(date +%s) - t0 )) s; idling $IDLE_SECS s"
sleep $IDLE_SECS
kill $SAMPLER; sample
echo "peak RSS (VmHWM): val0 $(( $(hwm 0) >> 10 )) MiB, val1 $(( $(hwm 1) >> 10 )) MiB"
for i in 0 1 2 3; do kill $(cat $D/pid$i) 2>/dev/null; done
python3 - "$D/rss.csv" "$BLOCK_MB" "$DB_MB" <<'EOF'
import csv, sys
rows = list(csv.DictReader(open(sys.argv[1])))
bm, dm = int(sys.argv[2]), int(sys.argv[3])
rows = [r for r in rows if r["height"] and r["rss0_kb"]]
mib = lambda kb: int(kb) / 1024
print(f"{len(rows)} samples over {rows[-1]['secs']} s; caches: blocks {bm} MiB, database {dm} MiB")
print(" secs  phase  height  RSS val0  RSS val1  redb val0  redb val1  block log")
step = max(1, len(rows) // 16)
for r in rows[::step] + [rows[-1]]:
    print(f"{int(r['secs']):5} {r['phase']:>6} {int(r['height']):7} {mib(r['rss0_kb']):8.1f}M {mib(r['rss1_kb']):8.1f}M"
          f" {int(r['redb0_bytes'])/2**20:9.1f}M {int(r['redb1_bytes'])/2**20:9.1f}M {int(r['log0_bytes'])/2**20:9.1f}M")
# after val0's redb passed the database cache and its block log passed the block cache:
full = [r for r in rows if int(r["redb0_bytes"]) > dm * 2**20 and int(r["log0_bytes"]) > bm * 2**20]
if len(full) >= 4:
    a, z = full[0], full[-1]
    lo = min(mib(r["rss0_kb"]) for r in full); hi = max(mib(r["rss0_kb"]) for r in full)
    grow = (int(z["redb0_bytes"]) - int(a["redb0_bytes"])) / 2**20
    print(f"val0 after both caches were full ({len(full)} samples, {int(z['secs'])-int(a['secs'])} s, "
          f"state.redb +{grow:.1f} MiB): RSS {mib(a['rss0_kb']):.1f} -> {mib(z['rss0_kb']):.1f} MiB, range {lo:.1f}..{hi:.1f} MiB")
else:
    print("val0 never had both caches full: no plateau measurement")
EOF
