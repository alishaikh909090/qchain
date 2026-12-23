#!/usr/bin/env bash
# Run tests/wire_proof.py between two real nodes in three modes and print the evidence.
# blocks every second even when idle, as these checks were written for (v0.20 default: 30 s idle)
export QCHAIN_IDLE_BLOCK_MS=${QCHAIN_IDLE_BLOCK_MS:-1000}
set -u
cd "$(dirname "$0")/.."
B=./target/release/qchain; D=/tmp/qchain-wire; OUT=${OUT:-/tmp/qchain-wire-out}
mkdir -p $OUT
for mode in record tamper-traffic tamper-kem; do
  pkill -f "qchain node" 2>/dev/null; sleep 0.5; rm -rf $D
  $B init --plaintext --dir $D --validators 2 --wallets alice > /dev/null || exit 1
  $B node --dir $D --key val0 --listen 127.0.0.1:9700 > $D/a.log 2>&1 &
  python3 tests/wire_proof.py 9701 9700 $mode $OUT/$mode.json &
  sleep 0.5
  $B node --dir $D --key val1 --listen 127.0.0.1:9702 --seeds 127.0.0.1:9701 > $D/b.log 2>&1 &
  sleep 22
  cp $D/a.log $OUT/$mode-a.log; cp $D/b.log $OUT/$mode-b.log
  # each node's address as its log gives it: what the identities on the wire are compared with
  for n in a b; do sed -n 's/.*node up  addr=\([0-9a-f]*\).*/\1/p' $D/$n.log | head -1; done > $OUT/$mode-addr.txt
done
pkill -f "qchain node"
python3 - $OUT <<'EOF'
import json, re, sys
out, bad = sys.argv[1], 0
def ok(c, m):
    global bad
    print(("  PASS: " if c else "  FAIL: ") + m); bad += not c
load = lambda m: json.load(open(f"{out}/{m}.json"))
text = lambda m, n: open(f"{out}/{m}-{n}.log", errors="replace").read()
r = load("record"); hs = {x["handshake"]: x for x in r["c2s"] + r["s2c"] if "handshake" in x}
ok(set(hs) == {"hs1", "hs2", "hs3"}, "a whole handshake was recorded")
if set(hs) == {"hs1", "hs2", "hs3"}:
    a, b = (l.strip() for l in open(f"{out}/record-addr.txt"))
    ok((hs["hs1"]["mlkem_ek_len"], hs["hs2"]["mlkem_ct_len"]) == (1184, 1088), "ML-KEM-768: key 1,184 bytes, ciphertext 1,088")
    ok(all(hs[h]["mldsa_pk_len"] == 1952 and hs[h]["mldsa_sig_len"] == 3309 for h in ("hs2", "hs3")), "ML-DSA-65 on both sides: key 1,952 bytes, signature 3,309")
    ok(hs["hs1"]["x25519_pub_len"] == hs["hs2"]["x25519_pub_len"] == 32, "X25519: 32 bytes on both sides")
    ok(len(a) >= 12 and hs["hs2"]["responder_address_sha3"].startswith(a) and hs["hs3"]["initiator_address_sha3"].startswith(b),
       f"the identities on the wire are the nodes' addresses ({a}, {b})")
e = [x["entropy_bits_per_byte"] for x in r["c2s"] + r["s2c"] if x["len"] >= 3000 and "handshake" not in x]
ok(len(e) >= 5 and min(e) > 7.9, f"everything after it looks random: {len(e)} frames of 3,000 bytes or more, {min(e or [0]):.2f} bits per byte or more")
ok("FINAL #3" in text("record", "a"), "through the recorder the two validators finalize blocks")
t = load("tamper-traffic")
i = next((i for i, x in enumerate(t["c2s"]) if "TAMPERED" in x), None)
ok(i is not None and any(x.startswith("s2c: connection closed") for x in t["events"]), "one changed bit in an encrypted frame: the receiver closes the connection")
k = text("tamper-kem", "a") + text("tamper-kem", "b")
ok("handshake rejected" in k and "signature invalid" in k, "one changed bit in the ML-KEM ciphertext: the handshake is refused")
ok("FINAL #" not in k, "and no block becomes final over that link")
print("WIRE PROOF: " + ("FAILED" if bad else "ALL PASS")); sys.exit(bool(bad))
EOF
