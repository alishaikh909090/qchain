#!/usr/bin/env bash
# Runs tests/net_faults.py RUNS times and, for check B of each run, prints the original count check
# and the time-based B-time check side by side, and lists how every
# height in its 30 s window was finalized (round 0, or round 1 after the isolated leader's timeout),
# read from validator 0's own FINAL log lines. Used to explain check B's intermittent failures.
# Usage (root): RUNS=8 bash tests/net_faults_repeat.sh
set -u
RUNS=${RUNS:-8}; OUT=${OUT:-/tmp/claude-0/nfrepeat}; mkdir -p $OUT; : > $OUT/summary.txt
for r in $(seq 1 $RUNS); do
  pkill -f "qchain node"; sleep 2
  python3 tests/net_faults.py > $OUT/run$r.txt 2>&1
  b=$(grep "the other three kept finalizing" $OUT/run$r.txt | head -1 | sed "s/ (reported, not gating)//")
  stop=$(grep -o "isolated node stopped at [0-9]*" $OUT/run$r.txt | grep -o "[0-9]*$" | head -1)
  plus=$(echo "$b" | grep -o "+[0-9]*" | tr -d +)
  rounds=$(grep -h "FINAL" /tmp/qnet-faults/n0/log.txt | awk '{print substr($3,2), $NF}' | sed 's/round=//' |
    awk -v s="${stop:-0}" -v n="${plus:-0}" '$1 > s && $1 <= s + n {print $2}' | sort | uniq -c | awk '{printf "round %s: %s  ", $2, $1}')
  bt=$(grep -oE "(PASS|FAIL): B-time" $OUT/run$r.txt | head -1 | cut -d: -f1)
  win=$(grep -o "count window as measured: .*" $OUT/run$r.txt | head -1)
  others=$(grep -E "^  FAIL" $OUT/run$r.txt | grep -vc -e "kept finalizing" -e "B-time")
  echo "run $r: $(echo $b | cut -c1-70) | B-time: $bt | window heights $((stop + 1))..$((stop + plus)): $rounds| other checks failed: $others" | tee -a $OUT/summary.txt
  echo "       $win" >> $OUT/summary.txt
  grep "B-time per height" $OUT/run$r.txt | head -1 | sed 's/^/       /' >> $OUT/summary.txt
  grep -oE "(PASS|FAIL): C precondition.*" $OUT/run$r.txt | head -1 | sed 's/^/       /' >> $OUT/summary.txt
  grep -E "(PASS|FAIL): three validators keep" $OUT/run$r.txt | cut -c1-8 | sed 's/^/       check C:/' >> $OUT/summary.txt
  grep "C per height" $OUT/run$r.txt | head -1 | sed 's/^/       /' >> $OUT/summary.txt
  grep "C timeline" $OUT/run$r.txt | head -1 | sed 's/^/       /' >> $OUT/summary.txt
  # keep the node logs of any run where a check failed or a height needed round 2 or more
  if grep -q "^  FAIL" $OUT/run$r.txt || grep -h "FINAL" /tmp/qnet-faults/n*/log.txt | grep -qE "round=([2-9]|[1-9][0-9])"; then
    mkdir -p $OUT/logs-run$r; for n in 0 1 2 3; do cp /tmp/qnet-faults/n$n/log.txt $OUT/logs-run$r/n$n.txt; done
  fi
done
pkill -f "qchain node"
echo "check B (count): $(grep -c 'PASS: the other' $OUT/summary.txt) passed, $(grep -c 'FAIL: the other' $OUT/summary.txt) failed of $RUNS"
echo "check B-time:    $(grep -c 'B-time: PASS' $OUT/summary.txt) passed, $(grep -c 'B-time: FAIL' $OUT/summary.txt) failed of $RUNS"
