#!/bin/bash
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
FAILED=0
B=./target/release/qchain; R=/tmp/claude-0/rec; rm -rf $R; mkdir -p $R
for n in a b c; do $B keygen --plaintext --dir $R/$n --name val >/dev/null; done
$B init --plaintext --dir $R/net --pubkeys $R/a/keys/val.pub,$R/b/keys/val.pub,$R/c/keys/val.pub --wallets x >/dev/null
for n in a b c; do cp $R/net/genesis.bin $R/$n/; done
start(){ $B node --dir $R/$1 --key val --listen 127.0.0.1:$2 ${3:+--seeds $3} >> $R/$1.log 2>&1 & echo $! > $R/$1.pid; }
h(){ $B status --dir $R/a --node 127.0.0.1:$1 2>&1 | grep -o "height=[0-9]*"; }
start a 9300; sleep 1; start b 9301 127.0.0.1:9300; start c 9302 127.0.0.1:9300; sleep 14
echo "healthy: a $(h 9300) b $(h 9301) c $(h 9302)"
D=$R/c/node-val
for case in delete_tip stale_tip garbage_tail; do
  kill -9 $(cat $R/c.pid); sleep 1
  cp $D/tip.bin $R/tip.old 2>/dev/null
  case $case in
   delete_tip) rm $D/tip.bin;;
   stale_tip) sleep 4; cp $R/tip.old $D/tip.bin;;   # tip.bin older than the block log's tail
   garbage_tail) head -c 100 $D/blocks/seg-000000.qlog >> $(ls $D/blocks/seg-*.qlog | tail -1);;   # a torn write: the start of a record
  esac
  start c 9302 127.0.0.1:9300; sleep 9
  ha=$(h 9300 | cut -d= -f2); hc=$(h 9302 | cut -d= -f2)
  echo "$case: c restarted -> a $ha c $hc  | $(grep -c 'REJECT' $R/c.log) rejects; $(tail -n 30 $R/c.log | grep -i 'truncat\|panic' | tail -1)"
  if [ -n "$hc" ] && [ $((ha - hc)) -le 2 ] && ! grep -qi panic $R/c.log; then echo "  PASS: $case recovered"; else echo "  FAIL: $case"; FAILED=1; fi
done
# state snapshots (v0.20): c saves one every 20 blocks; a restart starts from it and re-executes only later blocks
kill -9 $(cat $R/c.pid); sleep 1
C_OPTS="--snapshot-every 20"
start(){ $B node --dir $R/$1 --key val --listen 127.0.0.1:$2 ${3:+--seeds $3} ${4:-} >> $R/$1.log 2>&1 & echo $! > $R/$1.pid; }
start c 9302 127.0.0.1:9300 "$C_OPTS"; sleep 30
# (these cases are about snapshot.bin: with --state-db a node starts from the state on disk instead, so c
# runs them without it, whatever this script was started with)
STATE_DB=${QCHAIN_STATE_DB:-0}; export QCHAIN_STATE_DB=0
for case in snapshot_restart corrupt_snapshot verify_all; do
  kill -9 $(cat $R/c.pid); sleep 1
  extra="$C_OPTS"
  case $case in
   snapshot_restart) ;;
   corrupt_snapshot) printf 'not a snapshot' > $D/snapshot.bin;;
   verify_all) extra="$C_OPTS --verify-all";;
  esac
  : > $R/c.run.log
  $B node --dir $R/c --key val --listen 127.0.0.1:9302 --seeds 127.0.0.1:9300 $extra > $R/c.run.log 2>&1 & echo $! > $R/c.pid
  sleep 9
  ha=$(h 9300 | cut -d= -f2); hc=$(h 9302 | cut -d= -f2)
  used=$(grep -c 'state snapshot at height' $R/c.run.log)
  echo "$case: a $ha c $hc | $(grep -m1 'state snapshot at height\|replayed' $R/c.run.log)"
  want=1; [ $case = snapshot_restart ] || want=0
  ok=1; [ -n "$hc" ] && [ $((ha - hc)) -le 2 ] || ok=0
  grep -qi panic $R/c.run.log && ok=0
  [ "$used" = "$want" ] || ok=0
  if [ $ok = 1 ]; then echo "  PASS: $case"; else echo "  FAIL: $case (snapshot used $used, wanted $want)"; FAILED=1; fi
done
export QCHAIN_STATE_DB=$STATE_DB
# corrupt snapshot was set aside, not deleted
ls $D/quarantine 2>/dev/null | grep -q snapshot.bin && echo "  PASS: unusable snapshot kept in quarantine/" || { echo "  FAIL: snapshot not in quarantine/"; FAILED=1; }
# damage INSIDE the block log (not a torn write): the node must refuse to start rather than cut
# finalized blocks; --repair-store sets them aside in quarantine/ and re-syncs them from peers
kill -9 $(cat $R/c.pid); sleep 1
python3 -c "
import sys; p=sys.argv[1]; d=bytearray(open(p,'rb').read()); i=len(d)//3; d[i]^=0xff; open(p,'wb').write(d)" $D/blocks/seg-000000.qlog
before=$(md5sum < $D/blocks/seg-000000.qlog)
timeout 20 $B node --dir $R/c --key val --listen 127.0.0.1:9302 --seeds 127.0.0.1:9300 --verify-all > $R/c.run.log 2>&1; rc=$?
after=$(md5sum < $D/blocks/seg-000000.qlog)
$B db verify --dir $R/c --key val > $R/verify.log 2>&1; vrc=$?
echo "db verify on the damaged log: exit $vrc | $(grep -m1 PROBLEM $R/verify.log)"
if [ $vrc != 0 ]; then echo "  PASS: db verify finds the damage"; else echo "  FAIL: db verify missed the damage"; FAILED=1; fi
echo "damaged_block: exit $rc | $(grep -m1 -o 'refusing to start: [^.]*' $R/c.run.log)"
if [ $rc = 3 ] && [ "$before" = "$after" ]; then echo "  PASS: refused to start, block log untouched"; else echo "  FAIL: damaged_block (exit $rc, size $before -> $after)"; FAILED=1; fi
$B node --dir $R/c --key val --listen 127.0.0.1:9302 --seeds 127.0.0.1:9300 --verify-all --repair-store > $R/c.run.log 2>&1 & echo $! > $R/c.pid
sleep 12
ha=$(h 9300 | cut -d= -f2); hc=$(h 9302 | cut -d= -f2)
echo "repair_store: a $ha c $hc | $(grep -m1 'set aside' $R/c.run.log)"
if [ -n "$hc" ] && [ $((ha - hc)) -le 2 ] && ls $D/quarantine | grep -q block-log && ! grep -qi panic $R/c.run.log; then echo "  PASS: repair_store recovered, cut blocks kept in quarantine/"; else echo "  FAIL: repair_store"; FAILED=1; fi
kill $(cat $R/c.pid); sleep 2
$B db verify --dir $R/c --key val > $R/verify.log 2>&1; vrc=$?
echo "db verify after the repair: exit $vrc | $(tail -1 $R/verify.log)"
if [ $vrc = 0 ]; then echo "  PASS: db verify clean after the repair"; else echo "  FAIL: db verify after repair"; cat $R/verify.log | head; FAILED=1; fi
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
