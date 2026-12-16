#!/usr/bin/env bash
# A stand-in for the laptop's pubnet-protocol2 directory (Phase 1 review, item 4), which is 602 MB
# per node and could not be copied here. Builds a chain of the same kind with an OLD binary
# (OLD=v0.19.2, protocol 2, 100,000 transfers: about 600 MB of blocks.bin per node), then, on COPIES
# only, runs what an operator would: db migrate, db verify --deep, a start of the new node on it,
# db export-legacy, and checks the original files never change.
# Usage: OLD=<v0.19.2 binary> TXS=100000 bash tests/legacy_bigchain.sh
#        REUSE=1 bash tests/legacy_bigchain.sh   (keeps the chain built by an earlier run, redoes the checks)
set -u
B=./target/release/qchain; TXS=${TXS:-100000}; REUSE=${REUSE:-0}
FAILED=0; D=/tmp/claude-0/big
# peak memory (KB) and wall time of one command, without /usr/bin/time: python's rusage of the child
timed(){ out=$1; shift; python3 -I -c '
import resource, subprocess, sys, time
t = time.time(); rc = subprocess.call(sys.argv[2:], stdout=open(sys.argv[1], "w"), stderr=subprocess.STDOUT)
print(f"peak memory {resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss} KB, wall {time.time() - t:.1f} s")
sys.exit(rc)' "$out" "$@"; }
N(){ echo 127.0.0.1:$((9900 + $1)); }
ok(){ if eval "$2"; then echo "  PASS: $1"; else echo "  FAIL: $1"; FAILED=1; fi; }
if [ "$REUSE" = 1 ] && [ -s $D/node-val0/blocks.bin ]; then
  rm -rf $D/copy $D/copy2; echo "reusing the chain built earlier"
else
OLD=${OLD:?a v0.19.2 binary}
rm -rf $D; mkdir -p $D
$OLD init --plaintext --dir $D --validators 4 --wallets faucet --protocol 2 > /dev/null
for i in 0 1 2 3; do
  p=""; for j in 0 1 2 3; do [ $j != $i ] && p="$p$(N $j),"; done
  $OLD node --dir $D --key val$i --listen $(N $i) --peers "${p%,}" > $D/log$i.txt 2>&1 & echo $! > $D/pid$i
done
sleep 6
t0=$(date +%s)
$OLD loadtest --dir $D --node $(N 0) --from faucet --txs $TXS > $D/load.txt 2>&1
echo "load: $(tail -1 $D/load.txt) ($(( $(date +%s) - t0 )) s)"
sleep 5
for i in 0 1 2 3; do kill $(cat $D/pid$i); done; sleep 3
fi
O=$D/node-val0
ls -la $O/blocks.bin | awk '{print "blocks.bin of val0: " $5 " bytes"}'
sha256sum $O/blocks.bin $O/tip.bin > $D/original.sha
# everything below works on a copy; the original directory is only read
mkdir -p $D/copy && cp -r $O $D/copy/node-val0 && cp $D/genesis.bin $D/copy/ && cp -r $D/keys $D/copy/
mt=$(timed $D/migrate.txt $B db migrate --dir $D/copy --key val0); mrc=$?
echo "migrate: $(tail -1 $D/migrate.txt | cut -c1-200)"
echo "  $mt"
ok "migrate succeeded" "[ $mrc = 0 ]"
vt=$(timed $D/verify.txt $B db verify --dir $D/copy --key val0 --deep); vrc=$?
echo "verify --deep: $(tail -1 $D/verify.txt); $vt"
ok "db verify --deep clean" "[ $vrc = 0 ]"
ok "the migrated copy's moved-aside blocks.bin is the original, unchanged" "[ \"$(sha256sum < $D/copy/node-val0/legacy-v0.20/blocks.bin)\" = \"$(sha256sum < $O/blocks.bin)\" ]"
# the new node starts on the migrated copy (alone: it cannot finalize, but it must load the chain)
$B node --dir $D/copy --key val0 --listen 127.0.0.1:9910 > $D/start.txt 2>&1 & p=$!
for s in $(seq 1 120); do grep -q 'node up' $D/start.txt && break; sleep 1; done
echo "start on the copy: $(grep -E 'replayed|snapshot|node up' $D/start.txt | head -2 | cut -c1-150 | tr '\n' ' ')"
ok "v0.21 node loads the migrated chain at the same height" "grep -q \"height=$(grep -o 'at height [0-9]*' $D/migrate.txt | grep -o '[0-9]*')\" $D/start.txt"
kill $p; sleep 2
mkdir -p $D/copy2 && cp -r $D/copy/node-val0 $D/copy2/ && cp $D/genesis.bin $D/copy2/ && rm -rf $D/copy2/node-val0/legacy-v0.20
$B db export-legacy --dir $D/copy2 --key val0 > $D/export.txt 2>&1
ok "export-legacy gives back the original blocks.bin and tip.bin byte for byte" \
   "[ \"$(sha256sum < $D/copy2/node-val0/blocks.bin)\" = \"$(sha256sum < $O/blocks.bin)\" ] && [ \"$(sha256sum < $D/copy2/node-val0/tip.bin)\" = \"$(sha256sum < $O/tip.bin)\" ]"
ok "the original directory was not changed" "sha256sum -c --quiet $D/original.sha && [ ! -e $O/STORAGE ]"
pkill -f "qchain node"
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
