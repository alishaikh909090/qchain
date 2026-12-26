#!/usr/bin/env python3
"""Thousands of addresses, each in its own /16 group, against a v0.34 node (AUDIT_PREP F64, F65, eclipse). Root, Linux: it adds the
addresses to lo itself and raises the ephemeral port range above the test's ports. MANY sets how many (default 1500).

  L1. Slot flood: from MANY addresses, one connection each that finishes the handshake and sends Hello, to two of the four validators.
      The validators must keep finalizing, memory must stay bounded, and a fresh node must still join and sync during the flood.
  L2. Address-book flood (eclipse): the fresh node's only seed is a real validator, and MANY strangers each name 1,000 invented nodes.
      The node must still sync, and none of the invented addresses may end up in its saved address book (peers.txt).

usage: sudo MANY=1500 python3 tests/many_peers.py   (B=<binary>, I=<the example intruder>)"""
import json, os, re, subprocess, sys, threading, time
import livenet
from livenet import Net, ROOT, P, ok, finish

I = os.environ.get("I", ROOT + "/target/release/examples/intruder")
MANY = int(os.environ.get("MANY", "1500"))
CHAIN = 7777
# each address a distinct /16 group (distinct first two octets), public range, on lo
ADDRS = [f"{11 + i // 250}.{i % 250}.0.1" for i in range(MANY)]
for a in ADDRS:
    subprocess.run(["ip", "addr", "add", a + "/32", "dev", "lo"], stderr=subprocess.DEVNULL)
# keep the node's fixed ports out of the ephemeral range, or a dial's source port can steal one
subprocess.run(["sysctl", "-w", "net.ipv4.ip_local_port_range=20000 65000"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
SECS = 55


def rss(pid):
    try:
        return int(re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{pid}/status").read())[1]) / 1024
    except Exception:
        return 0


def intr(what, each, ips, port):
    p = subprocess.Popen([I, what, str(CHAIN), str(SECS), str(each), ",".join(f"{ip}:{port}" for ip in ips)],
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    livenet.running.add(p)
    return p


# ---- L1: slot flood against two validators ----
n = Net("many", "alice,faucet,w")
for i in range(4):
    n.start(i, listen=f"0.0.0.0:{P+i}", external=f"127.0.0.1:{P+i}", *(["--faucet", "faucet"] if i == 0 else []))
assert n.wait("first blocks", lambda: n.h(0) >= 3 and n.h(3) >= 3), "no first blocks"
maxrss = [max(rss(n.p[i].pid) for i in range(4))]


def rate(secs):
    a = n.h(0); t = time.time(); time.sleep(secs); return (n.h(0) - a) / (time.time() - t)


calm = rate(10)
print(f"L1: {MANY} addresses, each its own /16 group; calm {calm:.2f} blocks/s", flush=True)
half = len(ADDRS) // 2
att = [intr("addresses", 1, ADDRS[:half], P + 0), intr("addresses", 1, ADDRS[half:], P + 1)]
stop = [False]


def watch():
    while not stop[0]:
        maxrss[0] = max(maxrss[0], *(rss(n.p[i].pid) for i in range(4)))
        time.sleep(0.3)


th = threading.Thread(target=watch); th.start()
time.sleep(10)
got = rate(SECS - 25)
n.start(50, key="w", listen=f"0.0.0.0:{P+50}", external=f"127.0.0.1:{P+50}", seeds=f"127.0.0.1:{P}")
joined = n.wait("w joins under the flood", lambda: n.h(50) >= n.h(0) - 2 > 0, 40)
stop[0] = True; th.join()
[a.communicate() for a in att]
alive = all(n.p[i].poll() is None for i in range(4))
ok(alive and got > calm / 2, f"validators keep finalizing: {got:.2f} blocks/s (calm {calm:.2f})")
ok(maxrss[0] < 400, f"memory stays bounded: {maxrss[0]:.0f} MB under {MANY} connections")
ok(joined, "a fresh node still joins and syncs during the flood")
for i in list(n.p):
    n.stop(i)

# ---- L2: address-book flood (eclipse) ----
m = Net("many-book", "alice,faucet,w")
for i in range(4):
    m.start(i, listen=f"0.0.0.0:{P+i}", external=f"127.0.0.1:{P+i}")
assert m.wait("first blocks", lambda: m.h(0) >= 3 and m.h(3) >= 3), "no first blocks (L2)"
m.start(50, key="w", listen=f"0.0.0.0:{P+50}", external=f"127.0.0.1:{P+50}", seeds=f"127.0.0.1:{P}")
time.sleep(1)
flood = [intr("addresses", 1, ADDRS, P + 50)]
synced = m.wait("w syncs through the address-book flood", lambda: m.h(50) >= m.h(0) - 2 > 0, SECS - 5)
[a.communicate() for a in flood]
book = ""
try:
    book = open(f"{m.d}/node-w/peers.txt").read()
except Exception:
    pass
kept = [l for l in book.splitlines() if l and not l.startswith("#")]
invented = [a for a in kept if not a.startswith("127.0.0.1")]
ok(synced, f"the fresh node syncs though {MANY} strangers flood it with invented addresses")
ok(not invented, f"no invented address reaches the saved book ({len(invented)} of {len(kept)})")
for i in list(m.p):
    m.stop(i)

finish("MANY PEERS")
