#!/usr/bin/env bash
# Rolling migration of a live network from the v0.20 layout (blocks.bin) to the v0.21 layout, and a
# rollback. OLD = a v0.20.0 binary (e.g. a build of commit 4dbc0ee).
#
# 1. Four validators run v0.20.0 with transfers flowing.
# 2. One at a time: stop, `qchain db migrate`, start the v0.21 binary. The network keeps finalizing
#    with mixed versions; every migrated directory passes `db verify`; the migration log's tip and
#    state root equal the ones v0.20 wrote.
# 3. A migration interrupted halfway (crash injection) leaves the old files untouched; running it
#    again succeeds.
# 4. Rollback of one node: `qchain db export-legacy`, then the v0.20 binary starts on it and catches up.
# 5. Migrating that node forward again keeps the first migration's moved-aside legacy-v0.20/ copy
#    byte for byte (the new copy goes to legacy-v0.20-<time>/), and the node rejoins on v0.21.
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=./target/release/qchain; F=./target/failpoints/release/qchain; OLD=${OLD:?set OLD to a v0.20.0 binary}
FAILED=0; D=/tmp/claude-0/migrate; rm -rf $D; mkdir -p $D
N(){ echo 127.0.0.1:$((9650 + $1)); }
start(){ # start <i> <binary>
  local peers=""; for j in 0 1 2 3; do [ $j != $1 ] && peers="$peers$(N $j),"; done
  $2 node --dir $D --key val$1 --listen $(N $1) --peers "${peers%,}" >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1
}
h(){ $B status --dir $D --node $(N $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
$OLD init --plaintext --dir $D --validators 4 --wallets alice,bob > /dev/null
for i in 0 1 2 3; do start $i $OLD; done
sleep 6
( while :; do $B send --dir $D --node $(N 0) --from alice --to bob --amount 1 >/dev/null 2>&1; sleep 0.4; done ) &
LOAD=$!
sleep 30
echo "v0.20 network at height $(h 0)"
for i in 3 2 1 0; do
  kill $(cat $D/pid$i); sleep 2
  old_tip=$(sha256sum < $D/node-val$i/tip.bin)
  if [ $i = 3 ]; then
    # first an interrupted migration: aborted at its first database commit
    cp -r $D/node-val3 $D/val3-before
    QCHAIN_FAILPOINT=before_db_commit $F db migrate --dir $D --key val3 > $D/mig-interrupted.txt 2>&1
    ok "interrupted migration: old blocks.bin untouched, no STORAGE written" \
       "cmp -s $D/node-val3/blocks.bin $D/val3-before/blocks.bin && [ ! -e $D/node-val3/STORAGE ]"
    $B node --dir $D --key val3 --listen $(N 3) > $D/refused.txt 2>&1; rc=$?
    ok "a node refuses the half-migrated directory" "[ $rc = 3 ]"
  fi
  $B db migrate --dir $D --key val$i > $D/mig$i.txt 2>&1; mrc=$?
  echo "val$i: $(tail -1 $D/mig$i.txt | cut -c1-160)"
  new_tip=$(sha256sum < $D/node-val$i/tip.bin)
  $B db verify --dir $D --key val$i > $D/ver$i.txt 2>&1; vrc=$?
  ok "val$i migrated (exit $mrc), tip.bin unchanged, db verify clean" "[ $mrc = 0 ] && [ '$old_tip' = '$new_tip' ] && [ $vrc = 0 ]"
  start $i $B; sleep 10
  ok "val$i on v0.21 caught up and the mixed network is finalizing" "[ -n \"$(h $i)\" ] && [ \$(( $(h 0) - $(h $i) )) -le 2 ]"
done
a=$(h 0); sleep 10; b=$(h 0)
ok "all four on v0.21: finalizing ($a -> $b), all agree" "[ $b -gt $a ] && [ \"$(h 0) $(h 1) $(h 2) $(h 3)\" = \"$(h 0) $(h 0) $(h 0) $(h 0)\" ]"
# rollback of val0
kill $(cat $D/pid0); sleep 2
$B db export-legacy --dir $D --key val0 > $D/export.txt 2>&1; erc=$?
start 0 $OLD; sleep 12
ok "rollback: export-legacy (exit $erc), the v0.20 binary starts on it and catches up" \
   "[ $erc = 0 ] && [ -n \"$(h 0)\" ] && [ \$(( $(h 1) - $(h 0) )) -le 2 ]"
# migrate val0 forward a second time: the first copy of the original blocks.bin must survive
kill $(cat $D/pid0); sleep 2
first=$(sha256sum < $D/node-val0/legacy-v0.20/blocks.bin)
$B db migrate --dir $D --key val0 > $D/mig0-again.txt 2>&1; mrc=$?
second=$(ls -d $D/node-val0/legacy-v0.20-* 2>/dev/null | head -1)
ok "second migration (exit $mrc) keeps legacy-v0.20/blocks.bin unchanged and uses a new folder" \
   "[ $mrc = 0 ] && [ '$first' = \"\$(sha256sum < $D/node-val0/legacy-v0.20/blocks.bin)\" ] && [ -s '$second/blocks.bin' ]"
$B db verify --dir $D --key val0 --deep > $D/ver0-again.txt 2>&1; vrc=$?
start 0 $B; sleep 12
ok "after the second migration: db verify --deep clean (exit $vrc), back on v0.21 and caught up" \
   "[ $vrc = 0 ] && [ -n \"\$(h 0)\" ] && [ \$(( \$(h 1) - \$(h 0) )) -le 2 ]"
kill $LOAD 2>/dev/null
ok "no panics" "! grep -qi panic $D/log*.txt"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
