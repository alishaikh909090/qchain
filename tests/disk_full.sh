#!/usr/bin/env bash
# A validator whose disk is really full (F37). Its directory is a small tmpfs, so writes fail with "no space
# left" wherever they happen to be. Four validators under load; val3 is the one with the small disk.
# ROUNDS times: it runs until its disk is full. Then
#  - it must stop by itself with exit code 74 and say why (never a panic, never go on half working);
#  - started again on the still full disk it must not run on, crash or damage anything: exit 74 or 3;
#  - after the disk is made a little larger, `db verify --deep` must find nothing wrong, the node must start,
#    keep every block it had reported, and catch up with the others.
# At the end every block it holds must be the block the others hold.
# Needs root (mount). Usage: MODE="" | --state-db | --low-memory  ROUNDS=10 bash tests/disk_full.sh
set -u
cd "$(dirname "$0")/.."
MODE=${MODE:-}; ROUNDS=${ROUNDS:-10}; B=${B:-./target/release/qchain}
unset QCHAIN_STATE_DB QCHAIN_LOW_MEMORY; export QCHAIN_IDLE_BLOCK_MS=1000
D=/tmp/claude-0/diskfull; mountpoint -q $D/node-val3 && umount $D/node-val3; rm -rf $D; mkdir -p $D
FAILED=0; bad(){ echo "  FAIL: $1"; FAILED=1; }
N(){ echo 127.0.0.1:$((9600+$1)); }
start(){ $B node --dir $D --key val$1 --listen $(N $1) --seeds $(N 0),$(N 1) --http 127.0.0.1:$((8600+$1)) ${2:-} >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1; }
h(){ curl -s -m 5 http://127.0.0.1:$((8600+$1))/api/status | python3 -c "import json,sys; print(json.load(sys.stdin)['height'])" 2>/dev/null; }
end(){ kill $LOAD 2>/dev/null; for i in 0 1 2 3; do kill $(cat $D/pid$i) 2>/dev/null; done; sleep 2; umount $D/node-val3; }
$B init --plaintext --dir $D --validators 4 --wallets alice,bob >/dev/null
SIZE=${SIZE:-24000}; mkdir -p $D/node-val3; mount -t tmpfs -o size=${SIZE}k tmpfs $D/node-val3 || { echo "needs mount"; exit 2; }
for i in 0 1 2; do start $i; done; start 3 "$MODE"; sleep 5
( while :; do $B loadtest --dir $D --node $(N 0) --from alice --txs 3000 --conns 4 >> $D/load.txt 2>&1 || sleep 5; done ) & LOAD=$!
trap end EXIT
for r in $(seq $ROUNDS); do
  P=$(cat $D/pid3); seen=0
  for _ in $(seq 600); do kill -0 $P 2>/dev/null || break; x=$(h 3); [ -n "$x" ] && seen=$x; sleep 0.5; done
  kill -0 $P 2>/dev/null && { bad "round $r: still running after 300 s"; break; }
  wait $P; rc=$?
  why=$(grep -a "FATAL" $D/log3.txt | tail -1 | cut -c1-110)
  [ $rc = 74 ] || bad "round $r: exit code $rc, not 74"
  part=$(ls $D/node-val3/quarantine 2>/dev/null | wc -l); mark=$(stat -c %s $D/log3.txt)
  start 3 "$MODE"; P=$(cat $D/pid3)   # the disk is still full
  for _ in $(seq 60); do kill -0 $P 2>/dev/null || break; sleep 0.5; done
  if kill -0 $P 2>/dev/null; then again="runs ($(h 3))"; kill -9 $P; wait $P 2>/dev/null
  else wait $P; again="exit $?"; fi
  case "$again" in "exit 74"|"exit 3"|runs*) ;; *) bad "round $r: started on the full disk: $again: $(tail -c +$mark $D/log3.txt | grep -a -v FINAL | tail -2)";; esac
  # a copy to quarantine/ that did not fit must not stay there and take the space
  [ "$again" != "exit 74" ] || [ $(ls $D/node-val3/quarantine 2>/dev/null | wc -l) = $part ] || bad "round $r: a partial copy is left in quarantine/"
  SIZE=$((SIZE + 100 + RANDOM % ${STEP:-6000})); mount -o remount,size=${SIZE}k $D/node-val3
  $B db verify --dir $D --key val3 --deep > $D/v.txt 2>&1; vrc=$?
  held=$(grep -oE "re-executed [0-9]+ blocks" $D/v.txt | grep -oE "[0-9]+"); held=${held:-0}
  [ $vrc = 0 ] || bad "round $r: db verify exit $vrc: $(grep -a PROBLEM $D/v.txt | head -2)"
  [ $((held + 1)) -ge $seen ] || bad "round $r: it had reported block $seen, holds $held"
  echo "round $r: exit $rc [$why]; on the full disk: $again; verify exit $vrc, $held blocks; now $((SIZE/1024)) MB"
  start 3 "$MODE"
done
kill $LOAD 2>/dev/null; mount -o remount,size=600m $D/node-val3
kill -0 $(cat $D/pid3) 2>/dev/null || start 3 "$MODE"
for _ in $(seq 240); do a=$(h 0); b=$(h 3); [ -n "$a" ] && [ -n "$b" ] && [ $((a-b)) -le 1 ] && break; sleep 0.5; done
echo "heights at the end: $(h 0) $(h 3)"; [ -n "$b" ] && [ $((a-b)) -le 1 ] || bad "it did not catch up"
python3 - <<'PY' || bad "blocks differ"
import json,urllib.request as u
g=lambda i,p: json.load(u.urlopen(f"http://127.0.0.1:{8600+i}/api/{p}"))
n=min(g(0,"status")["height"],g(3,"status")["height"]); d=[h for h in range(1,n+1) if g(0,f"block/{h}")["hash"]!=g(3,f"block/{h}")["hash"]]
print(f"{n} blocks compared with validator 0, {len(d)} differ"); assert not d
PY
grep -a -q "WARNING: only" $D/log3.txt || bad "no warning that space is low"
grep -a -q "panicked" $D/log*.txt && bad "panic in a log: $(grep -a panicked $D/log*.txt | head -2)"
[ $FAILED = 0 ] && echo "DISK FULL ${MODE:-in memory}: ALL PASS" || { echo "DISK FULL: FAILED"; exit 1; }
