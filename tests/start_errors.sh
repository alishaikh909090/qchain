#!/usr/bin/env bash
# A node that cannot start says why in one sentence, without a panic. Code 2: wrong files, nothing is changed. Code 75: the port is
# taken (systemd tries again, deploy/qchain-node.service); the same command works once it is free.
# usage: bash tests/start_errors.sh    needs: cargo build --release, python3; B=<another binary>
set -u; cd "$(dirname "$0")/.."; B=${B:-./target/release/qchain}; D=$(mktemp -d /tmp/qstart.XXXXXX); FAILED=0; P=9890
python3 -c "import socket,time; a=[socket.create_server(('127.0.0.1',p)) for p in ($P,$P+1)]; time.sleep(120)" & busy=$!
trap 'kill $busy 2>/dev/null; rm -rf "$D"' EXIT; sleep 1
"$B" init --plaintext --dir "$D/n" --validators 1 --wallets a > /dev/null
t(){ what=$1 code=$2 want=$3; shift 3; sum(){ find "$D" -type f ! -name out ! -name lock -exec sha256sum {} + | sort; }; a=$(sum)
  timeout 20 "$B" node "$@" > "$D/out" 2>&1; c=$?
  if [ $c = $code ] && grep -q "cannot start: .*$want" "$D/out" && ! grep -q panicked "$D/out" && { [ $code = 75 ] || [ "$a" = "$(sum)" ]; }; then echo "  PASS: $what: $(grep -m1 'cannot start' "$D/out" | sed "s#$D/##g")"
  else echo "  FAIL: $what (code $c)"; tail -3 "$D/out"; FAILED=1; fi; }
N="--dir $D/n --key val0"
t "the port of the node is taken" 75 "listen 127.0.0.1:$P" $N --listen 127.0.0.1:$P
t "the port of the pages is taken" 75 "http 127.0.0.1:$((P+1))" $N --listen 127.0.0.1:$((P+2)) --http 127.0.0.1:$((P+1))
t "no key file" 2 "keys/nokey.seed cannot be read" --dir "$D/n" --key nokey --listen 127.0.0.1:$((P+2))
t "no genesis.bin" 2 "genesis.bin cannot be read" --dir "$D/nothing" --key val0 --listen 127.0.0.1:$((P+2))
mkdir "$D/bad"; cp -r "$D/n/keys" "$D/bad/"; echo hello > "$D/bad/genesis.bin"
t "a wrong genesis.bin" 2 "not a valid genesis file" --dir "$D/bad" --key val0 --listen 127.0.0.1:$((P+2))
kill $busy; wait $busy 2>/dev/null
"$B" node $N --listen 127.0.0.1:$P --http 127.0.0.1:$((P+1)) > "$D/out" 2>&1 & p=$!; sleep 5
curl -s -m 5 http://127.0.0.1:$((P+1))/api/status | grep -q '"height"' && echo "  PASS: with the ports free the same directory starts" || { echo "  FAIL: it does not start afterwards"; tail -3 "$D/out"; FAILED=1; }
kill $p
# a command that finds no node says so too: code 1, one sentence
wait $p 2>/dev/null; "$B" status --dir "$D/n" --node 127.0.0.1:$P > "$D/out" 2>&1; c=$?
[ $c = 1 ] && grep -q "no connection to the node at 127.0.0.1:$P" "$D/out" && ! grep -q panicked "$D/out" && echo "  PASS: $(cut -c1-90 "$D/out")..." || { echo "  FAIL: status without a node (code $c)"; tail -3 "$D/out"; FAILED=1; }
# whoever reads the output may stop reading: the node goes on, and a command finishes its work (v0.26.0 panicked in the middle)
# (a block every second: the leader of a restarted chain would else let its idle wait of 30 s pass first, AUDIT_PREP O27)
( QCHAIN_IDLE_BLOCK_MS=1000 "$B" node $N --listen 127.0.0.1:$P --http 127.0.0.1:$((P+1)) 2>&1 & echo $! > "$D/pid"; wait ) | head -1 > /dev/null & sleep 6
h=$(curl -s -m 5 http://127.0.0.1:$((P+1))/api/status | grep -o '"height":[0-9]*'); [ -n "$h" ] && echo "  PASS: nobody reads the node's output any more, and it goes on" || { echo "  FAIL: the node ended with its reader"; FAILED=1; }
"$B" deploy --dir "$D/n" --node 127.0.0.1:$P --from a --wasm contracts/build/counter.wasm --name c 2> "$D/out" | head -1 > /dev/null
for _ in $(seq 40); do [ -s "$D/n/contracts/c" ] && break; sleep 0.5; done # head ends long before the block is final
[ -s "$D/n/contracts/c" ] && ! grep -q panicked "$D/out" && echo "  PASS: a deploy whose output nobody reads still saves the name" || { echo "  FAIL: deploy | head -1"; cat "$D/out"; FAILED=1; }
kill "$(cat "$D/pid")" 2>/dev/null
[ $FAILED = 0 ] && echo "START ERRORS: ALL PASS" || { echo "START ERRORS: FAILED"; exit 1; }
