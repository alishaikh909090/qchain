#!/usr/bin/env bash
# contracts/source-check.sh on a network of one validator: the source of a contract on the chain is confirmed, a changed source is not, an admin is
# mentioned, and a node names the contracts whose code is one of the examples.
set -u
cd "$(dirname "$0")/.."; ROOT=$PWD; B=${B:-$ROOT/target/release/qchain}; W=$(mktemp -d /tmp/qchain-source-XXXX); BAD=0; H=127.0.0.1:8640; P=127.0.0.1:9640
trap 'kill $(jobs -p) 2>/dev/null; wait 2>/dev/null; rm -rf "$W"' EXIT
ok() { echo "  PASS: $*"; }; bad() { echo "  FAIL: $*"; BAD=1; }
export QCHAIN_IDLE_BLOCK_MS=1000 QCHAIN=$B; unset CARGO_TARGET_DIR
"$B" init --plaintext --dir "$W/n" --validators 1 --wallets alice > /dev/null
"$B" node --dir "$W/n" --key val0 --listen $P --http $H > "$W/log" 2>&1 & sleep 5
cp -r contracts/template "$W/jar"; sed -i "s#{ git = \"https://github.com/alishaikh909090/qchain\" }#{ path = \"$ROOT/contracts/sdk\" }#" "$W/jar/Cargo.toml"
(cd "$W/jar" && ./build.sh > "$W/build" 2>&1) || { tail "$W/build"; bad build; exit 1; }
put() { "$B" deploy --dir "$W/n" --node $P --from alice --wasm "$1" --name "$2" "${@:3}" | grep -q SUCCEEDED || bad "deploy $2"; }
put "$W/jar/jar.wasm" jar; put "$W/jar/jar.wasm" open --admin alice; put contracts/build/counter.wasm ctr
A() { cat "$W/n/contracts/$1"; }
mkdir "$W/elsewhere here"; cp -r "$W/jar" "$W/elsewhere here/copy"
o=$(contracts/source-check.sh "$W/elsewhere here/copy" "$(A jar)" http://$H); c=$?; [ $c = 0 ] && echo "$o" | grep -q "^THE SAME" && ! echo "$o" | grep -q NOTE && ok "$(echo "$o" | tail -1 | cut -c1-60)..., built in another folder" || bad "same source, code $c: $o"
o=$(contracts/source-check.sh "$W/jar" "$(A open)" http://$H); c=$?; [ $c = 0 ] && echo "$o" | grep -q "NOTE: .* can replace this code" && ok "it mentions the admin" || bad "admin, code $c: $o"
sed -i 's/value() > 0/value() > 1/' "$W/jar/src/lib.rs"
o=$(contracts/source-check.sh "$W/jar" "$(A jar)" http://$H); c=$?; [ $c = 1 ] && echo "$o" | grep -q "^DIFFERENT" && ok "one digit changed in the source: different" || bad "changed source, code $c: $o"
echo 'this is no rust' >> "$W/jar/src/lib.rs"
contracts/source-check.sh "$W/jar" "$(A jar)" http://$H > /dev/null; [ $? = 2 ] && ok "a source that does not build is no answer" || bad "broken source"
contracts/source-check.sh "$W/jar" "$(printf '%064d' 5)" http://$H > /dev/null; [ $? = 2 ] && ok "no contract at the address is no answer" || bad "no contract"
curl -s http://$H/api/contract/$(A ctr) | grep -q '"known":{"name":"counter","version":"v[0-9.]*"}' && curl -s http://$H/api/contract/$(A jar) | grep -q '"known":null' && ok "the node names the counter and not the jar" || bad "known"
[ $BAD = 0 ] && echo "SOURCE CHECK: ALL PASS" || { echo "SOURCE CHECK: FAILED"; exit 1; }
