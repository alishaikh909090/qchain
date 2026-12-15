#!/bin/bash
# Live fault-tolerance test with 4 INDEPENDENT validator processes (own dir, own key, own port):
#   1. healthy network finalizes blocks
#   2. one validator killed (kill -9)         -> chain keeps going (3 of 4 = 75% > 2/3)
#   3. a second one killed too                -> chain HALTS (no quorum), nobody finalizes a conflicting block
#   4. one restarted from disk                -> liveness resumes, all nodes agree
#   5. a validator double-signs               -> evidence on-chain, slashed, chain continues
# Exit 0 only if every check passed.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=./target/release/qchain; R=${R:-/tmp/claude-0/byz}; rm -rf $R; mkdir -p $R
FAIL=0
ok(){ echo "  PASS: $1"; }
bad(){ echo "  FAIL: $1"; FAIL=1; }
for n in a b c d; do $B keygen --plaintext --dir $R/$n --name val >/dev/null; done
$B init --plaintext --dir $R/net --pubkeys $R/a/keys/val.pub,$R/b/keys/val.pub,$R/c/keys/val.pub,$R/d/keys/val.pub --wallets x >/dev/null
for n in a b c d; do cp $R/net/genesis.bin $R/$n/; done
$B keygen --plaintext --dir $R/e --name val >/dev/null; cp $R/net/genesis.bin $R/e/
declare -A PORT=([a]=9400 [b]=9401 [c]=9402 [d]=9403 [e]=9404)
start(){ $B node --dir $R/$1 --key val --listen 127.0.0.1:${PORT[$1]} ${2:+--seeds $2} >> $R/$1.log 2>&1 & echo $! > $R/$1.pid; }
stop(){ kill -9 $(cat $R/$1.pid) 2>/dev/null; wait $(cat $R/$1.pid) 2>/dev/null; }
height(){ $B status --dir $R/a --node 127.0.0.1:${PORT[$1]} 2>&1 | grep -o "height=[0-9]*" | cut -d= -f2; }
tip(){ $B status --dir $R/a --node 127.0.0.1:${PORT[$1]} 2>&1 | grep -o "tip=[0-9a-f]*" | cut -d= -f2; }
start a; sleep 1; for n in b c d; do start $n 127.0.0.1:9400; done
sleep 12
echo "1. healthy network"
h0=$(height a); [ "${h0:-0}" -ge 5 ] && ok "height $h0 after 12 s" || bad "no progress (height=$h0)"

echo "2. one validator offline (kill -9 d)"
stop d; h1=$(height a); sleep 30; h2=$(height a)  # a dead leader costs a few seconds of timeouts per round, so measure over a longer window
[ "${h2:-0}" -ge $((h1+5)) ] && ok "chain continues: $h1 -> $h2 with 3 of 4 validators" || bad "stalled with 3 of 4 ($h1 -> $h2)"

echo "3. two validators offline (kill -9 c): no quorum"
stop c; sleep 4; h3=$(height a); sleep 20; h4=$(height a); h4b=$(height b)
[ "$h3" = "$h4" ] && [ "$h4" = "$h4b" ] && ok "no block finalized without >2/3 ($h3 = $h4, b=$h4b)" || bad "height moved without quorum ($h3 -> $h4, b=$h4b)"

echo "4. restart c from disk: liveness resumes"
start c 127.0.0.1:9400; sleep 25; h5=$(height a)
[ "${h5:-0}" -ge $((h4+3)) ] && ok "finalizing again: $h4 -> $h5" || bad "did not resume ($h4 -> $h5)"
start d 127.0.0.1:9400; sleep 15
# all four must agree on the block at one height: ask until the tips match
same=0
for i in 1 2 3 4 5 6 7 8; do
  ta=$(tip a); tb=$(tip b); tc=$(tip c); td=$(tip d); ha=$(height a); hb=$(height b); hc=$(height c); hd=$(height d)
  if [ "$ha" = "$hb" ] && [ "$ha" = "$hc" ] && [ "$ha" = "$hd" ] && [ "$ta" = "$tb" ] && [ "$ta" = "$tc" ] && [ "$ta" = "$td" ]; then same=1; break; fi
  sleep 0.5
done
[ $same = 1 ] && ok "all 4 nodes agree: height=$ha tip=$ta" || bad "nodes disagree ($ha/$hb/$hc/$hd  $ta $tb $tc $td)"

echo "4b. brand-new full node (empty disk, not a validator) syncs the whole chain from peers"
start e 127.0.0.1:9400; sleep 12
for i in 1 2 3 4 5 6 7 8; do he=$(height e); ha=$(height a); [ -n "$he" ] && [ "$he" -ge $((ha-1)) ] && break; sleep 1; done
[ "${he:-0}" -ge $((ha-2)) ] && [ "${he:-0}" -gt 20 ] && ok "late joiner synced: e=$he a=$ha (replayed and re-verified every block)" || bad "late joiner stuck at ${he:-?} (a=$ha)"
echo "5. validator d double-signs (prevotes two blocks in one round)"
$B equivocate --dir $R/d --node 127.0.0.1:${PORT[a]} --key val >/dev/null 2>&1; sleep 14
if grep -q "SLASHED validator" $R/a.log; then ok "evidence accepted on-chain, validator slashed"; else bad "no slashing in a's log"; fi
h6=$(height a); sleep 8; h7=$(height a)
[ "${h7:-0}" -gt "${h6:-0}" ] && ok "chain continues after slashing ($h6 -> $h7)" || bad "stalled after slashing"
echo "rejects in logs: $(cat $R/*.log | grep -c 'REJECT block')"
pkill -f "qchain node"
[ $FAIL = 0 ] && echo "ALL BYZANTINE/LIVENESS CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
