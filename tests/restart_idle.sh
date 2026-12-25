#!/usr/bin/env bash
# A quiet chain whose nodes are stopped and started while the leader waits for transactions (AUDIT_PREP O27, fixed in v0.28.1): the next payment is final
# at once, not after the 30 s an idle leader may take. Then validators are killed again and again during that wait and around proposals: nobody ever signs two
# proposals for a round, and the chain goes on.
# usage: bash tests/restart_idle.sh    B=<another binary>; KILLS=<how many, default 40>
set -u
cd "$(dirname "$0")/.."; B=${B:-$PWD/target/release/qchain}; D=$(mktemp -d /tmp/qchain-ridle-XXXX); BAD=0; H=127.0.0.1:8650; P=127.0.0.1:965; KILLS=${KILLS:-40}
unset QCHAIN_IDLE_BLOCK_MS # the real 30 s
trap 'kill -9 $(cat "$D"/*/pid* 2>/dev/null) 2>/dev/null; wait 2>/dev/null; rm -rf "$D"' EXIT
ok() { echo "  PASS: $*"; }; bad() { echo "  FAIL: $*"; BAD=1; }
up() { local h=""; [ "$1" = 0 ] && h="--http $H"; "$B" node --dir "$N" --key "val$1" --listen "$P$1" --seeds "${P}0,${P}1" $h >> "$N/log$1" 2>&1 & echo $! > "$N/pid$1"; }
down() { local p; p=$(cat "$N/pid$1"); kill "-${2:-TERM}" "$p" 2>/dev/null; wait "$p" 2>/dev/null; }
st() { curl -s -m 3 "http://$H/api/status" | jq -r "$1" 2>/dev/null; }
answers() { for _ in $(seq 100); do [ -n "$(st .height)" ] && return; sleep 0.2; done; }
pay() { # sends 1 coin and prints how many ms it took until a block had it
  local a s; a=$(st .height); s=$(date +%s%N); "$B" send --dir "$N" --node "${P}0" --from a --to a --amount 1 > "$N/send" 2>&1 &
  local w=$!; for _ in $(seq 400); do [ "$(st .height)" -gt "$a" ] 2>/dev/null && break; sleep 0.1; done; echo $(( ($(date +%s%N) - s) / 1000000 )); wait $w; }
for v in 1 4; do
  N=$D/n$v; "$B" init --plaintext --dir "$N" --validators $v --wallets a > /dev/null; all=$(seq 0 $((v-1)))
  for i in $all; do up $i; done; answers; sleep 8 # past the block time: the leader waits
  for i in $all; do down $i; done; for i in $all; do up $i; done; answers; sleep 5
  t=$(pay); [ "$t" -lt 6000 ] && ok "$v validator(s) restarted during the wait: a payment is final after $t ms" || bad "$v validator(s): the payment took $t ms"
  [ $v = 4 ] || for i in $all; do down $i; done
done
# a leader that is gone for good: payments, each on a quiet chain with another validator off, so that it is the leader's sometimes
worst=0; for i in 1 2 3 1 2 3 1 2 3; do down $i KILL; sleep 2.5; t=$(pay); [ "$t" -gt $worst ] && worst=$t; up $i; sleep 4; done
[ $worst -lt 9000 ] && ok "one of four is off: the slowest of 9 payments took $worst ms" || bad "one of four is off: a payment took $worst ms"
# four validators; one after the other is killed (SIGKILL) at an unlucky moment, and payments go on
RANDOM=7
for k in $(seq "$KILLS"); do
  i=$((1 + RANDOM % 3)); "$B" send --dir "$N" --node "${P}0" --from a --to a --amount 1 > /dev/null 2>&1 &
  sleep "0.$((RANDOM % 90 + 10))"; down $i KILL; sleep "0.$((RANDOM % 9))"; up $i; sleep "1.$((RANDOM % 9))"
done
sleep 5; h=$(st .height); t=$(pay); [ "$(st .height)" -gt "$h" ] && ok "after $KILLS kills the chain goes on: block $(st .height), the last payment $t ms" || bad "the chain stands at $h"
r=$(grep -h "restored consensus state" "$N"/log[123] | grep -c "step Propose"); p=$(grep -h "propose .*(round 0" "$N"/log? | wc -l); echo "  $r starts into the propose step, $p proposals in round 0"
grep -h "EQUIVOCATION\|evidence\|SLASHED\|panicked" "$N"/log? | head -3 | grep . && bad "somebody signed twice, or a panic" || ok "nobody signed two proposals or two votes"
s=$(curl -s "http://$H/api/validators" | grep -c "SLASHED"); [ "$s" = 0 ] && ok "no validator was slashed" || bad "slashed"
down 0; "$B" db verify --deep --dir "$N" --key val0 | tail -1 | grep -q " 0 problem" && ok "every block verifies" || bad "db verify"
[ $BAD = 0 ] && echo "RESTART WHILE IDLE: ALL PASS" || { echo "RESTART WHILE IDLE: FAILED"; exit 1; }
