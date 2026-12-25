#!/usr/bin/env bash
# Crash matrix for the v0.21 storage (docs/STORAGE.md, design section I). Needs a build with crash
# injection: cargo build --release --features failpoints --target-dir target/failpoints
#
# Three validators; transfers keep flowing. Validator c is started with QCHAIN_FAILPOINT=<point>, so it
# aborts (like a power cut) at that step of its next block commit; then it is started normally and must
# catch up, and `qchain db verify` must find its directory consistent with no duplicate transaction,
# both as the crash left it (before any restart) and after the restart.
# Also: a transaction submitted to c just before a crash and submitted again after is included once;
# two processes on one directory; a v0.20 directory is refused, not converted.
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=${B:-./target/release/qchain}; F=${F:-./target/failpoints/release/qchain}
[ -x $F ] || { echo "build $F first (see the top of this file)"; exit 2; }
FAILED=0; R=/tmp/claude-0/crash; rm -rf $R; mkdir -p $R
for n in a b c; do $B keygen --plaintext --dir $R/$n --name val >/dev/null; done
$B init --plaintext --dir $R/net --pubkeys $R/a/keys/val.pub,$R/b/keys/val.pub,$R/c/keys/val.pub --wallets alice,bob >/dev/null
for n in a b c; do cp $R/net/genesis.bin $R/$n/; done
P(){ case $1 in a) echo 9660;; b) echo 9661;; c) echo 9662;; esac; }
start(){ # start <node> <binary> [VAR=value ...]
  local n=$1 bin=$2; shift 2
  env "$@" $bin node --dir $R/$n --key val --listen 127.0.0.1:$(P $n) --seeds 127.0.0.1:9660 >> $R/$n.log 2>&1 &
  echo $! > $R/$n.pid
}
h(){ $B status --dir $R/net --node 127.0.0.1:$(P $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
for n in a b c; do start $n $B; sleep 1; done
sleep 6
# a steady trickle of transfers through node a
( while :; do $B send --dir $R/net --node 127.0.0.1:9660 --from alice --to bob --amount 1 >/dev/null 2>&1; sleep 0.3; done ) &
LOAD=$!
sleep 5
# with QCHAIN_STATE_DB=1 every node also keeps its state on disk, written by another thread: more places to
# stop, after new public keys are written and before and after the commit that names them. Written every
# 2 blocks here, so the point is reached in time
export QCHAIN_STATE_FLUSH_BLOCKS=2
# before_proposal_signed: c has marked the round as its own on disk and nobody has a proposal: the others go on to the next round
# before_precommit_sent: the vote is recorded as signed on c's disk and nobody has it. All three validators
# are needed here, so the chain goes on only if c sends that same vote again after the restart
for point in before_proposal_signed before_precommit_sent mid_record after_append after_tip before_db_commit after_db_commit \
             ${QCHAIN_STATE_DB:+after_state_keys before_state_commit after_state_commit}; do
  kill -9 $(cat $R/c.pid) 2>/dev/null; sleep 1
  start c $F QCHAIN_FAILPOINT=$point
  for i in $(seq 1 60); do kill -0 $(cat $R/c.pid) 2>/dev/null || break; sleep 0.25; done
  aborted=$(grep -c "FAILPOINT $point" $R/c.log)
  # the directory exactly as the crash left it: a consistent state, or one the tool says is damaged?
  $B db verify --dir $R/c --key val --deep > $R/verify-crashed-$point.txt 2>&1; crc=$?
  ok "$point: the directory as the crash left it passes db verify --deep ($(grep -m1 -E 'PROBLEM|note' $R/verify-crashed-$point.txt | cut -c1-110))" "[ $crc = 0 ]"
  at=$(h a)
  start c $B
  sleep 8
  ha=$(h a); hc=$(h c)
  ok "$point: the chain goes on after c is back (block $at -> $ha)" "[ ${ha:-0} -gt $(( ${at:-0} + 2 )) ]"
  kill $(cat $R/c.pid); sleep 2
  $B db verify --dir $R/c --key val > $R/verify-$point.txt 2>&1; vrc=$?
  echo "$point: aborted=$aborted, after restart a=$ha c=$hc, db verify exit $vrc ($(tail -1 $R/verify-$point.txt))"
  ok "$point: crashed there, recovered, directory consistent, no duplicate transaction" \
     "[ $aborted -ge 1 ] && [ -n '$hc' ] && [ \$(( $ha - ${hc:-0} )) -le 2 ] && [ $vrc = 0 ]"
  start c $B; sleep 3
done
kill $LOAD 2>/dev/null; wait $LOAD 2>/dev/null
# a transfer submitted to c, and c killed right away (before or while the block holding it commits)
for i in 1 2 3; do
  timeout 0.6 $B send --dir $R/net --node 127.0.0.1:9662 --from bob --to alice --amount 5 >/dev/null 2>&1
  kill -9 $(cat $R/c.pid); sleep 1; start c $B; sleep 5
done
kill $(cat $R/c.pid); sleep 2
$B db verify --dir $R/c --key val --deep > $R/verify-final.txt 2>&1; vrc=$?
echo "final deep verify: exit $vrc | $(grep -E 'transactions:|deep:' $R/verify-final.txt | tr '\n' ' ')"
ok "deep verify clean after all crashes (every block re-executed, no duplicate tx)" "[ $vrc = 0 ]"
# one directory, one process
start c $B; sleep 3
$B node --dir $R/c --key val --listen 127.0.0.1:9672 > $R/second.log 2>&1; rc=$?
ok "a second process on the same directory is refused" "[ $rc = 3 ] && grep -q 'in use' $R/second.log"
# a v0.20 directory is never converted on its own
mkdir -p $R/old/node-val && cp $R/net/genesis.bin $R/old/ && cp -r $R/c/keys $R/old/ && printf 'x' > $R/old/node-val/blocks.bin
$B node --dir $R/old --key val --listen 127.0.0.1:9673 > $R/old.log 2>&1; rc=$?
ok "a v0.20 directory is refused with the migrate command, untouched" "[ $rc = 3 ] && grep -q 'db migrate' $R/old.log && [ ! -e $R/old/node-val/STORAGE ] && [ \"\$(cat $R/old/node-val/blocks.bin)\" = x ]"
ok "no panics" "! grep -qi panic $R/*.log"
for f in $R/*.pid; do kill $(cat $f) 2>/dev/null; done
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
