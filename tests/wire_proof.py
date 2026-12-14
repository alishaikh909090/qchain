#!/usr/bin/env python3
"""Man-in-the-middle recorder between two REAL qchain nodes.

Shows from the raw TCP bytes (independently of the Rust code) that:
  * the handshake carries an ML-KEM-768 encapsulation key (1184 B) and ciphertext (1088 B),
    X25519 public keys (32 B), and ML-DSA-65 identities (1952 B keys, 3309 B signatures);
  * a node's identity is SHA3-256(0x01 || ML-DSA public key), computed here with Python's
    hashlib and compared with the address the node reports;
  * everything after the handshake is ciphertext: frame = plaintext + 16-byte Poly1305 tag,
    byte entropy ~8 bits, and changing ONE bit makes the receiver drop the connection.

usage: wire_proof.py LISTEN_PORT UPSTREAM_PORT MODE OUT.json
  MODE = record | tamper-traffic | tamper-kem
"""
import json, math, socket, struct, sys, threading, time, hashlib, collections

listen, upstream, mode, out = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], sys.argv[4]
log = {"mode": mode, "c2s": [], "s2c": [], "events": []}
lock = threading.Lock()


def entropy(b):
    c = collections.Counter(b)
    return -sum(n / len(b) * math.log2(n / len(b)) for n in c.values()) if b else 0


def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def parse_hs1(b):
    chain_id = struct.unpack_from("<I", b, 0)[0]
    n = u64(b, 4); ek = b[12:12 + n]; o = 12 + n
    x = b[o:o + 32]; nonce = b[o + 32:o + 64]
    return {"chain_id": chain_id, "mlkem_ek_len": len(ek), "x25519_pub_len": len(x), "nonce_len": len(nonce),
            "total": len(b)}


def parse_hs2(b):
    n = u64(b, 0); pk = b[8:8 + n]; o = 8 + n
    n = u64(b, o); ct = b[o + 8:o + 8 + n]; o += 8 + n
    x = b[o:o + 32]; o += 32
    n = u64(b, o); sig = b[o + 8:o + 8 + n]
    return {"mldsa_pk_len": len(pk), "mlkem_ct_len": len(ct), "x25519_pub_len": len(x), "mldsa_sig_len": len(sig),
            "responder_address_sha3": hashlib.sha3_256(b"\x01" + pk).hexdigest(), "ct_offset": 8 + len(pk) + 8}


def parse_hs3(b):
    n = u64(b, 0); pk = b[8:8 + n]; o = 8 + n
    n = u64(b, o); sig = b[o + 8:o + 8 + n]
    return {"mldsa_pk_len": len(pk), "mldsa_sig_len": len(sig),
            "initiator_address_sha3": hashlib.sha3_256(b"\x01" + pk).hexdigest()}


def read_frame(s):
    hdr = b""
    while len(hdr) < 4:
        x = s.recv(4 - len(hdr))
        if not x:
            return None
        hdr += x
    n = struct.unpack(">I", hdr)[0]
    body = b""
    while len(body) < n:
        x = s.recv(min(65536, n - len(body)))
        if not x:
            return None
        body += x
    return body


def pump(src, dst, key):
    idx = 0
    tampered = False
    while True:
        try:
            f = read_frame(src)
        except OSError:
            f = None
        if f is None:
            with lock:
                log["events"].append(f"{key}: connection closed after {idx} frames")
            try:
                dst.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            return
        rec = {"len": len(f)}
        if key == "c2s" and idx == 0:
            rec["handshake"] = "hs1"; rec.update(parse_hs1(f))
        elif key == "s2c" and idx == 0:
            rec["handshake"] = "hs2"; p = parse_hs2(f); rec.update(p)
            if mode == "tamper-kem":
                b = bytearray(f); b[p["ct_offset"] + 100] ^= 1; f = bytes(b)
                rec["TAMPERED"] = "flipped 1 bit of the ML-KEM ciphertext"
        elif key == "c2s" and idx == 1:
            rec["handshake"] = "hs3"; rec.update(parse_hs3(f))
        else:
            rec["entropy_bits_per_byte"] = round(entropy(f), 3)
            if mode == "tamper-traffic" and key == "c2s" and idx == 4 and not tampered:
                b = bytearray(f); b[len(b) // 2] ^= 1; f = bytes(b); tampered = True
                rec["TAMPERED"] = "flipped 1 bit of an encrypted frame"
        with lock:
            if len(log[key]) < 40:
                log[key].append(rec)
        try:
            dst.sendall(struct.pack(">I", len(f)) + f)
        except OSError:
            return
        idx += 1


srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", listen)); srv.listen(4)
srv.settimeout(25)
try:
    c, _ = srv.accept()
    u = socket.create_connection(("127.0.0.1", upstream))
    t1 = threading.Thread(target=pump, args=(c, u, "c2s"), daemon=True)
    t2 = threading.Thread(target=pump, args=(u, c, "s2c"), daemon=True)
    t1.start(); t2.start()
    t1.join(20); t2.join(1)
except socket.timeout:
    log["events"].append("no connection")
json.dump(log, open(out, "w"), indent=1)
