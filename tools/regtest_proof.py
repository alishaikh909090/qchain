#!/usr/bin/env python3
"""Offline test helper: put a raw transaction into a freshly mined regtest-difficulty block,
then write the BIP37 merkle proof (gettxoutproof format) and a header chain on top of it.

An independent Python implementation, so the Rust verifier is checked against a second encoder.
Regtest difficulty is trivial: this tests the proof format and plumbing, nothing about security.

usage: regtest_proof.py <raw tx hex> <proof out> <headers out> [confirmations=6] [filler txs=9]
"""
import hashlib, struct, sys

def sha256d(b): return hashlib.sha256(hashlib.sha256(b).digest()).digest()

def varint(n):
    if n < 0xfd: return bytes([n])
    if n <= 0xffff: return b"\xfd" + struct.pack("<H", n)
    return b"\xfe" + struct.pack("<I", n)

def strip_witness(raw):
    if raw[4:6] != b"\x00\x01": return raw
    raise SystemExit("segwit input not supported by this helper; pass a legacy-serialised tx")

def width(total, h): return (total + (1 << h) - 1) >> h

def node(ids, total, h, pos):
    if h == 0: return ids[pos]
    l = node(ids, total, h - 1, pos * 2)
    r = node(ids, total, h - 1, pos * 2 + 1) if pos * 2 + 1 < width(total, h - 1) else l
    return sha256d(l + r)

def build(ids, matched, total, h, pos, bits, hashes):
    lo, hi = pos << h, min((pos + 1) << h, total)
    parent = any(lo <= m < hi for m in matched)
    bits.append(parent)
    if h == 0 or not parent:
        hashes.append(node(ids, total, h, pos))
    else:
        build(ids, matched, total, h - 1, pos * 2, bits, hashes)
        if pos * 2 + 1 < width(total, h - 1):
            build(ids, matched, total, h - 1, pos * 2 + 1, bits, hashes)

def mine(prev, root, t):
    bits = 0x207fffff
    target = 0x7fffff << (8 * (0x20 - 3))
    for nonce in range(1 << 32):
        h = struct.pack("<I32s32sIII", 0x20000000, prev, root, t, bits, nonce)
        if int.from_bytes(sha256d(h), "little") <= target:
            return h

def main():
    raw = bytes.fromhex(sys.argv[1]); proof_out, hdr_out = sys.argv[2], sys.argv[3]
    conf = int(sys.argv[4]) if len(sys.argv) > 4 else 6
    filler = int(sys.argv[5]) if len(sys.argv) > 5 else 9
    txid = sha256d(strip_witness(raw))
    ids = [sha256d(b"filler%d" % i) for i in range(filler)]
    at = filler // 2
    ids.insert(at, txid)
    total = len(ids)
    height = 0
    while width(total, height) > 1: height += 1
    root = node(ids, total, height, 0)
    headers = [mine(b"\x07" * 32, root, 1_700_000_000)]
    for k in range(conf - 1):
        headers.append(mine(sha256d(headers[-1]), sha256d(b"blk%d" % k), 1_700_000_600 + k))
    bits, hashes = [], []
    build(ids, [at], total, height, 0, bits, hashes)
    flags = bytearray((len(bits) + 7) // 8)
    for i, b in enumerate(bits):
        if b: flags[i // 8] |= 1 << (i % 8)
    mb = headers[0] + struct.pack("<I", total) + varint(len(hashes)) + b"".join(hashes) + varint(len(flags)) + bytes(flags)
    open(proof_out, "w").write(mb.hex() + "\n")
    open(hdr_out, "w").write("".join("%s\n" % h.hex() for h in headers))
    print("txid %s in regtest block %s, %d confirmations" % (txid[::-1].hex(), sha256d(headers[0])[::-1].hex(), conf))

main()
