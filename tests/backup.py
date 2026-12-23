#!/usr/bin/env python3
"""Backup and restore on live 4-validator networks (docs/STORAGE.md, "Backup and restore").

  A. A backup of a running validator under load: complete, executes from genesis, and the network does not notice.
  B. That validator's disk is lost while the chain cannot go on without it, after it signed for the height that is
     waiting. It comes back from the (older) backup: it signs nothing, also while the chain waits, until a block made after the
     restore is final; then it signs again. Nobody is slashed. Its blocks are the same as the others', byte for byte.
  C. The same loss with --sign-at-once instead: the validator signs another proposal for the height it had signed one for.
     If the others get to see it, its whole stake is burned. This shows that B tests something.
  D. An rpc node from a backup has the same indexes; a whole network goes back to a backup and runs on.

usage: python3 tests/backup.py [A B C D]    needs: cargo build --release; exit 1 on a failure
"""
import atexit, json, os, re, shutil, signal, subprocess, sys, time, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
Q = os.path.abspath(os.environ.get("B", ROOT + "/target/release/qchain"))
W = os.environ.get("OUT", "/tmp/claude-0/qbackup-%d" % int(time.time()))
P = int(os.environ.get("PORT", "9650"))
env = {k: v for k, v in os.environ.items() if not k.startswith("QCHAIN_")} | {"QCHAIN_IDLE_BLOCK_MS": "1000"}
failed, running = [], set()
atexit.register(lambda: [p.kill() for p in running])


def ok(c, what):
    print(("  PASS: " if c else "  FAIL: ") + what, flush=True)
    if not c:
        failed.append(what)


def run(*a):
    r = subprocess.run([Q, *map(str, a)], capture_output=True, text=True, env=env)
    return r.returncode, r.stdout + r.stderr


class Net:
    def __init__(self, name):
        self.d = f"{W}/{name}"
        os.makedirs(self.d)
        self.p, self.known = {}, {}
        c, o = run("init", "--plaintext", "--dir", self.d, "--validators", 4, "--wallets", "alice,bob")
        assert c == 0, o

    def start(self, i, *opt, d=None, key=None, fresh_log=False):
        log = f"{self.d}/log{i}.txt"
        f = open(log, "w" if fresh_log else "a")
        self.p[i] = subprocess.Popen(
            [Q, "node", "--dir", d or self.d, "--key", key or f"val{i}", "--listen", f"127.0.0.1:{P+i}", "--seeds",
             f"127.0.0.1:{P},127.0.0.1:{P+1},127.0.0.1:{P+2}", "--http", f"127.0.0.1:{P+100+i}", *opt], stdout=f, stderr=f, env=env)
        running.add(self.p[i])

    def stop(self, i, sig=signal.SIGTERM):
        self.p[i].send_signal(sig)
        p = self.p.pop(i)
        p.wait()
        running.discard(p)

    def end(self):
        for i in list(self.p):
            self.stop(i)

    def api(self, i, path):
        try:
            return json.load(urllib.request.urlopen(f"http://127.0.0.1:{P+100+i}/api/{path}", timeout=5))
        except Exception:
            return None

    def h(self, i):
        s = self.api(i, "status")
        return s["height"] if s else -1

    def wait(self, what, f, secs=60):
        t = time.time()
        while time.time() - t < secs:
            if f():
                return True
            time.sleep(0.2)
        print(f"  (waited {secs} s for: {what})")
        return False

    def log(self, i):
        return open(f"{self.d}/log{i}.txt").read()

    def slashed(self):
        return sum(self.log(i).count("SLASHED") for i in range(4))

    def addr(self, i, at=0):
        """The address of validator i: its node prints how it begins."""
        if i not in self.known:
            start = re.search(r"node up  addr=([0-9a-f]+)", self.log(i))[1]
            self.known[i] = [v["address"] for v in self.api(at, "validators")["validators"] if v["address"].startswith(start)][0]
        return self.known[i]


def up(name):
    n = Net(name)
    for i in range(4):
        n.start(i)
    assert n.wait("first blocks", lambda: n.h(0) >= 3 and n.h(3) >= 3)
    return n


def stake(n, i, at=0):
    v = {x["address"]: x for x in n.api(at, "validators")["validators"]}[n.addr(i)]
    return v["stake"], v["status"]


def lose_disk(n):
    """val3 signs for a height that cannot become final (val0 and val1 are down), then its disk is lost."""
    old = f"{n.d}/older.qbak"
    n.addr(3)  # asked for now, while a node answers
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", old)
    assert c == 0, o
    top = n.h(0)
    n.wait("more blocks", lambda: n.h(3) >= top + 5)
    # until val3 is the leader of the height that has to wait: then it has signed a proposal val2 has seen
    for _ in range(40):
        n.stop(0), n.stop(1)
        time.sleep(3)
        stuck = n.h(2)
        if re.search(rf"\[val3 #{stuck}\] propose \w+ \(round 0", n.log(3)):
            break
        n.start(0), n.start(1)
        n.wait("blocks", lambda: n.h(0) > stuck + 1)
    else:
        raise SystemExit("val3 never led the waiting height")
    time.sleep(5)
    ok(n.h(3) == stuck, f"two of four validators cannot finalize: the chain waits after block {stuck}; val3 has signed a proposal for the next")
    n.stop(3, signal.SIGKILL)
    os.rename(f"{n.d}/node-val3", f"{n.d}/lost-disk")
    return old, stuck


def a():
    print("A. backup of a running validator under load")
    n = up("a")
    load = subprocess.Popen([Q, "loadtest", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", "6000"],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
    n.wait("load", lambda: (n.api(3, "status") or {}).get("mempool", 0) > 100)
    sizes = []
    for k in range(6):
        f = f"{n.d}/hot{k}.qbak"
        before = n.h(3)
        c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f)
        after = n.h(3)
        m = re.search(r": (\d+) blocks, to block", o)
        blocks = int(m[1]) if m else -1
        sizes.append((blocks, os.path.getsize(f) if os.path.exists(f) else 0))
        if c or not before - 2 <= blocks <= after:
            ok(False, f"backup {k}: exit {c}, {blocks} blocks, node at {before} to {after}\n{o}")
        c, o = run("db", "check-backup", f, "--deep")
        if c:
            ok(False, f"backup {k} does not check: {o}")
        time.sleep(1)
    ok(sizes[-1][0] > sizes[0][0], f"six backups while blocks arrive, each executed from genesis: {sizes}")
    out = load.communicate()[0]
    ok(re.search(r"FINALIZED (\d+)/\1 ", out), "the load finished: " + out.strip().split("\n")[-1])
    s = [n.api(i, "status")["height"] for i in range(4)]
    ok(max(s) - min(s) <= 1 and n.slashed() == 0, f"all four validators are level: {s}")
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f"{n.d}/hot0.qbak")
    ok(c == 2 and "never overwrites" in o, "an existing file is not overwritten")
    n.end()
    c, o = run("db", "verify", "--dir", n.d, "--key", "val3", "--deep")
    ok(c == 0, "the directory that was backed up is untouched (db verify --deep)")


def b():
    print("B. a lost disk, a restore, and no second signature")
    n = up("b")
    old, stuck = lose_disk(n)
    c, o = run("db", "restore", "--from", old, "--dir", n.d, "--key", "val3", "--role", "validator")
    ok(c == 0 and "signs nothing until" in o, "restored from the older backup: " + o.strip().split("\n")[-2][:150])
    n.start(3, fresh_log=True)
    ok(n.wait("sync", lambda: n.h(3) == stuck), f"it catches up with val2 to block {stuck}")
    me = n.addr(3)
    time.sleep(25)
    ok(n.api(3, "status")["restored_waiting"] and n.h(2) == stuck, "it waits; the chain waits with it")
    ok(f"#{stuck}] propose" not in n.log(3), f"it leads block {stuck+1} and proposes nothing")
    n.start(0), n.start(1)
    ok(n.wait("blocks", lambda: n.h(0) > stuck + 2), "with the other validators back the chain goes on")
    ok(n.wait("sign", lambda: n.api(3, "status")["restored_waiting"] is False, 120), "a later block ends the wait")
    first = int(re.search(r"block (\d+) was made after this node was restored", n.log(3))[1])
    n.wait("signed blocks", lambda: n.h(0) >= first + 6)
    signed = {h: me in (n.api(0, f"block/{h}")["voters"] or []) for h in range(stuck - 3, first + 5)}
    lost = json.dumps([h for h in range(stuck + 1, first + 1) if signed[h]])
    ok(not any(signed[h] for h in range(stuck + 1, first + 1)), f"no signature of it in blocks {stuck+1} to {first}: {lost}")
    ok(any(signed[h] for h in range(first + 1, first + 5)), f"it signs again after block {first}")
    ok(not os.path.exists(f"{n.d}/node-val3/RESTORED"), "the mark is gone")
    s, st = stake(n, 3)
    ok(n.slashed() == 0 and s >= 99_000 and "SLASH" not in st, f"nobody was slashed; stake {s}, {st}")
    n.wait("level", lambda: n.h(0) == n.h(3))
    n.end()
    c, o = run("db", "verify", "--dir", n.d, "--key", "val3", "--deep")
    ok(c == 0, "db verify --deep of the restored directory")
    x, y = (open(f"{n.d}/node-val{i}/blocks/seg-000000.qlog", "rb").read() for i in (0, 3))
    k = min(len(x), len(y))
    ok(k > 100_000 and x[:k] == y[:k], f"its block log is the same as val0's ({k} bytes compared)")


def c_():
    print("C. the same with --sign-at-once: the danger is real")
    n = up("c")
    old, stuck = lose_disk(n)
    c, o = run("db", "restore", "--from", old, "--dir", n.d, "--key", "val3", "--role", "validator", "--sign-at-once")
    ok(c == 0 and "WARNING" in o, "restored with a warning")
    n.start(3, fresh_log=True)
    me = n.addr(3)[:12]
    ok(n.wait("second proposal", lambda: f"LEADER EQUIVOCATION by {me}" in n.log(3)),
       f"it signs a second proposal for block {stuck+1}: " + (re.findall(r"EQUIVOCATION.*? -> ", n.log(3)) or ["none"])[0])
    n.start(0), n.start(1)
    n.wait("blocks", lambda: n.h(0) > stuck + 8, 90)
    print(f"  stake afterwards: {stake(n, 3)} (burned if another validator received both)")
    n.end()


def d():
    print("D. an rpc node from a backup, and a whole network taken back")
    n = up("d")
    for k in range(3):
        run("send", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--to", "bob", "--amount", 100 + k)
    n.wait("blocks", lambda: n.h(0) >= 8)
    alice = n.api(0, "txs?limit=5")[0]["from"]
    f = f"{n.d}/all.qbak"
    c, o = run("db", "backup", "--dir", n.d, "--key", "val0", "--out", f)
    top = int(re.search(r": (\d+) blocks, to block", o)[1])
    want = n.api(0, f"account/{alice}/txs")
    tip = n.api(0, f"block/{top}")["hash"]
    # a new computer: only the backup
    new = f"{n.d}/elsewhere"
    c, o = run("db", "restore", "--from", f, "--dir", new, "--key", "watch")
    ok(c == 0 and "compare its hash" in re.sub(r"\s+", " ", o), "restored without a genesis file; its hash is shown to compare")
    ok(open(f"{new}/genesis.bin", "rb").read() == open(f"{n.d}/genesis.bin", "rb").read(), "the genesis file is the same")
    run("keygen", "--dir", new, "--name", "watch", "--plaintext")
    n.stop(3)
    n.start(3, d=new, key="watch", fresh_log=True)
    ok(n.wait("rpc", lambda: n.h(3) >= n.h(0) > top), "a node with a new key runs on it and follows the network")
    got = n.api(3, f"account/{alice}/txs")
    ok(want and got == want, f"the same {len(want or [])} transactions of an account from its index")
    n.stop(3)
    n.end()
    # all four go back to the backup
    for i in range(4):
        os.rename(f"{n.d}/node-val{i}", f"{n.d}/gone-val{i}")
        c, o = run("db", "restore", "--from", f, "--dir", n.d, "--key", f"val{i}", "--role", "rpc", "--sign-at-once")
        if c:
            ok(False, o)
    for i in range(4):
        n.start(i, fresh_log=True)
    ok(n.wait("new blocks", lambda: n.h(0) > top + 3 and n.h(3) > top + 3), f"the network goes on from block {top}")
    ok(n.api(1, f"block/{top}")["hash"] == tip and n.slashed() == 0, "with the same history before it; nobody slashed")
    n.end()


for name in sys.argv[1:] or ["A", "B", "C", "D"]:
    {"A": a, "B": b, "C": c_, "D": d}[name.upper()]()
print("folder:", W)
print("BACKUP: ALL PASS" if not failed else f"BACKUP: {len(failed)} FAILED")
sys.exit(1 if failed else 0)
