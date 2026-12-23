#!/usr/bin/env python3
"""Two laptops in two homes (docs/BENCHMARKS.md, 2026-12-23): validators 0, 1 on one side, 2, 3 on the other, and
the only way between them is one TCP forwarder with little bandwidth (MBIT each way) and a delay (DELAY ms).
2, 3 dial 0 through it, as in windows/duo-test. TXS transfers are sent to validator 0; reported are how long that
takes, the longest time without a block, and the bytes that crossed. Fails if a transfer is lost, nodes differ, or,
with MAXGAP=<s>, a block took longer than that. B2=<binary>: the far side runs another build. CLOCK=<s>: the far side's clock is
that much ahead (needs libfaketime); no leader may then propose a block that is refused for its time. Each side is a
network namespace of its own, so nothing can go around the forwarder: needs root and `ip`.
usage: MBIT=4 DELAY=60 TXS=2000 python3 tests/slow_link.py"""
import json, os, re, shutil, socket, subprocess, sys, tempfile, threading, time, urllib.request

NS = [f"qnear{os.getpid()}", f"qfar{os.getpid()}"]
for n in NS:
    subprocess.run(["ip", "netns", "add", n], check=True)
    subprocess.run(["ip", "-n", n, "link", "set", "lo", "up"], check=True)
NSFD = [os.open(f"/var/run/netns/{n}", os.O_RDONLY) for n in NS]
side = lambda i: os.setns(NSFD[i], os.CLONE_NEWNET)  # of the calling thread

B = os.path.abspath(os.environ.get("B", "target/release/qchain"))
B2 = os.path.abspath(os.environ.get("B2", B))
RATE = float(os.environ.get("MBIT", "4")) * 125_000
DELAY = float(os.environ.get("DELAY", "60")) / 1000
TXS = os.environ.get("TXS", "2000")
CLOCK = float(os.environ.get("CLOCK", "0"))
P = int(os.environ.get("PORT", "9500"))
D = tempfile.mkdtemp(prefix="slowlink-", dir=os.environ.get("TMPDIR", "/tmp"))
count = [0, 0]


class Link:
    """One direction: all connections share its bandwidth; at most a quarter second is in flight."""
    def __init__(self, i):
        self.i, self.free, self.lock = i, 0.0, threading.Lock()

    def slot(self, n):
        with self.lock:
            now = time.time()
            self.free = max(self.free, now) + n / RATE
            count[self.i] += n
            return self.free


LINKS = [Link(0), Link(1)]


def pipe(a, b, link):
    import queue
    q = queue.Queue(64)

    def out():
        try:
            while (x := q.get()) is not None:
                time.sleep(max(0, x[0] - time.time()))
                b.sendall(x[1])
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(2)
            except OSError:
                pass
    threading.Thread(target=out, daemon=True).start()
    try:
        while d := a.recv(4096):
            t = link.slot(len(d))
            time.sleep(max(0, t - time.time() - 0.05))
            q.put((t + DELAY, d))
    except OSError:
        pass
    q.put(None)


def forward():
    side(1)
    s = socket.create_server(("127.0.0.1", P))
    s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
    while True:
        c, _ = s.accept()
        side(0)
        try:
            t = socket.create_connection(("127.0.0.1", P))
        except OSError:  # the near side is not up yet: they dial again
            c.close()
            side(1)
            continue
        for x in (c, t):
            x.setsockopt(6, 1, 1)
        t.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
        threading.Thread(target=pipe, args=(c, t, LINKS[1]), daemon=True).start()
        threading.Thread(target=pipe, args=(t, c, LINKS[0]), daemon=True).start()


def api(i, p):
    side(i // 2)
    return json.load(urllib.request.urlopen(f"http://127.0.0.1:{P - 1000 + i}/api/{p}", timeout=5))


def height(i):
    try:
        return api(i, "status")["height"]
    except Exception:
        return -1


env = {k: v for k, v in os.environ.items() if not k.startswith("QCHAIN_") or k == "QCHAIN_TRACE_CONSENSUS"}
env["QCHAIN_IDLE_BLOCK_MS"] = "1000"
subprocess.run([B, "init", "--plaintext", "--dir", D, "--validators", "4", "--wallets", "alice,bob"], env=env, stdout=subprocess.DEVNULL, check=True)
threading.Thread(target=forward, daemon=True).start()
ahead = env | {"LD_PRELOAD": "/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1", "FAKETIME": f"{CLOCK:+g}s", "FAKETIME_DONT_FAKE_MONOTONIC": "1"}
assert not CLOCK or os.path.exists(ahead["LD_PRELOAD"]), "libfaketime is not installed"
procs = []
for i in range(4):
    seeds = f"127.0.0.1:{P},127.0.0.1:{P + 1}" if i < 2 else f"127.0.0.1:{P},127.0.0.1:{P + 5 - i}"
    procs.append(subprocess.Popen(["ip", "netns", "exec", NS[i // 2], B if i < 2 else B2, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:{P + i}",
                 "--seeds", seeds, "--http", f"127.0.0.1:{P - 1000 + i}"],
                 env=ahead if CLOCK and i > 1 else env, stdout=open(f"{D}/log{i}.txt", "w"), stderr=subprocess.STDOUT))
bad = []
try:
    t = time.time()
    while min(height(i) for i in range(4)) < 5:
        if time.time() - t > 60:
            raise SystemExit(f"network did not start, see {D}")
        time.sleep(0.2)
    c0, h0, t0 = list(count), height(0), time.time()
    side(0)
    out = subprocess.run(["timeout", os.environ.get("GIVEUP", "120"), B, "loadtest", "--dir", D, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", TXS], env=env, capture_output=True, text=True).stdout
    after = height(0)
    time.sleep(5)
    if height(0) == after:
        bad.append(f"the chain stands still at block {after}")
    took, h1 = time.time() - t0, height(0)
    line = ([l for l in out.splitlines() if "FINALIZED" in l] or ["no result"])[-1]
    m = re.search(r"FINALIZED (\d+)/(\d+)", line)
    if not m or m[1] != m[2]:
        bad.append("transfers lost: " + line)
    time.sleep(4)
    b = [api(0, f"block/{h}") for h in range(h0, h1 + 1)]
    gaps = [(y["time"] - x["time"]) / 1000 for x, y in zip(b, b[1:])]
    top = min(height(i) for i in range(4))
    for h in range(1, top + 1):
        if len({api(i, f"block/{h}")["hash"] for i in range(4)}) != 1:
            bad.append(f"block {h} differs")
    logs = [open(f"{D}/log{i}.txt", errors="replace").read() for i in range(4)]
    if any(re.search("panicked|FATAL|SLASH|EQUIVOC|DOUBLE", l) for l in logs):
        bad.append("something bad in a log, see " + D)
    print(f"{RATE / 125000:g} Mbit/s, {DELAY * 1000:g} ms each way, far clock {CLOCK:+g} s: {line}")
    late = sum(l.count("BadTime") for l in logs[:1])
    if CLOCK or late:
        print(f"  proposals refused by validator 0 for their time: {late}")
    if late:
        bad.append(f"{late} proposals refused for their time")
    print(f"  longest time to a block {max(gaps):.1f} s; blocks not in round 0: {sum(x['round'] > 0 for x in b)} of {len(b)}; "
          f"crossed the link: {(count[0] - c0[0]) / 1e6:.1f} MB out, {(count[1] - c0[1]) / 1e6:.1f} MB back; "
          f"lost connections: {sum(l.count('disconnected') + l.count('too slow') for l in logs)}")
    if os.environ.get("MAXGAP") and max(gaps) > float(os.environ["MAXGAP"]):
        bad.append(f"a block took {max(gaps):.1f} s")
finally:
    for p in procs:
        p.kill()
        p.wait()
    for n in NS:
        subprocess.run(["ip", "netns", "del", n])
print("SLOW LINK: ALL PASS" if not bad else "SLOW LINK: FAILED: " + "; ".join(bad))
if not bad and not os.environ.get("KEEP"):
    shutil.rmtree(D)
sys.exit(bool(bad))
