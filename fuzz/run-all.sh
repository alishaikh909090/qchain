#!/usr/bin/env bash
# Run every qchain fuzz target (libFuzzer via cargo-fuzz), two at a time, for SECS seconds each.
# Stable Rust works with RUSTC_BOOTSTRAP=1 (cargo-fuzz passes -Z flags); nightly needs nothing extra.
set -uo pipefail
cd "$(dirname "$0")"
SECS=${SECS:-720}
export RUSTC_BOOTSTRAP=1
BAD=$(mktemp -u)   # made by a target that failed (they run in the background)
run() {
  local t=$1 extra=${2:-}
  mkdir -p "corpus/$t"
  cargo fuzz run -O "$t" "corpus/$t" $( [ -d "seeds/$t" ] && echo "seeds/$t" ) -- -max_total_time="$SECS" -print_final_stats=1 $extra 2>&1 \
    | stdbuf -oL grep -E "pulse|DONE|INITED|Done|SUMMARY|ERROR|panicked|stat::number_of_executed_units|crash-" \
    | stdbuf -oL sed "s/^/[$t] /"
  local c=${PIPESTATUS[0]}
  echo "[$t] exit=$c"
  [ "$c" = 0 ] || touch "$BAD"
}
echo "qchain fuzzing — $(date -u '+%Y-%m-%d %H:%M UTC') — ${SECS}s per target, 2 in parallel"
run codec_decode & run spv_verify & wait
run state_machine "-max_len=512" & run anchor_parse & wait
run p2p_handshake & run contract_exec "-max_len=8192" & wait
run store_record & run state_tree "-max_len=1024" & wait
run backup_read "-max_len=30000" & run http_head "-max_len=20000" & wait
if [ -e "$BAD" ]; then rm "$BAD"; echo "FUZZING FAILED: see above"; exit 1; fi
echo "ALL FUZZ TARGETS FINISHED"
