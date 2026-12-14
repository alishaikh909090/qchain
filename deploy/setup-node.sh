#!/usr/bin/env bash
# Set up a qchain node on a Linux server as a hardened systemd service.
#
#   sudo deploy/setup-node.sh --name val1 --external 203.0.113.7:9100 \
#        --seeds 198.51.100.1:9100 --genesis-http 198.51.100.1:8080 --genesis-sha3 <hash>
#
# What it does (idempotent; never overwrites an existing key):
#   1. installs the binary to /usr/local/bin/qchain and creates the `qchain` system user
#   2. asks for a key passphrase (or reads QCHAIN_PASSPHRASE) and stores it root-only in
#      /etc/qchain/passphrase; creates an ENCRYPTED key /var/lib/qchain/keys/<name>.seed
#   3. gets genesis.bin (copy with --genesis FILE, or download with --genesis-http) and, if
#      --genesis-sha3 is given, refuses a file whose hash differs
#   4. writes /etc/qchain/node.env and installs + starts qchain-node.service
#
# Options:
#   --name N            key name (default: node)
#   --listen ADDR       p2p listen address (default: 0.0.0.0:9100)
#   --external IP:PORT  public address peers should dial (required on a public server)
#   --seeds A,B         seed nodes (ip:port, comma separated)
#   --genesis FILE | --genesis-http HOST:PORT   where genesis.bin comes from
#   --genesis-sha3 HEX  expected SHA3-256 of genesis.bin (published by the founders)
#   --http ADDR         also serve explorer/API (e.g. 127.0.0.1:8080 behind a TLS proxy)
#   --faucet KEY        hand out test coins from this key (seed node only)
#   --binary PATH       qchain binary to install (default: ./target/release/qchain)
#   --root DIR          install under DIR instead of / and do not touch users or systemd
#                       (used by deploy/test-setup.sh; not for production)
set -euo pipefail

NAME=node LISTEN=0.0.0.0:9100 EXTERNAL="" SEEDS="" GENESIS="" GENESIS_HTTP="" GENESIS_SHA3=""
HTTP="" FAUCET="" BINARY=./target/release/qchain ROOT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME=$2; shift 2 ;;
    --listen) LISTEN=$2; shift 2 ;;
    --external) EXTERNAL=$2; shift 2 ;;
    --seeds) SEEDS=$2; shift 2 ;;
    --genesis) GENESIS=$2; shift 2 ;;
    --genesis-http) GENESIS_HTTP=$2; shift 2 ;;
    --genesis-sha3) GENESIS_SHA3=$2; shift 2 ;;
    --http) HTTP=$2; shift 2 ;;
    --faucet) FAUCET=$2; shift 2 ;;
    --binary) BINARY=$2; shift 2 ;;
    --root) ROOT=$2; shift 2 ;;
    -h|--help) sed -n '2,30p' "$0"; exit 0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
die() { echo "setup-node: $*" >&2; exit 2; }
[[ "$NAME" =~ ^[A-Za-z0-9_-]+$ ]] || die "--name may only contain letters, digits, _ and -"
[ -x "$BINARY" ] || die "binary $BINARY not found (cargo build --release first)"
[ -n "$ROOT" ] || [ "$(id -u)" = 0 ] || die "run as root (sudo)"
[ -n "$GENESIS" ] || [ -n "$GENESIS_HTTP" ] || die "need --genesis FILE or --genesis-http HOST:PORT"

BIN=$ROOT/usr/local/bin/qchain
ETC=$ROOT/etc/qchain
DATA=$ROOT/var/lib/qchain
UNIT=$ROOT/etc/systemd/system/qchain-node.service
HERE=$(cd "$(dirname "$0")" && pwd)

echo "== 1. binary and user"
install -D -m 0755 "$BINARY" "$BIN"
if [ -z "$ROOT" ] && ! id qchain >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/qchain --shell /usr/sbin/nologin qchain
fi
install -d -m 0700 "$ETC" "$DATA" "$DATA/keys"

echo "== 2. passphrase and encrypted key"
if [ ! -s "$ETC/passphrase" ]; then
  if [ -z "${QCHAIN_PASSPHRASE:-}" ]; then
    read -r -s -p "Key passphrase (min 12 chars; WRITE IT DOWN): " QCHAIN_PASSPHRASE; echo
    read -r -s -p "Repeat: " again; echo
    [ "$QCHAIN_PASSPHRASE" = "$again" ] || die "passphrases differ"
  fi
  (umask 077; printf '%s\n' "$QCHAIN_PASSPHRASE" > "$ETC/passphrase")
fi
export QCHAIN_PASSPHRASE_FILE=$ETC/passphrase
unset QCHAIN_PASSPHRASE
if [ -e "$DATA/keys/$NAME.seed" ]; then
  echo "   keys/$NAME.seed exists; keeping it"
  grep -q '^qchain-key-v1:' "$DATA/keys/$NAME.seed" || "$BIN" encrypt-key --dir "$DATA" --name "$NAME"
else
  "$BIN" keygen --dir "$DATA" --name "$NAME" --encrypt | grep -E "address|public key"
fi

echo "== 3. genesis"
if [ -n "$GENESIS" ]; then
  install -m 0644 "$GENESIS" "$DATA/genesis.bin"
elif [ ! -e "$DATA/genesis.bin" ]; then
  "$BIN" fetch-genesis --dir "$DATA" --http "$GENESIS_HTTP"
fi
GOT=$(python3 -c "import hashlib,sys;print(hashlib.sha3_256(open(sys.argv[1],'rb').read()).hexdigest())" "$DATA/genesis.bin")
echo "   genesis sha3: $GOT"
if [ -n "$GENESIS_SHA3" ] && [ "$GOT" != "$GENESIS_SHA3" ]; then
  rm -f "$DATA/genesis.bin"
  die "genesis hash mismatch (expected $GENESIS_SHA3): refusing it"
fi
[ -n "$GENESIS_SHA3" ] || echo "   WARNING: no --genesis-sha3 given; compare the hash above with the founders' published one"

echo "== 4. service"
ARGS="--key $NAME --listen $LISTEN"
[ -n "$EXTERNAL" ] && ARGS+=" --external $EXTERNAL"
[ -n "$SEEDS" ] && ARGS+=" --seeds $SEEDS"
[ -n "$HTTP" ] && ARGS+=" --http $HTTP"
[ -n "$FAUCET" ] && ARGS+=" --faucet $FAUCET"
(umask 077; printf 'QCHAIN_NODE_ARGS=%s\n' "$ARGS" > "$ETC/node.env")
install -D -m 0644 "$HERE/qchain-node.service" "$UNIT"
if [ -z "$ROOT" ]; then
  chown -R qchain:qchain /var/lib/qchain
  systemctl daemon-reload
  systemctl enable --now qchain-node.service
  sleep 3
  systemctl --no-pager --lines=5 status qchain-node.service || true
  echo
  echo "Open the p2p port (${LISTEN##*:}/tcp) in the firewall. Keep --http behind a TLS proxy."
  echo "Logs: journalctl -u qchain-node -f"
fi
echo "done: node '$NAME' configured ($ARGS)"
