#!/usr/bin/env bash
# The project template for contract authors (contracts/template) works from an empty folder: it builds, describes itself, passes its own tests
# without a network, and those tests notice a mistake. The dependencies are taken from this checkout instead of GitHub.
set -u
cd "$(dirname "$0")/.."; ROOT=$PWD; B=${B:-$ROOT/target/release/qchain}; W=$(mktemp -d /tmp/qchain-template-XXXX); BAD=0
trap 'rm -rf "$W"' EXIT
ok() { echo "  PASS: $*"; }; bad() { echo "  FAIL: $*"; BAD=1; }
export CARGO_TARGET_DIR=${TEMPLATE_TARGET:-$W/target}
cp -r contracts/template "$W/jar"; cd "$W/jar"
sed -i "s#{ git = \"https://github.com/alishaikh909090/qchain\" }#{ path = \"$ROOT/contracts/sdk\" }#" Cargo.toml
sed -i "s#{ git = \"https://github.com/alishaikh909090/qchain\" }#{ path = \"$ROOT\" }#" test/Cargo.toml
grep -q "$ROOT/contracts/sdk" Cargo.toml && grep -q "path = \"$ROOT\"" test/Cargo.toml || bad "the dependencies are written differently"
sed -i 's#target/wasm32#${CARGO_TARGET_DIR:-target}/wasm32#' build.sh
o=$(./build.sh 2>&1) && [ -s jar.wasm ] && ok "it builds: $(stat -c %s jar.wasm) bytes" || { bad "build"; echo "$o" | tail -20; exit 1; }
"$B" about --wasm jar.wasm | grep -q "write put() +coins -> total coins" && ok "it says what it can do" || bad "description"
o=$(cd test && cargo test --release 2>&1); echo "$o" | grep -q "3 passed; 0 failed" && ok "its three tests pass without a network" || { bad "tests"; echo "$o" | tail -30; }
# a mistake every beginner makes once: nobody checks who is calling
sed -i 's/get(b"owner").as_deref() == Some(&caller()\[..\])/true/' src/lib.rs; ./build.sh > /dev/null 2>&1
o=$(cd test && cargo test --release 2>&1); echo "$o" | grep -q "refuses ... FAILED" && ok "without the owner check a test fails" || { bad "the mistake was not noticed"; echo "$o" | tail; }
[ $BAD = 0 ] && echo "TEMPLATE: ALL PASS" || { echo "TEMPLATE: FAILED"; exit 1; }
