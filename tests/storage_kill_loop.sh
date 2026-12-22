#!/usr/bin/env bash
# Forced termination at random moments (Phase 1 review, item 1). Four validators, transfers flowing;
# the other three keep finalizing while c is down, so every restart of c also syncs (and is often
# killed in the middle of that sync).
# KILLS times: start validator c, let it run a random 0.5-4 s, SIGKILL it. Then, with c stopped:
#  - `qchain db verify --deep` must find c's directory consistent: every record (CRC, height, link),
#    database locations, tip.bin, transaction index, no duplicate transaction, and every block
#    re-executed from genesis;
#  - c must hold at least every block it reported final before the kill, minus the one block the
#    commit order allows to be in flight (stored height >= reported height - 1);
#  - every block c holds must have the same hash as the same height on validator a (nothing lost,
#    nothing altered, no fork).
# Usage: KILLS=40 bash tests/storage_kill_loop.sh
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=./target/release/qchain; KILLS=${KILLS:-40}
FAILED=0; R=/tmp/claude-0/killloop; rm -rf $R; mkdir -p $R
for n in a b c d; do $B keygen --plaintext --dir $R/$n --name val >/dev/null; done
$B init --plaintext --dir $R/net --pubkeys $R/a/keys/val.pub,$R/b/keys/val.pub,$R/c/keys/val.pub,$R/d/keys/val.pub --wallets alice,bob >/dev/null
for n in a b c d; do cp $R/net/genesis.bin $R/$n/; done
P(){ case $1 in a) echo 9700;; b) echo 9701;; c) echo 9702;; d) echo 9703;; esac; }
start(){ local extra=""; [ $1 = a ] && extra="--http 127.0.0.1:9790"
  $B node --dir $R/$1 --key val --listen 127.0.0.1:$(P $1) --seeds 127.0.0.1:9700 $extra >> $R/$1.log 2>&1 & echo $! > $R/$1.pid; }
h(){ $B status --dir $R/net --node 127.0.0.1:$(P $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
for n in a b d; do start $n; sleep 1; done   # c is started (and killed) by the loop
sleep 6
( while :; do $B send --dir $R/net --node 127.0.0.1:9700 --from alice --to bob --amount 1 >/dev/null 2>&1; sleep 0.2; done ) &
LOAD=$!
sleep 4
problems=0; lost=0; forks=0; maxgap=0; maxbehind=0
for k in $(seq 1 $KILLS); do
  start c
  t=$(python3 -c "import random; print(round(random.uniform(0.5, 4.0), 2))")
  sleep $t
  rep=$(h c); kill -9 $(cat $R/c.pid) 2>/dev/null; wait $(cat $R/c.pid) 2>/dev/null
  $B db verify --dir $R/c --key val --deep > $R/v.txt 2>&1; vrc=$?
  # c's stored blocks: record headers of the segments (height, hash) + tip.bin; compare with a
  out=$(python3 - "$R/c/node-val" "$rep" <<'EOF'
import json, os, struct, sys, urllib.request
d, rep = sys.argv[1], sys.argv[2]
recs = {}
for f in sorted(os.listdir(f"{d}/blocks")):
    b = open(f"{d}/blocks/{f}", "rb").read(); o = 0
    while o + 49 <= len(b) and b[o:o+4] == b"QBLK":
        h = struct.unpack(">Q", b[o+5:o+13])[0]; hh = b[o+13:o+45].hex(); n = struct.unpack(">I", b[o+45:o+49])[0]
        if o + 49 + n + 4 > len(b): break
        recs[h] = hh; o += 49 + n + 4
top = max(recs) if recs else 0
tip = top + 1 if os.path.exists(f"{d}/tip.bin") else top   # the tip block is height top+1 (checked by db verify)
mism = 0
for h in sorted(recs)[-60:]:   # the newest 60 records (older ones were compared in earlier rounds)
    a = json.load(urllib.request.urlopen(f"http://127.0.0.1:9790/api/block/{h}"))
    if a.get("hash") != recs[h]: mism += 1
r = int(rep) if rep.isdigit() else 0
print(tip, r, mism)
EOF
)
  read stored reported mism <<< "$out"
  behind=$(( $(h a) - stored )); [ $behind -gt $maxbehind ] && maxbehind=$behind
  gap=$(( reported - stored )); [ $gap -gt $maxgap ] && maxgap=$gap
  [ $vrc != 0 ] && { problems=$((problems+1)); echo "kill $k: db verify exit $vrc: $(grep PROBLEM $R/v.txt | head -2)"; }
  [ $gap -gt 1 ] && { lost=$((lost+1)); echo "kill $k: reported height $reported, stored only $stored"; }
  [ "$mism" != 0 ] && { forks=$((forks+1)); echo "kill $k: $mism block hashes differ from validator a"; }
  [ -n "${VERBOSE:-}" ] && echo "kill $k: ran $t s, reported block $reported, on disk $stored, verify exit $vrc, $mism different blocks"
done
kill $LOAD 2>/dev/null
start c; sleep 8
ha=$(h a); hc=$(h c)
echo "after $KILLS kills: db verify --deep failed $problems times; reported-but-not-stored (>1 block) $lost times; hash mismatches $forks times; largest reported-minus-stored gap $maxgap; c furthest behind a at a kill: $maxbehind blocks; final heights a=$ha c=$hc"
[ $problems = 0 ] && [ $lost = 0 ] && [ $forks = 0 ] && [ $((ha - hc)) -le 2 ] && echo "  PASS: every recovery consistent, nothing final lost, no divergence" || { echo "  FAIL"; FAILED=1; }
grep -qi panic $R/*.log && { echo "  FAIL: panic in a log"; FAILED=1; }
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
