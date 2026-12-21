#!/usr/bin/env bash
# Simulated power cuts (v0.21.1 follow-up, O24). Four validators, transfers flowing. Validator c runs
# on tests/powercut/powercut_fs, a FUSE pass-through that remembers how to undo every write and every
# name change (create, rename, unlink) not yet made durable by fsync. Each round: start c, let it run a
# random 0.5-4 s (every third round after being down 8 s, so it is syncing), SIGKILL it at a moment
# when it has unsynced writes, and cut the power at once, so its disk keeps only what was fsynced:
#   cut        POSIX-strict: unsynced data lost, and names lost unless their directory was fsynced
#   cut-data   unsynced data lost, name changes kept (closer to what ext4 usually does)
#   cut-random a random half of the unsynced writes kept (torn writes), names lost as in "cut"
# Then, on the disk that is left:
#  - `qchain db verify --deep` must pass, or the node must refuse to start and name the fix
#    (--repair-store or db rebuild), and after that fix db verify --deep must pass;
#  - c must hold every block it reported final before the cut, minus the one in flight;
#  - every block c holds must have the same hash as validator a;
#  - at the end c rejoins, and no validator logs a double-sign by c or slashes it (the vote lock in
#    consensus.bin must survive the cuts).
# Usage (root, needs /dev/fuse): CUTS=30 bash tests/storage_powercut.sh
set -u
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
B=${B:-$PWD/target/release/qchain}; CUTS=${CUTS:-30}; PC=$PWD/tests/powercut/powercut_fs
[ -x $PC ] || gcc -O2 -Wall -o $PC tests/powercut/powercut_fs.c $(pkg-config --cflags --libs fuse3) || exit 1
FAILED=0; R=/tmp/claude-0/powercut
for m in $(grep " $R/" /proc/mounts | cut -d' ' -f2); do fusermount3 -u $m; done
rm -rf $R; mkdir -p $R
for n in a b d; do $B keygen --plaintext --dir $R/$n --name val >/dev/null; done
$B keygen --plaintext --dir $R/c.disk --name val >/dev/null    # c's disk, written before any cut
$B init --plaintext --dir $R/net --pubkeys $R/a/keys/val.pub,$R/b/keys/val.pub,$R/c.disk/keys/val.pub,$R/d/keys/val.pub --wallets alice,bob >/dev/null
for n in a b c.disk d; do cp $R/net/genesis.bin $R/$n/; done
sync
mkdir -p $R/c
P(){ case $1 in a) echo 9800;; b) echo 9801;; c) echo 9802;; d) echo 9803;; esac; }
start(){ local dir=$R/$1 extra=""; [ $1 = a ] && extra="--http 127.0.0.1:9890"; [ "${2:-}" ] && dir=$2
  $B node --dir $dir --key val --listen 127.0.0.1:$(P $1) --seeds 127.0.0.1:9800 $extra ${3:-} >> $R/$1.log 2>&1 & echo $! > $R/$1.pid; }
h(){ $B status --dir $R/net --node 127.0.0.1:$(P $1) 2>/dev/null | grep -o "height=[0-9]*" | cut -d= -f2; }
mount_c(){ $PC $R/c.disk $R/c -s -f 2>> $R/powercut.log < /dev/null > /dev/null & echo $! > $R/fs.pid
  for _ in $(seq 100); do grep -q " $R/c " /proc/mounts && return 0; sleep 0.05; done; echo "mount failed"; exit 1; }
for n in a b d; do start $n; sleep 1; done
sleep 6
( while :; do $B send --dir $R/net --node 127.0.0.1:9800 --from alice --to bob --amount 1 >/dev/null 2>&1; sleep 0.2; done ) &
LOAD=$!
sleep 4
declare -A outcome; lost=0; forks=0; maxgap=0; unrecovered=0; dirty=0
modes=(cut cut-data cut-random)
for k in $(seq 1 $CUTS); do
  mode=${modes[$(( (k - 1) % 3 ))]}
  # every third round c stays down for 8 s first, so its restart has blocks to sync
  [ $(( k % 3 )) = 0 ] && sleep 8
  mount_c; start c $R/c
  t=$(python3 -c "import random; print(round(random.uniform(0.5, 4.0), 2))")
  sleep $t
  rep=$(h c)
  # then SIGKILL c at a moment when it has written something not yet durable (waiting at most 3 s),
  # and cut the power right after, with nothing in between that could fsync
  pending=$(python3 $(dirname $PC)/kill_when_dirty.py $R/c/.powercut-ctl $(cat $R/c.pid) 3)
  wait $(cat $R/c.pid) 2>/dev/null
  case $pending in dirty*) dirty=$((dirty+1));; esac
  echo $mode > $R/c/.powercut-ctl; fusermount3 -u $R/c; wait $(cat $R/fs.pid) 2>/dev/null
  rm -rf $R/c.disk/.powercut-stash
  # what is left on the disk
  $B db verify --dir $R/c.disk --key val --deep > $R/v.txt 2>&1; vrc=$?
  how=clean; grep -q "not yet in the database" $R/v.txt && how=clean-inflight
  if [ $vrc != 0 ]; then
    cp -a $R/c.disk $R/failed-disk-$k   # kept for inspection
    # the node itself decides: start it on the disk (no power cuts now) and follow the fix it names
    start c $R/c.disk; sleep 6
    if kill -0 $(cat $R/c.pid) 2>/dev/null; then how=self-recovered; kill $(cat $R/c.pid); wait $(cat $R/c.pid) 2>/dev/null
    else
      msg=$(tail -3 $R/c.log | tr '\n' ' ')
      if echo "$msg" | grep -q -- "--repair-store"; then how=repair-store; start c $R/c.disk --repair-store; sleep 6
      elif echo "$msg" | grep -q "db rebuild"; then how=rebuild; $B db rebuild --dir $R/c.disk --key val >> $R/c.log 2>&1; start c $R/c.disk; sleep 6
      else how=UNRECOVERED; fi
      kill $(cat $R/c.pid) 2>/dev/null; wait $(cat $R/c.pid) 2>/dev/null
    fi
    $B db verify --dir $R/c.disk --key val --deep > $R/v2.txt 2>&1 || { how="$how-STILL-BAD"; }
    echo "cut $k ($mode, after $t s, $pending): db verify exit $vrc [$(grep -m1 -i 'problem\|error\|refus' $R/v.txt | cut -c1-140)] -> $how"
  fi
  case $how in *UNRECOVERED*|*STILL-BAD*) unrecovered=$((unrecovered+1));; esac
  outcome[$mode-$how]=$(( ${outcome[$mode-$how]:-0} + 1 ))
  out=$(python3 - "$R/c.disk/node-val" "$rep" <<'EOF'
import json, os, struct, sys, urllib.request
d, rep = sys.argv[1], sys.argv[2]
recs = {}
for f in sorted(os.listdir(f"{d}/blocks")) if os.path.isdir(f"{d}/blocks") else []:
    b = open(f"{d}/blocks/{f}", "rb").read(); o = 0
    while o + 49 <= len(b) and b[o:o+4] == b"QBLK":
        h = struct.unpack(">Q", b[o+5:o+13])[0]; hh = b[o+13:o+45].hex(); n = struct.unpack(">I", b[o+45:o+49])[0]
        if o + 49 + n + 4 > len(b): break
        recs[h] = hh; o += 49 + n + 4
top = max(recs) if recs else 0
tip = top + 1 if os.path.exists(f"{d}/tip.bin") else top
mism = 0
for h in sorted(recs)[-60:]:
    a = json.load(urllib.request.urlopen(f"http://127.0.0.1:9890/api/block/{h}"))
    if a.get("hash") != recs[h]: mism += 1
print(tip, int(rep) if rep.isdigit() else 0, mism)
EOF
)
  read stored reported mism <<< "$out"
  gap=$(( reported - stored )); [ $gap -gt $maxgap ] && maxgap=$gap
  [ $gap -gt 1 ] && { lost=$((lost+1)); echo "cut $k ($mode): reported height $reported, stored only $stored"; }
  [ "$mism" != 0 ] && { forks=$((forks+1)); echo "cut $k ($mode): $mism block hashes differ from validator a"; }
done
kill $LOAD 2>/dev/null
start c $R/c.disk; sleep 10
ha=$(h a); hc=$(h c)
echo "after $CUTS power cuts:"
for key in $(echo "${!outcome[@]}" | tr ' ' '\n' | sort); do echo "  $key: ${outcome[$key]}"; done
echo "  reported-but-not-stored (>1 block): $lost; hash mismatches: $forks; largest reported-minus-stored gap: $maxgap; final heights a=$ha c=$hc"
echo "  cuts made while c had unsynced writes or names: $dirty of $CUTS"
echo "  powercut_fs: $(grep -c CUT $R/powercut.log) cuts; $(grep 'CUT' $R/powercut.log | awk '{s+=$8; w+=$12} END {print s " name operations and " w " writes undone in all"}')"
[ $unrecovered = 0 ] && echo "  PASS: every cut left a disk that verifies, or that the node repairs by the fix it names" || { echo "  FAIL: $unrecovered cuts left a disk that could not be recovered"; FAILED=1; }
[ $lost = 0 ] && [ $forks = 0 ] && echo "  PASS: nothing reported final was lost, no block differs from validator a" || { echo "  FAIL: lost or differing blocks"; FAILED=1; }
[ -n "$hc" ] && [ $((ha - hc)) -le 2 ] && echo "  PASS: c rejoined and caught up" || { echo "  FAIL: c did not catch up"; FAILED=1; }
ev=$(grep -hE "SLASHED|double-sign|evidence" $R/a.log $R/b.log $R/d.log | head -3)
[ -z "$ev" ] && echo "  PASS: no validator saw a double-sign by c, nothing slashed" || { echo "  FAIL: $ev"; FAILED=1; }
grep -qi panic $R/*.log && { echo "  FAIL: panic in a log"; FAILED=1; }
for f in $R/*.pid; do kill $(cat $f) 2>/dev/null; done
[ $FAILED = 0 ] && echo "ALL CHECKS PASSED" || { echo "SOME CHECKS FAILED"; exit 1; }
