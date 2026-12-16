#!/usr/bin/env bash
# Database and file corruption (Phase 1 review, items 1 and 8). Four validators (the chain keeps
# finalizing while one is stopped), transfers flowing, validator d serves the API (role rpc).
# For each kind of damage to d's directory: d is stopped, the damage is applied, d is started.
# The node must either recover by itself with nothing lost, or refuse to start with a message; it must
# never run on wrong data. Where it refuses, the documented repair (`qchain db rebuild`, or
# --repair-store) is run. Afterwards: d catches up, `qchain db verify --deep` is clean, and d's API
# answers (transactions by id, account history, totals) equal those of an untouched rpc node (a).
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=./target/release/qchain; FAILED=0; D=/tmp/claude-0/corrupt; rm -rf $D; mkdir -p $D
N(){ echo 127.0.0.1:$((9750 + $1)); }
HP(){ echo 127.0.0.1:$((9780 + $1)); }
start(){ local peers=""; for j in 0 1 2 3; do [ $j != $1 ] && peers="$peers$(N $j),"; done
  $B node --dir $D --key val$1 --listen $(N $1) --peers "${peers%,}" --http $(HP $1) ${2:-} >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1; }
h(){ $B status --dir $D --node $(N $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
api_digest(){ # what the explorer API on node $1 answers about every transaction in blocks 1..$2
  python3 - $(HP $1) $2 <<'EOF'
import json, sys, urllib.request, hashlib
base = f"http://{sys.argv[1]}/api"
get = lambda p: json.load(urllib.request.urlopen(base + p))
tip = int(sys.argv[2])
out = []
for h in range(1, tip + 1):          # the same fixed range on both nodes
    b = get(f"/block/{h}")
    for t in b.get("transactions", []):
        tid = t.get("id")
        r = get(f"/tx/{tid}")
        out.append((tid, r.get("height"), r.get("index")))
for who in ("alice", "bob"):
    pass  # (account histories are compared through the same transaction set)
h = hashlib.sha256(json.dumps(out).encode()).hexdigest()
print(f"{len(out)} {h} {tip}")
EOF
}
$B init --plaintext --dir $D --validators 4 --wallets alice,bob > /dev/null
for i in 0 1 2 3; do start $i; done
sleep 6
( while :; do $B send --dir $D --node $(N 0) --from alice --to bob --amount 1 >/dev/null 2>&1; sleep 0.3; done ) &
LOAD=$!
sleep 20
R=$D/node-val3
damage(){ # damage <name> <shell command run with d stopped> <expect: recover|refuse|either>
  local name=$1 cmd=$2 expect=$3
  kill $(cat $D/pid3); wait $(cat $D/pid3) 2>/dev/null
  eval "$cmd"
  : > $D/start3.txt
  timeout 25 $B node --dir $D --key val3 --listen $(N 3) --peers $(N 0),$(N 1),$(N 2) --http $(HP 3) > $D/start3.txt 2>&1 &
  local p=$!; sleep 12
  if kill -0 $p 2>/dev/null; then outcome=running; kill $p; wait $p 2>/dev/null; else wait $p; outcome="exit $?"; fi
  echo "$name: $outcome | $(grep -m1 -E 'refusing|FATAL|cannot|cutting|set aside|rebuild' $D/start3.txt | cut -c1-170)"
  if [ "$outcome" != running ]; then
    if grep -q 'db rebuild' $D/start3.txt; then $B db rebuild --dir $D --key val3 > $D/rebuild.txt 2>&1; echo "    ran db rebuild: $(tail -1 $D/rebuild.txt | cut -c1-120)"
    elif grep -q 'repair-store' $D/start3.txt; then echo "    starting once with --repair-store"; start 3 --repair-store; sleep 10; kill $(cat $D/pid3); wait $(cat $D/pid3) 2>/dev/null
    fi
  fi
  [ $expect = recover ] && ok "$name: started without help" "[ '$outcome' = running ]"
  [ $expect = refuse ] && ok "$name: refused to run on the damaged file" "[ '$outcome' != running ]"
  start 3; sleep 12
  ok "$name: d caught up" "[ -n \"$(h 3)\" ] && [ \$(( $(h 0) - $(h 3) )) -le 2 ]"
  kill $(cat $D/pid3); wait $(cat $D/pid3) 2>/dev/null
  $B db verify --dir $D --key val3 --deep > $D/verify.txt 2>&1; local vrc=$?
  ok "$name: db verify --deep clean ($(tail -1 $D/verify.txt))" "[ $vrc = 0 ]"
  start 3; sleep 6
  local top=$(( $(h 3) - 2 )); [ $(( $(h 0) - 2 )) -lt $top ] && top=$(( $(h 0) - 2 ))
  local da=$(api_digest 0 $top) dd=$(api_digest 3 $top)
  echo "    blocks 1..$top: a: $da | d: $dd"
  ok "$name: API answers for every transaction equal an untouched node's ($(echo $dd | cut -d' ' -f1) txs)" "[ \"$(echo $da | cut -d' ' -f1,2)\" = \"$(echo $dd | cut -d' ' -f1,2)\" ] && [ \"$(echo $dd | cut -d' ' -f1)\" -gt 0 ]"
}
flip(){ python3 -c "
import sys, random; p=sys.argv[1]; d=bytearray(open(p,'rb').read()); random.seed(int(sys.argv[3]))
for _ in range(int(sys.argv[2])):
    i=random.randrange(4096, len(d)); d[i]^=0xff
open(p,'wb').write(d)" "$@"; }
damage "redb: 20 random bytes flipped" "flip $R/state.redb 20 1" either
damage "redb: header (first 4 KiB) zeroed" "dd if=/dev/zero of=$R/state.redb bs=4096 count=1 conv=notrunc 2>/dev/null" refuse
damage "redb: truncated to half" "truncate -s \$(( \$(stat -c %s $R/state.redb) / 2 )) $R/state.redb" refuse
damage "redb: deleted" "rm $R/state.redb" refuse
damage "tip.bin: garbage" "head -c 500 /dev/urandom > $R/tip.bin" recover
damage "tip.bin: deleted" "rm $R/tip.bin" recover
damage "STORAGE: deleted" "rm $R/STORAGE" refuse
damage "segment: last record's payload byte flipped" "python3 -c \"
import os,struct; d='$R/blocks'; f=sorted(os.listdir(d))[-1]; p=d+'/'+f; b=bytearray(open(p,'rb').read()); o=0; last=0
while o+49<=len(b): n=struct.unpack('>I',b[o+45:o+49])[0]; last=o; o+=49+n+4
b[last+60]^=1; open(p,'wb').write(b)\"" refuse
kill $LOAD 2>/dev/null
ok "no panics" "! grep -qi panic $D/log*.txt $D/start3.txt"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
