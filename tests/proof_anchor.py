#!/usr/bin/env python3
"""Proof of the Bitcoin anchoring format with an INDEPENDENT Bitcoin library (python-bitcoinlib).

  1. a running 4-validator network produces a checkpoint (`qchain checkpoint`)
  2. the payload is decoded here byte by byte and compared with the block hash the explorer API reports
  3. python-bitcoinlib builds and SIGNS a standard Bitcoin transaction whose output 0 is
     OP_RETURN <payload>; bitcoinlib's own script interpreter verifies the signature, and it sees the
     output as a provably unspendable data output within Bitcoin's 80-byte relay limit
  4. `qchain verify-anchor` reads that transaction and confirms it matches the chain; a copy with one byte
     changed is reported as a mismatch.

NOT shown (it needs real coins and a Bitcoin node, outside this test machine): broadcasting the
transaction and waiting for Bitcoin confirmations. The input spent here does not exist on Bitcoin.
usage: pip install python-bitcoinlib; python3 tests/proof_anchor.py   (from the repo root)
"""
import json, os, subprocess, sys, time, urllib.request, hashlib

os.environ.setdefault("QCHAIN_IDLE_BLOCK_MS", "1000")  # blocks every second also when idle (default: 30 s)
from bitcoin import SelectParams
from bitcoin.core import (CMutableTransaction, CMutableTxIn, CMutableTxOut, COutPoint, Hash160, b2x, lx,
                          COIN)
from bitcoin.core.script import CScript, OP_RETURN, OP_DUP, OP_HASH160, OP_EQUALVERIFY, OP_CHECKSIG, \
    SignatureHash, SIGHASH_ALL
from bitcoin.core.scripteval import VerifyScript, SCRIPT_VERIFY_P2SH
from bitcoin.wallet import CBitcoinSecret

SelectParams("mainnet")
B = "./target/release/qchain"
D = "/tmp/qchain-anchor-proof"
HTTP = "127.0.0.1:8140"
PORTS = [9140, 9141, 9142, 9143]
results = []


def check(name, ok, detail):
    results.append(ok)
    print(("PASS" if ok else "FAIL") + f": {name}: {detail}", flush=True)


def api(p):
    for _ in range(20):
        try:
            return json.load(urllib.request.urlopen(f"http://{HTTP}{p}", timeout=5))
        except Exception:
            time.sleep(0.5)
    raise RuntimeError(p)


subprocess.run(["pkill", "-f", "qchain node"]); time.sleep(0.5)
subprocess.run(["rm", "-rf", D])
subprocess.run([B, "init", "--dir", D, "--validators", "4", "--wallets", "alice", "--plaintext"], capture_output=True, check=True)
procs = []
for i, p in enumerate(PORTS):
    extra = ["--http", HTTP] if i == 0 else ["--seeds", f"127.0.0.1:{PORTS[0]}"]
    procs.append(subprocess.Popen([B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:{p}", *extra],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    time.sleep(0.5 if i == 0 else 0.1)
while api("/api/status")["height"] < 12:
    time.sleep(0.5)

out = subprocess.run([B, "checkpoint", "--dir", D, "--node", f"127.0.0.1:{PORTS[1]}"], capture_output=True, text=True).stdout
print(out.strip().splitlines()[0])
payload_hex = next(w for line in out.splitlines() for w in line.split() if w.startswith("51434832") and len(w) >= 96)
payload = bytes.fromhex(payload_hex)

# 2. decode independently
magic, chain_id, height, h = payload[:4], int.from_bytes(payload[4:8], "big"), int.from_bytes(payload[8:16], "big"), payload[16:]
blk = api(f"/api/block/{height}")
check("payload layout", magic == b"QCH2" and len(payload) == 48 and chain_id == api("/api/status")["chain_id"],
      f"'QCH2' | chain_id {chain_id} | height {height} | 32-byte hash = {len(payload)} bytes")
check("payload hash = block hash from the explorer API", h.hex() == blk["hash"], f"block #{height} {blk['hash'][:16]}...")

# 3. a signed Bitcoin transaction built by python-bitcoinlib
key = CBitcoinSecret.from_secret_bytes(hashlib.sha256(b"qchain anchor proof test key").digest())
spk_in = CScript([OP_DUP, OP_HASH160, Hash160(key.pub), OP_EQUALVERIFY, OP_CHECKSIG])
txin = CMutableTxIn(COutPoint(lx("aa" * 32), 0))
op_return = CScript([OP_RETURN, payload])
tx = CMutableTransaction([txin], [CMutableTxOut(0, op_return), CMutableTxOut(int(0.0009 * COIN), spk_in)])
sighash = SignatureHash(spk_in, tx, 0, SIGHASH_ALL)
txin.scriptSig = CScript([key.sign(sighash) + bytes([SIGHASH_ALL]), key.pub])
VerifyScript(txin.scriptSig, spk_in, tx, 0, (SCRIPT_VERIFY_P2SH,))  # raises if the signature is invalid
raw = b2x(tx.serialize())
check("bitcoinlib signs and verifies the transaction", True, f"{len(raw) // 2} bytes, txid {b2x(tx.GetTxid()[::-1])[:16]}...")
check("OP_RETURN output is a standard data output", op_return.is_unspendable() and len(op_return) <= 83 and list(op_return)[1] == payload,
      f"scriptPubKey {len(op_return)} bytes (Bitcoin Core relays up to 83), provably unspendable")

# 4. qchain reads it back
v = subprocess.run([B, "verify-anchor", "--dir", D, "--node", f"127.0.0.1:{PORTS[2]}", "--txhex", raw], capture_output=True, text=True)
print("  verify-anchor:", v.stdout.strip().splitlines()[0])
check("qchain verify-anchor accepts it", v.returncode == 0 and "MATCH" in v.stdout and "MISMATCH" not in v.stdout, f"exit code {v.returncode}")
bad = bytearray(payload); bad[-1] ^= 1
tx.vout[0] = CMutableTxOut(0, CScript([OP_RETURN, bytes(bad)]))
v2 = subprocess.run([B, "verify-anchor", "--dir", D, "--node", f"127.0.0.1:{PORTS[2]}", "--txhex", b2x(tx.serialize())], capture_output=True, text=True)
print("  tampered:\n   ", "\n    ".join(v2.stdout.strip().splitlines()[:2]))
check("one changed byte is caught", v2.returncode == 1 and "MISMATCH" in v2.stdout, f"exit code {v2.returncode}")

for p in procs:
    p.kill()
print()
print("ALL ANCHOR CHECKS PASSED" if all(results) else "SOME CHECKS FAILED")
sys.exit(0 if all(results) else 1)
