#!/usr/bin/env bash
# Idle-block pacing (v0.20, node policy): with no pending transactions a leader waits
# --idle-block-ms (default 30 s) before an empty block, the other validators wait with it instead of
# timing out the round, and a transaction ends the wait at once. Also checks that v0.19.2 nodes
# (OLD=path to a v0.19.2 binary) still run in the same network, and that a v0.19.2 binary starts on
# a node directory a v0.21 node wrote after `qchain db export-legacy` (rolling back), and the
# directory migrates forward again with `qchain db migrate`.
set -u
unset QCHAIN_IDLE_BLOCK_MS QCHAIN_BLOCK_TIME_MS   # this script tests the defaults
FAILED=0
B=./target/release/qchain; OLD=${OLD:-}; D=/tmp/claude-0/idle; rm -rf $D; mkdir -p $D
N(){ echo 127.0.0.1:$((9400 + $1)); }
start(){ # start <i> <binary>
  local peers=""; for j in 0 1 2 3; do [ $j != $1 ] && peers="$peers$(N $j),"; done
  $2 node --dir $D --key val$1 --listen $(N $1) --peers "${peers%,}" >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1
}
h(){ $B status --dir $D --node $(N $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
timed_send(){ # timed_send <node> <amount>: seconds until the transfer is final
  local t0=$(date +%s.%N)
  $B send --dir $D --node $(N $1) --from alice --to bob --amount $2 > $D/send.txt 2>&1 || { echo 999; return; }
  echo "$(date +%s.%N) - $t0" | bc
}
$B init --plaintext --dir $D --validators 4 --wallets alice,bob > /dev/null
for i in 0 1 2 3; do start $i $B; done
sleep 8
h0=$(h 0); r0=$(cat $D/log*.txt | grep -c 'round timeout')
sleep 60
h1=$(h 0); r1=$(cat $D/log*.txt | grep -c 'round timeout')
echo "idle 60 s: height $h0 -> $h1 ($((h1 - h0)) blocks), round timeouts $r0 -> $r1"
ok "idle: 1 to 4 empty blocks a minute (was 60)" "[ $((h1 - h0)) -ge 1 ] && [ $((h1 - h0)) -le 4 ]"
ok "idle: no round timeouts while waiting" "[ $r1 = $r0 ]"
t=$(timed_send 1 5)
echo "transfer while idle: final after ${t} s"
ok "a transaction ends the idle wait (final in under 5 s)" "[ \$(echo '$t < 5' | bc) = 1 ]"
ok "all four nodes agree" "[ \"$(h 0) $(h 1) $(h 2) $(h 3)\" = \"$(h 0) $(h 0) $(h 0) $(h 0)\" ]"

if [ -n "$OLD" ]; then
  echo "== mixed network: $( $OLD --help >/dev/null 2>&1 && echo v0.19.2 binary $OLD )"
  kill $(cat $D/pid3); sleep 2
  $B db export-legacy --dir $D --key val3 > /dev/null || { echo "  FAIL: export-legacy"; FAILED=1; }
  start 3 $OLD          # v0.19.2 on the directory v0.21 wrote (rollback) and in the v0.21 network
  sleep 15
  ok "v0.19.2 node starts on the exported v0.21 node directory and catches up" "[ -n \"$(h 3)\" ] && [ \$(( $(h 0) - $(h 3) )) -le 2 ]"
  ha=$(h 0); sleep 40; hb=$(h 0)
  echo "1 of 4 on v0.19.2, idle 40 s: $ha -> $hb"
  ok "mixed (1 old): chain keeps finalizing" "[ $hb -gt $ha ]"
  t=$(timed_send 3 6); echo "transfer via the v0.19.2 node: final after ${t} s"
  ok "mixed (1 old): transfer final in under 10 s" "[ \$(echo '$t < 10' | bc) = 1 ]"
  kill $(cat $D/pid2); sleep 2; $B db export-legacy --dir $D --key val2 > /dev/null; start 2 $OLD; sleep 15
  ha=$(h 0); sleep 40; hb=$(h 0)
  echo "2 of 4 on v0.19.2, idle 40 s: $ha -> $hb"
  ok "mixed (2 old): chain keeps finalizing" "[ $hb -gt $ha ]"
  t=$(timed_send 0 7); echo "transfer via a v0.21 node: final after ${t} s"
  ok "mixed (2 old): transfer final in under 10 s" "[ \$(echo '$t < 10' | bc) = 1 ]"
  for i in 2 3; do kill $(cat $D/pid$i); done; sleep 2
  for i in 2 3; do $B db migrate --dir $D --key val$i > $D/migrate$i.txt 2>&1 || { echo "  FAIL: migrate val$i"; FAILED=1; }; done
  for i in 2 3; do start $i $B; done; sleep 15
  ok "back on v0.21 (migrated forward again): all four agree" "[ \"$(h 0) $(h 1) $(h 2) $(h 3)\" = \"$(h 0) $(h 0) $(h 0) $(h 0)\" ]"
  ok "no panics" "! grep -qi panic $D/log*.txt"
else
  echo "(OLD not set: mixed-version checks skipped)"
fi
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
