#!/usr/bin/env bash
# A backup of several GB (docs/STORAGE.md, "Backup and restore"): made of real transfers, checked, executed, restored, backed up again.
# Prints time and memory (peak RSS) of each step; memory must not grow with the file.
#   GB=3 bash tests/backup_big.sh      needs: about 3.3 times GB of free disk, cargo build --release; exit 1 on a failure
set -u
Q=${B:-$PWD/target/release/qchain}; GB=${GB:-3}; MAX_MB=${MAX_MB:-1024}; D=${OUT:-/tmp/claude-0/backup-big-$(date +%s)}; F=0
mkdir -p "$D/r"
say() { if [ "$1" = 0 ]; then echo "  PASS: $2"; else echo "  FAIL: $2"; F=1; fi; }
step() { # name, command...
  local n=$1 t0=$(date +%s.%N); shift
  /usr/bin/time -f '%M' -o "$D/rss" "$@" > "$D/$n.log" 2>&1; local c=$?
  local mb=$(( $(tail -1 "$D/rss") / 1024 ))
  echo "$n: exit $c, $(echo "$(date +%s.%N) $t0" | awk '{printf "%.0f", $1-$2}') s, peak $mb MB; $(grep -v '^$' "$D/$n.log" | tail -1 | cut -c1-170)"
  say $c "$n"
  [ $mb -le "$MAX_MB" ]; say $? "$n: at most $MAX_MB MB of memory"
}
BIG_OUT=$D/a.qbak BIG_MB=$((GB * 1024)) cargo test --release --lib make_a_big -- --ignored --nocapture 2>&1 | grep -E "blocks|panicked"
ls -l "$D/a.qbak" | awk '{print "file:", $5, "bytes"}'
step check "$Q" db check-backup "$D/a.qbak"
step check-deep "$Q" db check-backup "$D/a.qbak" --deep
step restore "$Q" db restore --from "$D/a.qbak" --dir "$D/r" --key x --role rpc
step backup-again "$Q" db backup --dir "$D/r" --key x --out "$D/b.qbak"
# the two files differ only in the head (time, program name) and so in the digest at the end
tip() { grep -o 'to block [0-9a-f]*' "$1" | head -1; }
[ -n "$(tip "$D/check.log")" ] && [ "$(tip "$D/check.log")" = "$(tip "$D/backup-again.log")" ]; say $? "the second backup ends at the same block"
n=$(( $(stat -c %s "$D/b.qbak") - 40 - 32 - 1000000 ))
cmp -s <(tail -c $((n + 32)) "$D/a.qbak" | head -c "$n") <(tail -c $((n + 32)) "$D/b.qbak" | head -c "$n"); say $? "and has the same blocks, byte for byte ($n bytes compared)"
rm "$D/b.qbak"
step verify "$Q" db verify --dir "$D/r" --key x
echo "folder: $D"
[ $F = 0 ] && echo "BACKUP BIG: ALL PASS" || { echo "BACKUP BIG: FAILED"; exit 1; }
