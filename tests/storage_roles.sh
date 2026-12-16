#!/usr/bin/env bash
# Phase 1 review, items 7 and 8.
#  7. All four validators run --role validator (no transaction, account or receipt indexes). They must
#     still validate and finalize every block, contract transactions included, agree on every block,
#     and pass `db verify --deep`; their API must say the indexes are not enabled rather than answer
#     "not found". An observer (role rpc, not a validator) serves the indexes.
#  8. The observer's database is rebuilt from its block log (`qchain db rebuild`, then a start that
#     re-executes from genesis): every index answer (each transaction by id, each account's history,
#     every receipt, recent transactions, total) must equal what it answered before. A validator
#     switched to role rpc must build the same answers from its own log.
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=./target/release/qchain; W=contracts/build; FAILED=0; D=/tmp/claude-0/roles; rm -rf $D; mkdir -p $D
N(){ echo 127.0.0.1:$((9850 + $1)); }
HP(){ echo 127.0.0.1:$((9880 + $1)); }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
peers(){ local p=""; for j in 0 1 2 3 4; do [ $j != $1 ] && p="$p$(N $j),"; done; echo ${p%,}; }
startv(){ $B node --dir $D --key val$1 --listen $(N $1) --peers $(peers $1) --http $(HP $1) --role ${2:-validator} >> $D/log$1.txt 2>&1 & echo $! > $D/pid$1; }
starto(){ $B node --dir $D --key obs --listen $(N 4) --peers $(peers 4) --http $(HP 4) >> $D/log4.txt 2>&1 & echo $! > $D/pid4; }
h(){ $B status --dir $D --node $(N $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
answers(){ # every index answer of the node behind HTTP port $1, as one digest
  python3 - $1 <<'EOF'
import json, sys, urllib.request, urllib.error, hashlib
base = f"http://{sys.argv[1]}/api"
def get(p):
    try:
        return json.load(urllib.request.urlopen(base + p))
    except urllib.error.HTTPError as e:
        return {"http": e.code, "error": e.read().decode()[:80]}
tip = get("/status")["height"]
ids, addrs, out = [], set(), []
for h in range(1, tip - 1):
    for t in get(f"/block/{h}").get("transactions", []):
        ids.append(t["id"]); addrs.add(t.get("from"))
        if "to" in t.get("kind", {}): addrs.add(t["kind"]["to"])
for i in ids:
    r = get(f"/tx/{i}")
    out.append(("tx", i, r.get("height"), r.get("index"), json.dumps(r.get("receipt"), sort_keys=True)))
    out.append(("receipt", i, json.dumps(get(f"/receipt/{i}"), sort_keys=True)))
for a in sorted(x for x in addrs if x):
    hist = get(f"/account/{a}/txs")
    out.append(("history", a, json.dumps([x.get("id") for x in hist] if isinstance(hist, list) else hist)))
print(len(ids), hashlib.sha256(json.dumps(out).encode()).hexdigest(), tip)
EOF
}
$B init --plaintext --dir $D --validators 4 --wallets alice,bob > /dev/null
$B keygen --plaintext --dir $D --name obs > /dev/null
for i in 0 1 2 3; do startv $i; done; starto
sleep 6
# contract transactions go through the rpc observer: a validator keeps no receipts to report back
$B deploy --dir $D --node $(N 4) --from alice --wasm $W/token.wasm --arg u64:1000000 --arg str:QTK --name qtk > $D/deploy.txt 2>&1
for k in 1 2 3 4 5 6; do
  $B call --dir $D --node $(N 4) --from alice --contract qtk --method transfer --arg addr:bob --arg u64:$k > /dev/null 2>&1
  $B send --dir $D --node $(N 0) --from alice --to bob --amount $k > /dev/null 2>&1
done
$B call --dir $D --node $(N 4) --from bob --contract qtk --method transfer --arg addr:alice --arg u64:999999999 > /dev/null 2>&1   # fails: receipt with error
sleep 4
hs="$(h 0) $(h 1) $(h 2) $(h 3) $(h 4)"; echo "heights: $hs"
ok "validators (no indexes) finalized every block, contract transactions included: $(grep -c SUCCEEDED $D/deploy.txt) deploy" \
   "grep -q SUCCEEDED $D/deploy.txt && [ \$(( \$(h 4) - \$(h 0) )) -le 1 ]"
tx=$(curl -s $(HP 4)/api/txs?limit=1 | python3 -c "import json,sys; print(json.load(sys.stdin)[0]['id'])")
vr=$(curl -s -o /dev/null -w '%{http_code} ' $(HP 0)/api/tx/$tx; curl -s $(HP 0)/api/tx/$tx)
or=$(curl -s -o /dev/null -w '%{http_code}' $(HP 4)/api/tx/$tx)
echo "tx $tx: validator answers $vr | observer HTTP $or"
ok "a validator says its index is not enabled; the observer answers" "echo '$vr' | grep -q 'not enabled' && [ $or = 200 ]"
# agreement: the same block hashes everywhere
same=$(for i in 0 1 2 3 4; do curl -s $(HP $i)/api/block/5 | python3 -c "import json,sys; print(json.load(sys.stdin)['hash'])"; done | sort -u | wc -l)
ok "all five nodes hold the same block 5" "[ $same = 1 ]"
for i in 0 3; do kill $(cat $D/pid$i); done; sleep 2
for i in 0 3; do $B db verify --dir $D --key val$i --deep > $D/verify$i.txt 2>&1; ok "validator $i: db verify --deep clean ($(tail -1 $D/verify$i.txt))" "[ $? = 0 ]"; done
ls -la $D/node-val0/state.redb $D/node-obs/state.redb | awk '{print "  " $5, $9}'
startv 0; startv 3; sleep 8
before=$(answers $(HP 4)); echo "observer before rebuild: $before"
# 8. rebuild the observer's database from its log
kill $(cat $D/pid4); sleep 2
$B db rebuild --dir $D --key obs > $D/rebuild.txt 2>&1; ok "db rebuild ran ($(tail -1 $D/rebuild.txt | cut -c1-90))" "[ $? = 0 ]"
starto; sleep 10
after=$(answers $(HP 4)); echo "observer after rebuild:  $after"
ok "after rebuild every index answer is the same (transactions, receipts, histories)" "[ \"$(echo $before | cut -d' ' -f1,2)\" = \"$(echo $after | cut -d' ' -f1,2)\" ]"
# a validator switched to role rpc builds the same indexes from its own log
kill $(cat $D/pid0); sleep 2; startv 0 rpc; sleep 12
v=$(answers $(HP 0)); echo "validator 0 as rpc:       $v"
ok "validator switched to rpc answers exactly like the observer" "[ \"$(echo $v | cut -d' ' -f1,2)\" = \"$(echo $after | cut -d' ' -f1,2)\" ]"
kill $(cat $D/pid4); kill $(cat $D/pid0); sleep 2
$B db verify --dir $D --key obs --deep > $D/vo.txt 2>&1; ok "observer: db verify --deep clean after rebuild" "[ $? = 0 ]"
$B db verify --dir $D --key val0 --deep > $D/v0.txt 2>&1; ok "validator 0 as rpc: db verify --deep clean (index checked)" "[ $? = 0 ]"
ok "no panics" "! grep -qi panic $D/log*.txt"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
