#!/usr/bin/env python3
"""Strangers without a stake try to stop nodes, to fill them up, or to cut one off (AUDIT_PREP F64 to F73). Four validators, and w, a node that
follows. The attackers come from many addresses of this machine (10.77.x.1), so the limits for each address count.

  A. Two of them name 2,000 nodes that do not exist. w is started again and must find the real ones, also one it was not told of.
  B. One says hello under the address of a validator: w must still connect to the validator.
  C. 32 handshakes that come a byte at a time, from 4 addresses: a client must still get in.
  D. 144 connections that finish the handshake and stay, from 18 addresses: a client, and a validator, must still get in.
  E. The web pages while others send their request a byte at a time, read their answer a byte at a time, send a header without end, or open more
     connections than the node may have files.
  F. Behind nginx or Caddy each visitor counts, not the proxy.
  G. Floods from 3 addresses against two of the four validators: wrong transactions, votes and blocks, and requests for old blocks, read or not. Blocks
     must go on, and memory must stay.
  H. The dearest questions of the web API from 40 visitors at once, on a chain with full blocks. Blocks must go on.
  I. Sixteen strangers say to the validators that they have transactions, real ones and invented ones, and bring none. A payment must still arrive.
  J. What costs nothing: evidence that is not true and not due, from addresses without a coin. No node may keep it.
  K. 2,560 contracts of 64 KB that wait for one before them, from wallets with coins. Memory must stay.
usage: sudo python3 tests/abuse.py [A B ...]     (ten minutes; root for the addresses. B=<binary>, I=<the example intruder>)"""
import json, os, re, resource, socket, subprocess, sys, threading, time, urllib.error, urllib.request
import livenet
from livenet import Net, Q, ROOT, W, P, finish, ok, run
I = os.environ.get("I", ROOT + "/target/release/examples/intruder")
only = [a for a in sys.argv[1:] if len(a) == 1] or list("ABCDEFGHIJK")
IPS = [f"10.77.{i}.1" for i in range(1, 61)]
for ip in IPS + ["10.99.0.1"]:
    subprocess.run(["ip", "addr", "add", ip + "/32", "dev", "lo"], stderr=subprocess.DEVNULL)
n = Net("abuse-net", "alice,bob,carol,faucet,w," + ",".join(f"w{i}" for i in range(40)))
CHAIN = 7777


def intruder(what, secs, each, ips, port, *more):
    p = subprocess.Popen([I, what, str(CHAIN), str(secs), str(each), ",".join([f"{ip}:{port}" for ip in ips] + list(more))],
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    livenet.running.add(p)
    return p


def rss(i):
    return int(re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{n.p[i].pid}/status").read())[1]) / 1024


def client(ip, port):
    "a stranger with a question, as `qchain status` asks it: seconds until the answer, or None"
    t = time.time()
    try:
        r = subprocess.run([Q, "status", "--dir", n.d, "--node", f"{ip}:{port}"], capture_output=True, text=True, timeout=12, env=livenet.env)
    except subprocess.TimeoutExpired:
        return None
    return round(time.time() - t, 1) if "height=" in r.stdout else None


for i in range(4):
    n.start(i, *(["--faucet", "faucet"] if i == 0 else []), listen=f"0.0.0.0:{P+i}", external=f"127.0.0.1:{P+i}")
assert n.wait("first blocks", lambda: n.h(0) >= 3 and n.h(3) >= 3)
w = 5
wport = P + w
watch = lambda: n.start(w, key="w", listen=f"0.0.0.0:{wport}")
met = lambda i, log: f"peer {n.addr(i)[:12]} connected" in log
if "A" in only or "B" in only or "D" in only:
    watch()
    assert n.wait("w follows", lambda: n.h(w) >= n.h(0) - 1 > 0)

if "A" in only:
    print("\n=== A. nodes that do not exist ===", flush=True)
    a = intruder("addresses", 6, 1, IPS[:2], wport)
    print("  " + a.communicate()[0].strip())
    n.stop(w)
    mark = len(n.log(w))
    watch()
    ok(n.wait("w finds the validators", lambda: sum(met(i, n.log(w)[mark:]) for i in range(3)) == 3, 40), "started again, w finds the nodes it was told of")
    ok(n.wait("val3", lambda: met(3, n.log(w)[mark:]), 60), "and val3, which only the others know")
    ok(n.wait("height", lambda: n.h(w) >= n.h(0) - 1 > 0, 20), f"it follows the chain: {n.h(w)} of {n.h(0)}")
    txt = f"{n.d}/node-w/peers.txt"
    n.wait("the file", lambda: os.path.exists(txt), 5)
    kept = open(txt).read().split()
    ok(not [x for x in kept if x.startswith("1.")], f"what it keeps on disk: {len(kept)} words, none of the false addresses")

if "B" in only:
    print("\n=== B. the name of somebody else ===", flush=True)
    n.stop(w)
    subprocess.run(["rm", "-f", f"{n.d}/node-w/peers.txt"])
    n.stop(3)
    mark = len(n.log(w))
    watch()
    n.wait("w up", lambda: n.h(w) > 0)
    a = intruder("liar", 45, 1, IPS[2:4], wport, f"127.0.0.1:{P+3}")
    time.sleep(3)
    n.start(3, listen=f"0.0.0.0:{P+3}", external=f"127.0.0.1:{P+3}")
    ok(n.wait("val3 at w", lambda: met(3, n.log(w)[mark:]), 35), "w connects to val3, though two others say they are at its address")
    a.kill()

if "C" in only:
    print("\n=== C. handshakes that never end ===", flush=True)
    socks, go = [], [True]

    def drip(ip):
        while go[0]:
            try:
                s = socket.create_connection((ip, P), 3)
                s.sendall((1200).to_bytes(4, "big"))
                while go[0]:
                    time.sleep(3)
                    s.sendall(b"\0")
            except OSError:
                time.sleep(0.5)
    for ip in IPS[:4]:
        for _ in range(8):
            threading.Thread(target=drip, args=(ip,), daemon=True).start()
    time.sleep(8)  # eight from each address take a while: six at once, then one every two seconds
    t = [client("10.99.0.1", P) for _ in range(3)]
    ok(None not in t and max(t) < 5, f"a client gets in: {t} s")
    go[0] = False
    time.sleep(4)

if "D" in only:
    print("\n=== D. guests that stay ===", flush=True)
    a = intruder("silent", 60, 8, IPS[:18], wport)
    time.sleep(16)
    t = [client("10.99.0.1", wport) for _ in range(3)]
    ok(None not in t and max(t) < 5, f"a client gets in: {t} s")
    # val3 knows w's address only from w's hello, which has none: it is told
    n.stop(3)
    mark = len(n.log(w))
    n.start(3, listen=f"0.0.0.0:{P+3}", external=f"127.0.0.1:{P+3}", seeds=f"127.0.0.1:{P},10.99.0.1:{wport}")
    ok(n.wait("val3 at w", lambda: met(3, n.log(w)[mark:]), 20), "a validator gets in")
    time.sleep(3)
    s = n.api(w, "status")
    ok(s and s["height"] >= n.h(0) - 1, f"w follows the chain: {s and s['height']} of {n.h(0)}")
    a.kill()

HTTP = ("127.0.0.1", P + 100)


def get(path, headers={}, data=None, timeout=8, port=P + 100):
    t = time.time()
    try:
        r = urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{port}{path}", headers=headers, data=data), timeout=timeout)
        return r.status, r.read(), time.time() - t
    except urllib.error.HTTPError as e:
        return e.code, e.read(), time.time() - t
    except Exception as e:
        return 0, str(e).encode(), time.time() - t


def answers(what):
    r = [get("/api/status") for _ in range(3)]
    ok(all(x[0] == 200 for x in r), f"{what}: the page answers, {[round(x[2], 1) for x in r]} s" + "".join(f" ({x[1][:60]})" for x in r if x[0] != 200)[:200])


if "E" in only:
    print("\n=== E. slow and endless requests ===", flush=True)

    def many(k, first, then, every=0.5):
        "k connections that send `first` and then `then` again and again"
        go, l = [True], []
        for _ in range(k):
            try:
                s = socket.create_connection(HTTP, 3)
                s.sendall(first)
                l.append(s)
            except OSError:
                pass

        def run():
            while go[0]:
                for s in l:
                    try:
                        s.sendall(then)
                    except OSError:
                        pass
                time.sleep(every)
        threading.Thread(target=run, daemon=True).start()
        return go, l

    def end(g):
        g[0][0] = False
        [s.close() for s in g[1]]
        time.sleep(0.5)
    g = many(8, b"POST /api/view HTTP/1.1\r\nHost: x\r\nContent-Length: 200000\r\n\r\n", b"x")
    time.sleep(1)
    answers("8 bodies a byte at a time")
    end(g)
    g = many(8, b"GET /wallet HTTP/1.1\r\nHost: x\r\n\r\n" * 400, b"")  # nobody reads the 400 answers
    time.sleep(1)
    answers("8 that do not read their answers")
    end(g)
    g = many(300, b"GET /api/status HTTP/1.1\r\nHost: x\r\nX-Slow: ", b"y")
    time.sleep(1)
    answers(f"{len(g[1])} headers a byte at a time")
    end(g)
    before = rss(0)
    s = socket.create_connection(HTTP, 3)
    s.settimeout(3)
    sent = 0
    try:
        s.sendall(b"GET / HTTP/1.1\r\nX: ")
        while sent < 400 << 20:
            sent += s.send(b"a" * (1 << 20))
    except OSError:
        pass
    after = rss(0)
    s.close()
    ok(after - before < 30, f"a header without end: {sent >> 20} MB sent, memory {before:.0f} -> {after:.0f} MB")
    answers("after that")
    # more connections than files: a node with few files (a server's default is 1,024)
    n.stop(1)
    soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, (200, hard))
    n.start(1, listen=f"0.0.0.0:{P+1}", external=f"127.0.0.1:{P+1}")
    resource.setrlimit(resource.RLIMIT_NOFILE, (4000, hard))
    n.wait("val1", lambda: n.h(1) > 0)
    l = []
    for _ in range(400):
        try:
            l.append(socket.create_connection(("127.0.0.1", P + 101), 1))
        except OSError:
            break
    time.sleep(2)
    [s.close() for s in l]
    time.sleep(2)
    r = get("/api/status", port=P + 101)
    ok(r[0] == 200, f"{len(l)} connections to a node that may have 200 files: afterwards the page answers ({r[0]} {r[1][:50]})")
    ok(n.p[1].poll() is None and n.wait("val1 follows", lambda: n.h(1) >= n.h(0) - 1 > 0, 20), "and the node is well")

if "F" in only:
    print("\n=== F. behind a proxy ===", flush=True)
    via = lambda ip, **k: {"X-Forwarded-For": ip} | k
    a1, a2, a3 = ("%064x" % x for x in (0xA1, 0xA2, 0xA3))
    r = [get("/api/faucet", via("198.51.100.1"), a1.encode()), get("/api/faucet", via("198.51.100.2"), a2.encode()), get("/api/faucet", via("198.51.100.1"), a3.encode())]
    ok([x[0] for x in r] == [200, 200, 429], f"the faucet pays two visitors, and none of them twice: {[x[0] for x in r]}")
    r = get("/api/faucet", via("203.0.113.9, 198.51.100.1"), a3.encode())
    ok(r[0] == 429, f"a visitor who invents an address of his own before the proxy's: {r[0]}")
    codes = [get("/api/status", via("198.51.100.3"))[0] for _ in range(150)]
    ok(codes.count(429) > 20 and codes[0] == 200, f"150 questions of one visitor at once: {codes.count(200)} answered, {codes.count(429)} refused")
    ok(get("/api/status", via("198.51.100.4"))[0] == 200, "another visitor is answered")

if "G" in only or "H" in only:
    print("\n=== load, for full blocks ===", flush=True)
    c, o = run("loadtest", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", 6000)
    print("  " + (re.findall(r".*FINALIZED.*", o) or [o[-200:]])[0].strip())
    n.wait("all there", lambda: len({n.h(i) for i in range(4)}) == 1)
    b = max(n.api(0, "blocks?limit=100"), key=lambda x: x["txs"])

    def rate(secs=20):
        a, t = n.h(2), time.time()
        time.sleep(secs)
        return (n.h(2) - a) / (time.time() - t)
    calm = rate(12)
if "G" in only:
    print("\n=== G. floods ===", flush=True)
    print(f"  calm: {calm:.2f} blocks a second, memory {rss(0):.0f} and {rss(1):.0f} MB")
    for k, what in enumerate(("badtx", "badvote", "badcommit", "blocks", "hoard")):
        m0 = max(rss(0), rss(1))
        att = [intruder(what, 34, 8, IPS[20 + 6 * k + 3 * i:][:3], P + i) for i in (0, 1)]  # an address that did this once is not let in again for a while
        time.sleep(10)
        top, stop = [0], [False]

        def look():
            while not stop[0]:
                top[0] = max(top[0], *(rss(i) if n.p[i].poll() is None else 0 for i in (0, 1)))
                time.sleep(0.2)
        t = threading.Thread(target=look)
        t.start()
        got = rate()
        stop[0] = True
        t.join()
        said = [a.communicate()[0].strip() for a in att]
        alive = all(n.p[i].poll() is None for i in range(4))
        ok(alive and got > calm / 2, f"{what}: {got:.2f} blocks a second" + ("" if alive else ", A NODE ENDED"))
        print("  " + "; ".join(said))
        ok(top[0] - m0 < 150, f"{what}: memory {m0:.0f} -> {top[0]:.0f} MB")
        for i in (0, 1):
            if n.p[i].poll() is not None:
                n.p.pop(i)
                n.start(i, listen=f"0.0.0.0:{P+i}", external=f"127.0.0.1:{P+i}")
        n.wait("quiet again", lambda: len({n.h(i) for i in range(4)}) == 1, 60)
    ok(n.slashed() == 0, "nobody was slashed")

if "H" in only:
    print("\n=== H. dear questions ===", flush=True)
    t = n.api(0, f"block/{b['height']}")["transactions"][0]
    ask = [f"/api/block/{b['height']}", "/api/blocks?limit=100", "/api/status", f"/api/account/{t['from']}/txs", "/api/txs?limit=100", f"/api/tx/{t['id']}", "/api/validators"]
    stop, done = [False], []

    def visitor(k):
        j = k
        while not stop[0]:
            r = get(ask[j % len(ask)], {"X-Forwarded-For": f"198.51.100.{k + 1}"}, port=P + 100 + k % 2)
            done.append((r[0], r[2]))
            j += 1
    l = [threading.Thread(target=visitor, args=(k,)) for k in range(40)]
    [t.start() for t in l]
    time.sleep(3)
    m0, begin = max(rss(0), rss(1)), len(done)
    got = rate()
    stop[0] = True
    [t.join() for t in l]
    part = [x for x in done[begin:] if x[0] != 429]  # who asks too often is told so
    good = sorted(x[1] for x in part if x[0] == 200)
    ok(got > calm / 2, f"{got:.2f} blocks a second ({calm:.2f} without), {len(part) / 20:.0f} questions a second")
    ok(len(good) > 0.5 * len(part) and good[len(good) // 2] < 2, f"{len(good)} of {len(part)} answered, half of them within {good[len(good) // 2]:.2f} s; {len(done) - begin - len(part)} more were too many for one visitor")
    ok(max(rss(0), rss(1)) - m0 < 150, f"memory {m0:.0f} -> {max(rss(0), rss(1)):.0f} MB")

if "I" in only:
    print("\n=== I. those who say they have it ===", flush=True)
    if w not in n.p:
        watch()
    assert n.wait("w follows", lambda: n.h(w) >= n.h(0) - 1 > 0)

    def pay():
        "a payment told to w, which is no validator: seconds until it is in a block"
        t = time.time()
        c, o = run("send", "--dir", n.d, "--node", f"127.0.0.1:{wport}", "--from", "bob", "--to", "carol", "--amount", 1)
        return round(time.time() - t, 1) if c == 0 else None
    before = [pay() for _ in range(3)]
    att = [intruder("liars", 100, 4, [IPS[50 + i]], P + i) for i in range(4)]
    time.sleep(6)
    t = [pay() for _ in range(5)]
    [a.kill() for a in att]
    ok(None not in t and max(t) < 8, f"payments through w take {t} s, without them {before} s")
    time.sleep(3)

if "J" in only:
    print("\n=== J. what costs nothing ===", flush=True)
    n0 = n.api(0, "status")["mempool"]
    a = intruder("free", 15, 4, IPS[56:58], P)
    time.sleep(12)
    kept = [n.api(i, "status")["mempool"] for i in range(4)]
    ok(max(kept) - n0 < 5, f"kept by the four validators: {kept}")
    a.wait()

if "K" in only:
    print("\n=== K. large ones ===", flush=True)
    m0 = max(rss(i) for i in range(4))
    a = intruder("large", 45, 1, ["127.0.0.1"], P, n.d)
    time.sleep(42)
    m1, kept = max(rss(i) for i in range(4)), [n.api(i, "status")["mempool"] for i in range(4)]
    ok(m1 - m0 < 150, f"memory {m0:.0f} -> {m1:.0f} MB with {kept} waiting")
    a.wait()

n.end()
finish("ABUSE")
