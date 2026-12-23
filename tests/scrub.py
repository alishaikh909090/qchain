#!/usr/bin/env python3
"""Stored blocks go bad on disk while a validator runs (docs/STORAGE.md, "Checking old blocks").

  A. Single bits flipped in five blocks: the node finds them, gets the blocks from other nodes and writes them again. The log
     is then the same as before, byte for byte; the damaged bytes are in quarantine/. The chain goes on meanwhile.
  B. 200 kB in a row overwritten with noise, one of these blocks also bad on another node: the same.
  C. The log cut short in the middle, under the running node: the same.
  D. It reads no faster than asked for, and a restart goes on where it was.

usage: python3 tests/scrub.py    needs: cargo build --release; exit 1 on a failure
"""
import os, random, re, struct, sys, time

from livenet import P, W, finish, ok, run, up

rnd = random.Random(int(os.environ.get("SEED", "1")))
FAST = ["--scrub-hours", "0.0014", "--scrub-mb-s", "100"]  # every 5 s


def records(path):
    """(offset, length, height) of each record of a segment"""
    b, at, out = open(path, "rb").read(), 0, []
    while at + 49 <= len(b):
        assert b[at:at + 4] == b"QBLK", at
        n = struct.unpack(">I", b[at + 45:at + 49])[0] + 53
        out.append((at, n, struct.unpack(">Q", b[at + 5:at + 13])[0]))
        at += n
    return out


def write(path, at, data):
    with open(path, "r+b") as f:
        f.seek(at)
        f.write(data)


n = up("net", {3: FAST})
for k in range(4):
    run("loadtest", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", 40 + 30 * k)
seg = lambda i: f"{n.d}/node-val{i}/blocks/seg-000000.qlog"
n.wait("blocks", lambda: n.h(3) >= 26, 90)
st = lambda: (n.api(3, "status") or {}).get("stored_blocks") or {}
ok(n.wait("a pass", lambda: st().get("passes", 0) >= 1), f"a pass over a good log finds nothing: {st()}")
ok(st()["damaged"] == 0 and st()["repaired"] == 0 and "ERROR" not in n.log(3), "no false alarm")


def heals(what, count, before, spoil):
    was = st()["repaired"]
    h0 = n.h(0)
    spoil()
    ok(n.wait("found", lambda: st()["damaged"] > 0 or st()["repaired"] > was, 30), f"{what}: found while the node runs")
    ok(n.wait("repaired", lambda: st()["repaired"] >= was + count and st()["damaged"] == 0, 90), f"{what}: {st()['repaired']-was} blocks written again")
    now = open(seg(3), "rb").read()
    ok(now[:len(before)] == before, f"{what}: the log is as it was ({len(before)} bytes compared)")
    ok(n.h(0) > h0 and n.api(3, "status")["height"] >= n.h(0) - 1, f"{what}: the chain went on")


print("A. single bits")
good = open(seg(3), "rb").read()
rec = [r for r in records(seg(3)) if r[0] + r[1] <= len(good)]
pick = rnd.sample(rec[:-2], 4) + [max(rec[:-2], key=lambda r: r[1])]
pick = list({r[2]: r for r in pick}.values())
bad = {}


def flip():
    for at, size, h in pick:
        i = at + rnd.randrange(size)
        bad[h] = bytes([good[i] ^ (1 << rnd.randrange(8))])
        write(seg(3), i, bad[h])


heals(f"bits in blocks {sorted(r[2] for r in pick)}", len(pick), good, flip)
q = [f for f in os.listdir(f"{n.d}/node-val3/quarantine") if f.endswith(".bad")]
ok({int(f.split("-")[1]) for f in q} == set(bad), f"the damaged records are kept: {len(q)} files in quarantine/")

print("B. 200 kB of noise, one of the blocks bad on another node too")
good = open(seg(3), "rb").read()
at = rec[3][0] + 11
hit = [r for r in rec if r[0] < at + 200_000 and r[0] + r[1] > at]


def noise():
    a, size, h = next(r for r in records(seg(0)) if r[2] == hit[1][2])
    write(seg(0), a + size // 2, b"\xff\x00\xff")
    write(seg(3), at, rnd.randbytes(200_000))


heals(f"noise over {len(hit)} blocks", len(hit), good, noise)

print("C. the log cut short under the running node")
good = open(seg(3), "rb").read()
recs = [r for r in records(seg(3)) if r[0] + r[1] <= len(good)]
cut = recs[-6]
os.truncate(seg(3), cut[0] + 100)
ok(n.wait("found", lambda: st()["damaged"] > 0, 30), "found")
ok(n.wait("repaired", lambda: st()["damaged"] == 0 and st()["passes"] > 0 and open(seg(3), "rb").read()[:len(good)] == good, 120), "the missing blocks are back, byte for byte")
ok(n.h(3) >= n.h(0) - 1, "the validator kept up")

n.stop(3)
c, o = run("db", "verify", "--dir", n.d, "--key", "val3", "--deep")
ok(c == 0, "db verify --deep of the mended directory: " + o.strip().split("\n")[-1])
c, o = run("db", "verify", "--dir", n.d, "--key", "val0")

print("D. speed and restarts")
size = os.path.getsize(seg(3))
rate = size / 1e6 / 40  # a pass should take 40 s
os.remove(f"{n.d}/node-val3/scrub.txt")
t = time.time()
n.start(3, "--scrub-hours", "1", "--scrub-mb-s", f"{rate:.4f}", fresh_log=True)
n.wait("up", lambda: n.h(3) > 0)
time.sleep(12)
half = st()["checking"]
total = n.h(3)
ok(0 < half < total * 0.9, f"after about 12 s at {rate*1000:.0f} kB/s it is at block {half} of {total}")
ok(n.wait("pass", lambda: st()["passes"] == 1, 90), "the pass ends")
took = time.time() - t
ok(36 <= took <= 70, f"it took {took:.0f} s where 40 were asked for")
n.stop(3)
n.start(3, "--scrub-hours", "1", fresh_log=True)
n.wait("up", lambda: n.h(3) > 0)
time.sleep(5)
ok(st()["passes"] == 0 and st()["last_check_ms"] > 0 and st()["checking"] == 0, f"after a restart it knows of the last pass and rests: {st()}")
n.stop(3)
n.start(3, "--scrub-hours", "0", fresh_log=True)
n.wait("up", lambda: n.h(3) > 0)
ok(n.api(3, "status")["stored_blocks"] is None, "--scrub-hours 0 turns it off")
n.end()
finish("SCRUB")
