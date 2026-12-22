#!/usr/bin/env bash
# Both modes on a small server: four validators, each allowed only LIM MiB of memory (cgroup, file cache included, no
# swap). 0 and 1 run normally, 2 and 3 with --low-memory. ACCOUNTS accounts, load, both --low-memory nodes killed and
# started again, load again. None may be stopped by the memory limit, all must be level, `db verify` must be clean.
# Needs root and cgroup v1 (Linux). usage: sudo ACCOUNTS=380000 LIM=512 TXS=5000 bash tests/small_memory.sh
set -u; cd "$(dirname "$0")/.."; export QCHAIN_IDLE_BLOCK_MS=1000; N=${ACCOUNTS:-380000}; LIM=${LIM:-512}; TX=${TXS:-5000}; FAILED=0; D=/tmp/claude-0/vps$RANDOM; mkdir -p $D; B=./target/release/qchain; C=/sys/fs/cgroup/memory/qchain-small
mkdir -p $C && [ -e $C/memory.limit_in_bytes ] || { echo "needs root and cgroup v1"; exit 2; }
bad(){ echo "  FAIL: $1"; FAILED=1; }
$B init --plaintext --dir $D --validators 4 --wallets alice,bob,carol > /dev/null
./target/release/examples/big_genesis $D/genesis.bin $N $D/genesis.bin 2>&1 | tail -1
for i in 0 1 2 3; do mkdir -p $C/v$i; echo $((LIM<<20)) > $C/v$i/memory.limit_in_bytes; done
st(){ i=$1; shift; ( echo $BASHPID > $C/v$i/cgroup.procs; echo $BASHPID > $D/pid$i; exec $B node --dir $D --key val$i --listen 127.0.0.1:$((9750+i)) --seeds 127.0.0.1:9750,127.0.0.1:9751 --http 127.0.0.1:$((8750+i)) "$@" >> $D/log$i.txt 2>&1 ) & }
get(){ curl -s -m 5 http://127.0.0.1:$((8750+$1))/api/status | python3 -c "import json,sys; d=json.load(sys.stdin); print($2)" 2>/dev/null; }
show(){ for i in 0 1 2 3; do echo "  $1 val$i: $(awk '/VmRSS/{r=$2}/VmHWM/{h=$2}END{printf "%d MB (peak %d)", r/1024, h/1024}' /proc/$(cat $D/pid$i)/status 2>/dev/null || echo GONE) height $(get $i "d['height']") oom $(grep -o 'oom_kill [0-9]*' $C/v$i/memory.oom_control)"; done; }
st 0; sleep 0.3; st 1; st 2 --low-memory; st 3 --low-memory
for i in 0 1 2 3; do for _ in $(seq 400); do [ -n "$(get $i "d['height']")" ] && break; sleep 0.25; done; done; sleep 5; show start
$B loadtest --dir $D --node 127.0.0.1:9750 --from alice --txs $TX 2>&1 | tail -1; show load
kill -9 $(cat $D/pid2) $(cat $D/pid3); sleep 1; st 2 --low-memory; st 3 --low-memory; sleep 15; show restarted
$B loadtest --dir $D --node 127.0.0.1:9750 --from bob --txs $TX 2>&1 | tail -1; show load2
sleep 3; hs=$(for i in 0 1 2 3; do get $i "d['height']"; done | sort -n); set -- $hs
[ $# = 4 ] && [ $(($4 - $1)) -le 1 ] || bad "not all four run and are level: $hs"
for i in 0 1 2 3; do grep -q 'oom_kill 0' $C/v$i/memory.oom_control || bad "val$i was stopped by the memory limit"; done
for i in 0 1 2 3; do kill $(cat $D/pid$i) 2>/dev/null; done; sleep 3
for i in 0 1 2 3; do $B db verify --dir $D --key val$i > $D/v.txt 2>&1 || bad "db verify val$i: $(tail -1 $D/v.txt)"; done
grep -qE "FATAL|panicked" $D/log*.txt && bad "$(grep -hE 'FATAL|panicked' $D/log*.txt | head -2)"
rmdir $C/v* $C 2>/dev/null
[ $FAILED = 0 ] && echo "SMALL MEMORY ($LIM MiB each, $N accounts): ALL PASS" || { echo "SMALL MEMORY: FAILED"; exit 1; }
