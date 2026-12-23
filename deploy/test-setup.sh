#!/usr/bin/env bash
# Rehearse deploy/setup-node.sh on one machine: four "servers" are four --root directories.
# Each node is then started with exactly the command and environment the systemd unit uses
# (ExecStart line + /etc/qchain/node.env + passphrase credential). systemd itself is not run here.
# blocks every second even when idle, as these checks were written for (default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
cd "$(dirname "$0")/.."
cargo build --release -q || exit 1
T=/tmp/qchain-deploy-test
rm -rf $T; mkdir -p $T
pkill -f "qchain node" 2>/dev/null; sleep 0.5
fail() { echo "FAIL: $*"; pkill -f "qchain node"; exit 1; }
B=./target/release/qchain
export QCHAIN_PASSPHRASE='deploy test passphrase'

echo "== founders: genesis with 4 encrypted validator keys"
$B init --dir $T/founder --validators 4 --wallets faucet --encrypt | tail -1
SHA=$(python3 -c "import hashlib;print(hashlib.sha3_256(open('$T/founder/genesis.bin','rb').read()).hexdigest())")
echo "published genesis sha3: $SHA"

run_unit() { # start a node the way qchain-node.service does
  local r=$1
  local args; args=$(sed -n 's/^QCHAIN_NODE_ARGS=//p' $r/etc/qchain/node.env)
  local exec; exec=$(sed -n 's/^ExecStart=//p' $r/etc/systemd/system/qchain-node.service)
  exec=${exec//\/usr\/local\/bin\/qchain/$r/usr/local/bin/qchain}
  exec=${exec//\/var\/lib\/qchain/$r/var/lib/qchain}
  exec=${exec//\$QCHAIN_NODE_ARGS/$args}
  env -u QCHAIN_PASSPHRASE QCHAIN_PASSPHRASE_FILE=$r/etc/qchain/passphrase $exec > $r/node.log 2>&1 &
}

for i in 0 1 2 3; do
  r=$T/server$i
  mkdir -p $r/var/lib/qchain/keys
  cp $T/founder/keys/val$i.seed $r/var/lib/qchain/keys/   # each operator receives only their key
  extra=""; [ $i = 0 ] && extra="--http 127.0.0.1:8190 --faucet faucet" && cp $T/founder/keys/faucet.seed $r/var/lib/qchain/keys/
  seeds=""; [ $i != 0 ] && seeds="--seeds 127.0.0.1:9190"
  deploy/setup-node.sh --root $r --name val$i --listen 127.0.0.1:919$i --external 127.0.0.1:919$i \
      $seeds $extra --genesis $T/founder/genesis.bin --genesis-sha3 $SHA > $r/setup.log 2>&1 \
      || { cat $r/setup.log; fail "setup on server$i"; }
  [ "$(stat -c %a $r/etc/qchain/passphrase)" = 600 ] || fail "passphrase file not 0600"
  grep -q '^qchain-key-v1:' $r/var/lib/qchain/keys/val$i.seed || fail "key not encrypted"
  run_unit $r
done
sleep 10
h=$($B status --dir $T/founder --node 127.0.0.1:9190 | sed -n 's/.*height=\([0-9]*\).*/\1/p')
[ -n "$h" ] && [ "$h" -ge 3 ] || fail "network not finalizing (height '$h')"
echo "  PASS: 4 setup-node.sh servers finalize blocks (height $h)"

echo "== joiner: wrong genesis hash is refused"
r=$T/joiner
deploy/setup-node.sh --root $r --name me --listen 127.0.0.1:9195 --external 127.0.0.1:9195 \
    --seeds 127.0.0.1:9190 --genesis-http 127.0.0.1:8190 --genesis-sha3 $(printf '0%.0s' {1..64}) > $r.bad.log 2>&1 \
  && fail "accepted a genesis with the wrong hash"
grep -q "hash mismatch" $r.bad.log || fail "no mismatch message"
[ -e $r/var/lib/qchain/genesis.bin ] && fail "mismatching genesis left on disk"
echo "  PASS: refused (genesis hash mismatch)"

echo "== joiner: correct hash, own new encrypted key, syncs"
deploy/setup-node.sh --root $r --name me --listen 127.0.0.1:9195 --external 127.0.0.1:9195 \
    --seeds 127.0.0.1:9190 --genesis-http 127.0.0.1:8190 --genesis-sha3 $SHA > $r.setup.log 2>&1 \
  || { cat $r.setup.log; fail "joiner setup"; }
grep -q '^qchain-key-v1:' $r/var/lib/qchain/keys/me.seed || fail "joiner key not encrypted"
run_unit $r
sleep 12
a=$($B status --dir $T/founder --node 127.0.0.1:9190 | sed -n 's/.*height=\([0-9]*\).*/\1/p')
j=$($B status --dir $T/founder --node 127.0.0.1:9195 | sed -n 's/.*height=\([0-9]*\).*/\1/p')
[ -n "$j" ] && [ $((a - j)) -le 2 ] || fail "joiner not synced (seed $a, joiner $j)"
echo "  PASS: joiner synced (seed $a, joiner $j)"

echo "== re-running setup keeps the existing key"
before=$(sha256sum $T/server1/var/lib/qchain/keys/val1.seed)
deploy/setup-node.sh --root $T/server1 --name val1 --listen 127.0.0.1:9191 --genesis $T/founder/genesis.bin > /dev/null 2>&1 || fail "re-run"
[ "$before" = "$(sha256sum $T/server1/var/lib/qchain/keys/val1.seed)" ] || fail "key was changed by a re-run"
echo "  PASS: idempotent"

pkill -f "qchain node"
echo "ALL DEPLOY CHECKS PASSED"
