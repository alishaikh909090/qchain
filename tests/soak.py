#!/usr/bin/env python3
"""Long run with faults (Phase 2 step 5d, docs/STORAGE.md).

Four validators of a protocol 3 chain on one machine: val0 and val1 with --low-memory, val2 with --state-db,
val3 with everything in memory. For HOURS hours: transfers between new wallets (so the number of accounts
grows), token transfers to new addresses (so the contract's storage grows), and every EVERY seconds one fault:

  restart   SIGTERM and start again              kill      SIGKILL and start again
  pause     SIGSTOP for 20 s                     away      down for 60 s, then catch up
  damage    random bytes of trees.redb changed while the node is down. The node may find this at the start or,
            when it reads that record, much later: then it stops with exit code 3, once, and is started
            again (as a service would) and writes its state again from the blocks
  all       SIGKILL of all four at once

After every fault the chain must finalize new blocks and all nodes must be level within LIMIT seconds. The time a
node takes to write a damaged state again from the blocks does not count (it executes the whole chain and grows
with it); it is recorded.
The hashes of all blocks are compared between the four nodes while it runs. A block's header holds the state
root after the block before it, so equal hashes mean equal states. At the end every node is stopped and
`db verify --deep` executes its whole chain again and compares the state on disk with the result.

Writes one JSON line per sample and per event to OUT/soak.jsonl.
usage: HOURS=3 python3 tests/soak.py OUT
B3=<binary>: val3 runs another build, e.g. the last release, to test both versions in one network.
"""
import json, os, random, re, signal, subprocess, sys, threading, time, urllib.request

OUT = os.path.abspath(sys.argv[1])
HOURS = float(os.environ.get("HOURS", "3"))
EVERY = float(os.environ.get("EVERY", "120"))
RATE = int(os.environ.get("RATE", "1500"))  # transfers per round of load
LIMIT = 180
B = os.path.abspath(os.environ.get("B", "target/release/qchain"))
B3 = os.path.abspath(os.environ.get("B3", B))
WASM = os.path.abspath("contracts/build/token.wasm")
D = OUT + "/net"
MODE = [["--low-memory"], ["--low-memory"], ["--state-db"], []]
rnd = random.Random(int(os.environ.get("SEED", "1")))
os.makedirs(D, exist_ok=False)
env = {k: v for k, v in os.environ.items() if not k.startswith("QCHAIN_")}
env["QCHAIN_IDLE_BLOCK_MS"] = "1000"
T0 = time.time()
log = open(OUT + "/soak.jsonl", "a", buffering=1)
lock = threading.Lock()
failures, stopping = [], threading.Event()
node = lambda i: f"127.0.0.1:{9700 + i}"
procs = [None] * 4


def put(kind, **kw):
    with lock:
        log.write(json.dumps({"t": round(time.time() - T0, 1), "kind": kind, **kw}) + "\n")
    if kind != "sample":
        print(f"{time.time() - T0:8.0f}s {kind} {json.dumps(kw)}", flush=True)


def fail(what):
    failures.append(what)
    put("FAIL", what=what)


def cli(*a, timeout=300):
    r = subprocess.run([B, *a], env=env, capture_output=True, text=True, timeout=timeout)
    return r.stdout + r.stderr


def api(i, path):
    with urllib.request.urlopen(f"http://127.0.0.1:{8700 + i}{path}", timeout=5) as r:
        return json.load(r)


def height(i):
    try:
        return api(i, "/api/status")["height"]
    except Exception:
        return None


def start(i):
    f = open(f"{OUT}/log{i}.txt", "ab")
    procs[i] = subprocess.Popen(
        [B3 if i == 3 else B, "node", "--dir", D, "--key", f"val{i}", "--listen", node(i), "--seeds", f"{node(0)},{node(1)}",
         "--http", f"127.0.0.1:{8700 + i}", *MODE[i]], env=env, stdout=f, stderr=f)


def stop(i, sig=signal.SIGTERM):
    procs[i].send_signal(sig)
    procs[i].wait(timeout=120)


def rss(i):
    try:
        s = open(f"/proc/{procs[i].pid}/status").read()
        return int(re.search(r"VmRSS:\s+(\d+)", s)[1]) // 1024
    except Exception:
        return None


def tip(but=()):
    return max([h for h in (height(i) for i in range(4) if i not in but) if h is not None], default=0)


down = set()  # nodes stopped on purpose
hurt = set()  # nodes whose file was damaged and not yet set aside by the node


def watch(i):
    """Start node i again if it stopped. Right only if its file was damaged by this test, and once."""
    if procs[i].poll() is None:
        return
    rc = procs[i].returncode
    said = open(f"{OUT}/log{i}.txt", errors="replace").read()[-3000:]
    if rc == 3 and i in hurt and "FATAL: the state on disk cannot be read" in said:
        put("found", node=i)
    else:
        fail(f"val{i} stopped by itself, exit {rc}: {said[-300:]}")
    hurt.discard(i)
    start(i)


def rebuilding(i):
    s = open(f"{OUT}/log{i}.txt", errors="replace").read()
    return procs[i].poll() is None and s.rfind("state on disk not used to start") > s.rfind(" node up ")


def unhurt():
    for i in list(hurt):
        q = f"{D}/node-val{i}/quarantine"
        if os.path.isdir(q) and len([n for n in os.listdir(q) if n.endswith("trees.redb")]) > aside.get(i, 0):
            aside[i] = len([n for n in os.listdir(q) if n.endswith("trees.redb")])
            if procs[i].poll() is None:
                hurt.discard(i)  # it was found at the start


aside = {}


def sampler():
    checked = 0
    while not stopping.wait(10):
        hs, st = [], []
        for i in range(4):
            try:
                s = api(i, "/api/status")
            except Exception:
                s = {}
            hs.append(s.get("height"))
            st.append((s.get("state_db") or {}))
            if i not in down:
                watch(i)
        unhurt()
        size = lambda i, f: os.path.getsize(f"{D}/node-val{i}/{f}") if os.path.exists(f"{D}/node-val{i}/{f}") else 0
        # compare every block all four hold (each once), a few hundred per sample at most
        n = 0
        while None not in hs and checked + 1 <= min(hs) - 1 and n < 300:
            try:
                got = {api(i, f"/api/block/{checked + 1}")["hash"] for i in range(4)}
            except Exception:
                break
            checked += 1
            n += 1
            if len(got) != 1:
                fail(f"block {checked}: the nodes hold different hashes {got}")
        put("sample", heights=hs, rss=[rss(i) for i in range(4)], compared=checked,
            trees=[size(i, "trees.redb") for i in range(3)], behind=[(s.get("height") or 0) - (s.get("written") or 0) for s in st],
            waited=[s.get("waited_ms") for s in st], **totals)


totals = {"transfers": 0, "token_calls": 0, "refused": 0}


def alive():
    return rnd.choice([i for i in range(4) if i not in down] or [0])


def transfers():
    while not stopping.is_set():
        try:
            out = cli("loadtest", "--dir", D, "--node", node(alive()), "--from", "alice", "--txs", str(RATE), "--conns", "4", timeout=600)
        except subprocess.TimeoutExpired:
            out = "timeout"
        m = re.search(r"FINALIZED (\d+)/(\d+)", out)
        totals["transfers"] += int(m[1]) if m else 0
        if not m:
            put("load-interrupted", why=(re.findall(r'refused|UnexpectedEof|WouldBlock|timeout|not final', out) or ['?'])[0])
            stopping.wait(10)


def tokens(who):
    r = random.Random(who)
    while not stopping.is_set():
        to = r.randbytes(ADDR).hex()
        try:
            out = cli("call", "--dir", D, "--node", node(alive()), "--from", who, "--contract", "t",
                      "--method", "transfer", "--arg", f"addr:{to}", "--arg", "u64:1", timeout=120)
        except subprocess.TimeoutExpired:
            out = ""
        ok = "contract SUCCEEDED" in out
        totals["token_calls" if ok else "refused"] += 1
        if not ok:
            stopping.wait(1)


def fault(kind, i):
    before = tip()
    t = time.time()
    if kind in ("restart", "kill"):
        down.add(i)
        stop(i, signal.SIGKILL if kind == "kill" else signal.SIGTERM)
        start(i)
    elif kind == "pause":
        procs[i].send_signal(signal.SIGSTOP)
        time.sleep(20)
        procs[i].send_signal(signal.SIGCONT)
    elif kind == "away":
        down.add(i)
        stop(i)
        time.sleep(60)
        start(i)
    elif kind == "damage":
        down.add(i)
        stop(i)
        p = f"{D}/node-val{i}/trees.redb"
        n = os.path.getsize(p)
        with open(p, "r+b") as f:
            for _ in range(rnd.choice([1, 20, 300])):
                f.seek(rnd.randrange(n))
                f.write(rnd.randbytes(1))
        hurt.add(i)
        start(i)
    elif kind == "all":
        down.update(range(4))
        for p in procs:
            p.send_signal(signal.SIGKILL)
        for p in procs:
            p.wait()
        for k in range(4):
            start(k)
    up = time.time()
    down.clear()
    rebuilt, since = 0, time.time()
    while time.time() - since < LIMIT and time.time() - up < 3600:
        if any(rebuilding(k) for k in range(4)):
            since = time.time()
            rebuilt = round(since - up, 1)
        hs = [height(k) for k in range(4)]
        if None not in hs and min(hs) > before + 2 and max(hs) - min(hs) <= 2:
            break
        time.sleep(0.5)
    else:
        fail(f"{kind} of val{i}: not back within {LIMIT} s: {[height(k) for k in range(4)]}, tip before {before}")
    put("event", what=kind, node=i, back=round(time.time() - up, 1), rebuilt=rebuilt, heights=[height(k) for k in range(4)])


print(cli("init", "--plaintext", "--dir", D, "--validators", "4", "--wallets", "alice,bob,c0,c1,c2,c3")[-200:])
for i in range(4):
    start(i)
time.sleep(6)
out = cli("deploy", "--dir", D, "--node", node(0), "--from", "bob", "--wasm", WASM, "--arg", "u64:1000000000",
          "--arg", "str:T", "--name", "t", "--admin", "bob")
assert "contract SUCCEEDED" in out, out
callers = ["c0", "c1", "c2", "c3"]
for c in callers:
    out = cli("call", "--dir", D, "--node", node(0), "--from", "bob", "--contract", "t", "--method", "transfer",
              "--arg", f"addr:{c}", "--arg", "u64:100000000")
    assert "contract SUCCEEDED" in out, out
ADDR = 32
threads = [threading.Thread(target=sampler), threading.Thread(target=transfers)]
threads += [threading.Thread(target=tokens, args=(c,)) for c in callers]
put("start", hours=HOURS, modes=[" ".join(m) or "in memory" for m in MODE])
for t in threads:
    t.start()
kinds = ["restart", "kill", "kill", "pause", "away", "damage", "all"]
end = T0 + HOURS * 3600
try:
    while time.time() + 60 < end and len(failures) < 20:
        for kind in rnd.sample(kinds, len(kinds)):
            stopping.wait(EVERY)
            if time.time() + 60 > end:
                break
            fault(kind, rnd.randrange(3) if kind == "damage" else rnd.randrange(4))
except Exception as e:
    fail(f"the test itself: {e!r}")
stopping.set()
for t in threads:
    t.join()
time.sleep(5)
hs = [height(i) for i in range(4)]
put("end", heights=hs, **totals)
if None in hs or max(hs) - min(hs) > 1:
    fail(f"heights at the end: {hs}")
for i in range(4):
    stop(i)
for i in range(4):
    r = subprocess.run([B3 if i == 3 else B, "db", "verify", "--dir", D, "--key", f"val{i}", "--deep"], env=env, capture_output=True, text=True)
    t = r.stdout + r.stderr
    good = r.returncode == 0 and (i == 3 or "state on disk equals" in t)
    put("verify", node=i, ok=good, says=t.strip()[-400:])
    if not good:
        fail(f"val{i}: db verify --deep: exit {r.returncode}")
logs = [open(f"{OUT}/log{i}.txt", errors="replace").read() for i in range(4)]
for i, s in enumerate(logs):
    for bad in ("STATE-DB OFF", "panicked at src"):
        if bad in s:
            fail(f"val{i}: '{bad}' in its log")
put("result", failures=len(failures))
print("SOAK: ALL PASS" if not failures else f"SOAK: {len(failures)} FAILURES")
sys.exit(bool(failures))
