#!/usr/bin/env bash
# Runs tests/net_faults.py RUNS times (unchanged) and, for check B of each run, lists how every
# height in its 30 s window was finalized (round 0, or round 1 after the isolated leader's timeout),
# read from validator 0's own FINAL log lines. Used to explain check B's intermittent failures.
# Usage (root): RUNS=8 bash tests/net_faults_repeat.sh
set -u
RUNS=${RUNS:-8}; OUT=${OUT:-/tmp/claude-0/nfrepeat}; mkdir -p $OUT; : > $OUT/summary.txt
for r in $(seq 1 $RUNS); do
  pkill -f "qchain node"; sleep 2
  python3 tests/net_faults.py > $OUT/run$r.txt 2>&1
  b=$(grep "the other three kept finalizing" $OUT/run$r.txt | head -1)
  stop=$(grep -o "isolated node stopped at [0-9]*" $OUT/run$r.txt | grep -o "[0-9]*$" | head -1)
  plus=$(echo "$b" | grep -o "+[0-9]*" | tr -d +)
  rounds=$(grep -h "FINAL" /tmp/qnet-faults/n0/log.txt | awk '{print substr($3,2), $NF}' | sed 's/round=//' |
    awk -v s="${stop:-0}" -v n="${plus:-0}" '$1 > s && $1 <= s + n {print $2}' | sort | uniq -c | awk '{printf "round %s: %s  ", $2, $1}')
  echo "run $r: $(echo $b | cut -c1-70) | window heights $((stop + 1))..$((stop + plus)): $rounds| other checks failed: $(grep -c '  FAIL' $OUT/run$r.txt | awk -v f="$(echo $b | grep -c FAIL)" '{print $1 - f}')" | tee -a $OUT/summary.txt
done
pkill -f "qchain node"
echo "check B: $(grep -c 'PASS: the other' $OUT/summary.txt) passed, $(grep -c 'FAIL: the other' $OUT/summary.txt) failed of $RUNS"
