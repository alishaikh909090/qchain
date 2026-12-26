#!/usr/bin/env bash
# Every check of a release, one after the other. A script in this folder or testnet-*.sh that is neither run here nor listed
# under "not run" stops it, so that none is forgotten and goes stale. About four hours on two cores.
#   sudo OLD20=<v0.20 binary> OLD19=<v0.19.2 binary> OLD241=<v0.24.1 binary> OLD=<last release's binary> bash tests/run-all.sh [name ...]
# Results: $OUT/summary.txt and one log per check. Exit 1 on a failure. What needs one of the OLD… binaries is reported as not run without them.
# Needs: root (iptables, network namespaces, FUSE), python3 with playwright, opencv, zxing-cpp and python-bitcoinlib,
# google-chrome, libfaketime, node, cargo-audit, cargo-fuzz.
set -u
cd "$(dirname "$0")/.."
OUT=${OUT:-/tmp/claude-0/run-all-$(date +%Y%m%d-%H%M%S)}; mkdir -p "$OUT"; S=$OUT/summary.txt; : > "$S"
B=$PWD/target/release/qchain; ONLY=" $* "; FAILED=0
export QCHAIN_FUZZ_SECS=${FUZZ_SECS:-30}
# the line that says how it went: the first count of cargo test, else the last line
last() { { grep -m1 "^test result" "$1" || grep -v "^\s*$" "$1" | tail -1; } | cut -c1-120; }
say() { echo "$*" | tee -a "$S"; }
r() { # name, command...
  local n=$1 t c; shift
  [ "$ONLY" = "  " ] || [[ "$ONLY" == *" $n "* ]] || return 0
  t=$(date +%s); OUT="$OUT/$n.d" timeout 3600 "$@" > "$OUT/$n.log" 2>&1; c=$?
  [ $c = 0 ] || FAILED=$((FAILED + 1))
  say "$([ $c = 0 ] && echo ok || echo "FAILED ($c)") $n, $(($(date +%s) - t)) s: $(last "$OUT/$n.log")"
  pkill -x 'qchain.*'; sleep 1
}
old() { # name, value of the variable, its name, command...
  local n=$1 v=$2 k=$3; shift 3
  if [ -n "$v" ]; then r "$n" "$@"; elif [ "$ONLY" = "  " ]; then say "NOT RUN $n: $k is not set"; fi
}

# not run: what they are for is in brackets
SKIP="run-all.sh livenet.py wire_proof.py(wire-proof.sh) net_bench.py(measures) net_faults_timing.py(measures) net_faults_repeat.sh(repeats)
 memory_flat.sh(measures) validators_bench.py(measures) memory_plateau.sh(measures) small_memory.sh(measures) legacy_bigchain.sh(needs a 550 MB chain) backup_big.sh(15 minutes and 10 GB)"
for f in tests/*.sh tests/*.py testnet*.sh anchor-replay.sh deploy/test-setup.sh; do
  b=$(basename "$f")
  [[ "$SKIP" == *"$b"* ]] || grep -q "^\(r\|old\) .*$b" "$0" || { say "FAILED: $f is not in tests/run-all.sh"; exit 1; }
done

cargo build --release --examples > "$OUT/build.log" 2>&1 && cargo build --release >> "$OUT/build.log" 2>&1 || { say "FAILED: build"; exit 1; }
cargo build --release --features failpoints --target-dir target/failpoints >> "$OUT/build.log" 2>&1 || { say "FAILED: build with failpoints"; exit 1; }
say "$("$B" --version), $(git rev-parse --short HEAD)$(git diff --quiet HEAD || echo ' with changes')"

r fmt cargo fmt --check
r clippy cargo clippy --release --all-targets --no-deps -- -D warnings
# more threads than this computer has cores, so that tests that share something meet each other
r unit env RUST_TEST_THREADS=12 cargo test --release
r unit-debug cargo test
r audit cargo audit
r selftest "$B" selftest
r docs python3 tests/docs.py
r js-vectors bash -c 'cd wallet-src && node vectors_check.mjs'
r js-nist bash -c 'cd wallet-src && node wallet_kat.mjs'
r js-bundle bash -c 'cd wallet-src && npx --no-install esbuild entry.mjs --bundle --minify --format=iife --outfile="$0" && cmp "$0" ../src/wallet.js && echo identical' "$OUT/wallet.js"
r contracts bash -c 'bash contracts/build.sh && git diff --exit-code --stat contracts/build && echo identical'
r testnet ./testnet.sh
r byzantine ./testnet-byzantine.sh
r delegate ./testnet-delegate.sh
r genesis ./testnet-genesis.sh
r recovery ./testnet-recovery.sh
r leader ./testnet-leader.sh
r public ./testnet-public.sh
r contracts-live ./testnet-contracts.sh
r anchor ./testnet-anchor.sh
r anchor-replay ./anchor-replay.sh
old idle "${OLD19:-}" OLD19 env OLD="${OLD19:-}" ./testnet-idle.sh
r restart-idle bash tests/restart_idle.sh
r deploy bash deploy/test-setup.sh
r wire bash tests/wire-proof.sh
r economics python3 tests/proof_economics.py
r bitcoin python3 tests/proof_anchor.py
r backup env OLD="${OLD19:-} ${OLD20:-} ${OLD:-}" python3 tests/backup.py
r scrub python3 tests/scrub.py
r crash bash tests/storage_crash.sh
r corrupt bash tests/storage_corrupt.sh
r roles bash tests/storage_roles.sh
r start-errors bash tests/start_errors.sh
r kills bash tests/storage_kill_loop.sh
old migrate "${OLD20:-}" OLD20 env OLD="${OLD20:-}" bash tests/storage_migrate.sh
r power env CUTS=30 bash tests/storage_powercut.sh
r disk-full bash tests/disk_full.sh
r disk-full-low env MODE=--low-memory bash tests/disk_full.sh
r state-db bash tests/state_db.sh
r state-low env MODE=--low-memory bash tests/state_db.sh
r net-faults python3 tests/net_faults.py
r routes python3 tests/routes.py
r abuse python3 tests/abuse.py
r many python3 tests/many_peers.py
r fees python3 tests/fees.py
r slow-line env MBIT=10 python3 tests/slow_link.py
r clocks env MBIT=20 CLOCK=2.4 python3 tests/slow_link.py
r relay python3 tests/evil_relay.py
r web bash tests/web_net.sh explorer_ui.py wallet_ui.py
r web-tokens bash tests/web_net.sh token_ui.py
r web-shared bash tests/web_net.sh shared_ui.py
r web-apps bash tests/web_net.sh apps_ui.py
r web-file bash tests/web_net.sh wallet_file_ui.py
r template bash tests/template.sh
r source-check bash tests/source_check.sh
r web-about bash tests/web_net.sh about_ui.py
old token-index "${OLD241:-}" OLD241 env OLD="${OLD241:-}" bash tests/token_index.sh
r web-contracts python3 tests/wallet_contracts_e2e.py
old mixed "${OLD:-}" OLD env HOURS=0.17 EVERY=60 B="$B" B3="${OLD:-}" python3 tests/soak.py "$OUT/soak"
# the draft of protocol 5: its own checks, and those above that touch its rules on chains made with it
four() { local n=$1; shift; r "p5-$n" env QCHAIN_NEW_CHAIN_PROTOCOL=5 "$@"; }
r p5-live python3 tests/protocol5_live.py
r p5-fees env QCHAIN_NEW_CHAIN_PROTOCOL=5 python3 tests/fees.py
four testnet ./testnet.sh
four byzantine ./testnet-byzantine.sh
four delegate ./testnet-delegate.sh
four leader ./testnet-leader.sh
four recovery ./testnet-recovery.sh
four contracts ./testnet-contracts.sh
four restart-idle bash tests/restart_idle.sh
four crash bash tests/storage_crash.sh
four corrupt bash tests/storage_corrupt.sh
four state-db bash tests/state_db.sh
four state-low env MODE=--low-memory bash tests/state_db.sh
four backup python3 tests/backup.py
four net-faults python3 tests/net_faults.py
four web bash tests/web_net.sh explorer_ui.py wallet_ui.py
four web-tokens bash tests/web_net.sh token_ui.py
four web-shared bash tests/web_net.sh shared_ui.py
four web-apps bash tests/web_net.sh apps_ui.py
four web-file bash tests/web_net.sh wallet_file_ui.py
four web-about bash tests/web_net.sh about_ui.py
r fuzz env SECS="$QCHAIN_FUZZ_SECS" bash fuzz/run-all.sh
[ $FAILED = 0 ] && say "ALL CHECKS PASSED (what was not run is above)" || say "$FAILED FAILED"
[ $FAILED = 0 ]
