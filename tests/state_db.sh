#!/usr/bin/env bash
# State on disk next to the state in memory (`--state-db`, Phase 2 steps 2 to 4, docs/STORAGE.md), on a live
# 4-validator protocol 3 network: two validators with it, two without, so a difference between them would
# show as different state roots and stop the chain.
# Checks: both kinds agree on every block; roots compared at every block with no error; restarts reuse
# what is stored; SIGKILL; running a while without the option and then with it again; `db verify --deep`
# re-executes the chain and compares; a damaged record is reported by verify, not used by the node.
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
unset QCHAIN_STATE_DB
cd "$(dirname "$0")/.."
B=${B:-./target/release/qchain}; D=/tmp/claude-0/statedb; rm -rf $D; mkdir -p $D
FAILED=0
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
N(){ echo 127.0.0.1:$((9700+$1)); }
start(){ # start <i> [node options]
  local i=$1; shift
  $B node --dir $D --key val$i --listen $(N $i) --seeds $(N 0),$(N 1) --http 127.0.0.1:$((8700+i)) "$@" >> $D/log$i.txt 2>&1 &
  echo $! > $D/pid$i; disown
}
stop(){ kill -${2:-TERM} $(cat $D/pid$1) 2>/dev/null; while kill -0 $(cat $D/pid$1) 2>/dev/null; do sleep 0.1; done; }
api(){ curl -s -m 5 http://127.0.0.1:$((8700+$1))/api/status; }
get(){ api $1 | python3 -c "import json,sys; d=json.load(sys.stdin); print($2)" 2>/dev/null; }
up(){ for _ in $(seq 240); do [ -n "$(get $1 "d['height']")" ] && break; sleep 0.5; done; sleep 3; } # answers again
errs(){ cat $D/log*.txt | grep -c "STATE-DB OFF"; }
last(){ grep "state-db" $D/log$1.txt | tail -1; }
from(){ grep -E "state on disk|state snapshot|replayed" $D/log$1.txt | tail -${2:-1}; } # what the last start used
verify(){ $B db verify --dir $D --key val$1 --deep > $D/verify$1.txt 2>&1; }

$B init --plaintext --dir $D --validators 4 --wallets alice,bob,carol >/dev/null
start 0 --state-db; start 1 --state-db; start 2; start 3
sleep 5
$B deploy --dir $D --node $(N 0) --from bob --wasm contracts/build/token.wasm --arg u64:1000000 --arg str:T --name t --admin bob > $D/deploy.txt 2>&1
ok "token contract deployed" "grep -q 'contract SUCCEEDED' $D/deploy.txt"
( i=0; while :; do i=$((i+1)); $B send --dir $D --node $(N $((i%4))) --from carol --to alice --amount $i >/dev/null 2>&1
    $B call --dir $D --node $(N $((i%4))) --from bob --contract t --method transfer --arg addr:carol --arg u64:1 >> $D/calls.txt 2>&1; done ) & LOAD=$!
$B loadtest --dir $D --node $(N 2) --from alice --txs ${TXS:-20000} > $D/load.txt 2>&1; tail -4 $D/load.txt
ok "the load finished" "grep -qi 'finalized' $D/load.txt"
sleep 3
echo "status: $(get 0 "d['height'],d['state_db']")"
ok "the stored state follows the tip" "[ \"$(get 0 "d['state_db']['height']==d['height']")\" = True ]"
ok "a node without the option has none" "[ \"$(get 2 "d['state_db']")\" = None ]"
echo "restart (SIGTERM) and SIGKILL"
stop 0; start 0 --state-db; up 0; echo "  $(last 0)"
echo "  $(from 0)"
ok "after a normal stop the node starts from the state on disk, no block re-executed" "from 0 | grep -q 'matches the stored blocks.*re-executing the 0 blocks'"
for k in 1 2 3 4 5; do stop 1 KILL; start 1 --state-db; up 1; echo "  $(grep 'state on disk' $D/log1.txt | tail -1 | cut -c1-150)"
  grep "state on disk" $D/log1.txt | tail -1 | grep -qE "re-executing the [01] blocks" || { echo "  FAIL: kill $k: not started from the state on disk"; FAILED=1; }; done
kill $LOAD; wait $LOAD 2>/dev/null; sleep 2
$B upgrade --dir $D --node $(N 0) --from bob --contract t --wasm contracts/build/counter.wasm > $D/upgrade.txt 2>&1
ok "contract upgraded to other code" "grep -q 'contract SUCCEEDED' $D/upgrade.txt"
( i=0; while :; do i=$((i+1)); $B send --dir $D --node $(N 3) --from carol --to alice --amount $i >/dev/null 2>&1; done ) & LOAD=$!
echo "off for a while, then on again"
stop 0; start 0; up 0; stop 0; start 0 --state-db; up 0; echo "  $(last 0)"
ok "an older state is brought up from where it was, not written again" "last 0 | grep -q 'brought up from block'"
echo "a node that never had it turns it on"
stop 2; start 2 --state-db; up 2; echo "  $(last 2)"
ok "the whole state is written" "last 2 | grep -q 'none stored yet; wrote'"
kill $LOAD; wait $LOAD 2>/dev/null; sleep 4
tips=$(for i in 0 1 2 3; do get $i "d['height']"; done | sort -n | tr '\n' ' ')
echo "contract calls that succeeded: $(grep -c 'contract SUCCEEDED' $D/calls.txt)"
ok "contract calls ran" "[ $(grep -c 'contract SUCCEEDED' $D/calls.txt) -ge 10 ]"
echo "heights: $tips  slowest step: $(get 0 "d['state_db']['slowest_ms']") ms"
ok "all four at the same height (within one block)" "[ $(echo $tips | awk '{print $4-$1}') -le 1 ]"
ok "no node switched the state on disk off" "[ $(errs) = 0 ]"
for i in 0 1 2 3; do stop $i; done
for i in 0 1 2; do verify $i; rc=$?
  what=$(grep -o 'state of block.*;' $D/verify$i.txt)
  n(){ echo "$what" | grep -oE "[0-9]+ $1" | cut -d' ' -f1; }
  ok "val$i: verify --deep clean, state equals the re-executed one ($what)" \
     "[ $rc = 0 ] && grep -q 'state on disk equals' $D/verify$i.txt && [ $(n accounts) -ge 100 ] && [ $(n 'contract codes') = 2 ] && [ $(n 'contract storage') -ge 3 ]"
done
verify 3; rc=$?; ok "val3 (never had it): verify clean" "[ $rc = 0 ] && ! grep -q state-db $D/verify3.txt"
echo "damage: one byte in the middle of a stored public key"
python3 - $D/node-val0/keys.dat <<'PY'
import sys
f=open(sys.argv[1],'r+b'); f.seek(8+900); b=f.read(1); f.seek(8+900); f.write(bytes([b[0]^1]))
PY
verify 0; rc=$?; grep PROBLEM $D/verify0.txt
ok "verify reports it" "[ $rc = 1 ] && grep -q 'state-db' $D/verify0.txt"
start 0 --state-db; for i in 1 2 3; do start $i; done; up 0; echo "  $(from 0 2 | head -1 | cut -c1-140)"; echo "  $(last 0)"
ok "the node does not start from it, and writes the state again" "grep -q 'state on disk not used to start: stored state is damaged' $D/log0.txt && last 0 | grep -q 'wrote'"
for i in 0 1 2 3; do stop $i; done; verify 0; rc=$?
ok "clean again" "[ $rc = 0 ] && grep -q 'state on disk equals' $D/verify0.txt"
ok "no node switched the state on disk off at any time" "[ $(errs) = 0 ]"
[ $FAILED = 0 ] && echo "STATE DB: ALL PASS" || echo "STATE DB: FAILED"
exit $FAILED
