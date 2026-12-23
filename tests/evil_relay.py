#!/usr/bin/env python3
"""A peer that changes blocks on the way (AUDIT_PREP.md F54, F55). Validators 0, 1 and 3 of 4 run, so each is needed.
Validator 3 knows the others only through examples/evil_relay.rs, which sends it a changed copy of each block with
transactions before the real one. The chain must go on, and validator 3 must store what everyone else stored and
come back from its own disk.
`list` needs v0.23: older versions do not take lists.
usage: cargo build --release --example evil_relay && [B=<binary>] python3 tests/evil_relay.py"""
import json, os, re, shutil, subprocess, sys, tempfile, time, urllib.request

B = os.path.abspath(os.environ.get("B", "target/release/qchain"))
EVIL = os.path.abspath("target/release/examples/evil_relay")
P = int(os.environ.get("PORT", "9600"))
env = {k: v for k, v in os.environ.items() if not k.startswith("QCHAIN_")} | {"QCHAIN_IDLE_BLOCK_MS": "1000"}
bad = []


def api(i, p):
    return json.load(urllib.request.urlopen(f"http://127.0.0.1:{P - 1000 + i}/api/{p}", timeout=5))


def height(i):
    try:
        return api(i, "status")["height"]
    except Exception:
        return -1


def wait(what, s, f):
    t = time.time()
    while not f():
        if time.time() - t > s:
            bad.append(what)
            return False
        time.sleep(0.2)
    return True


def round_(what):
    D = tempfile.mkdtemp(prefix=f"evil-{what}-")
    subprocess.run([B, "init", "--plaintext", "--dir", D, "--validators", "4", "--wallets", "alice,bob,carol"], env=env, stdout=subprocess.DEVNULL, check=True)
    procs = {}

    def node(i, seeds):
        a = [B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:{P + i}", "--http", f"127.0.0.1:{P - 1000 + i}"]
        procs[i] = subprocess.Popen(a + (["--seeds", seeds] if seeds else []), env=env, stdout=open(f"{D}/log{i}.txt", "a"), stderr=subprocess.STDOUT)

    def stop(i):
        p = procs.pop(i)
        p.kill()
        p.wait()

    try:
        node(0, f"127.0.0.1:{P + 1}")
        node(1, f"127.0.0.1:{P}")
        node(3, "")
        if not wait(f"{what}: nodes did not start", 30, lambda: min(height(i) for i in (0, 1, 3)) >= 0):
            return
        time.sleep(1)
        cid = api(0, "status")["chain_id"]
        procs["evil"] = subprocess.Popen([EVIL, f"127.0.0.1:{P}", f"127.0.0.1:{P + 3}", str(cid), what], stdout=open(f"{D}/evil.txt", "w"))
        if not wait(f"{what}: no blocks through the relay", 60, lambda: height(3) >= 3):
            return
        # the first transaction of each sender carries its public key, later ones do not
        for n in range(4):
            for who, to in (("alice", "bob"), ("bob", "carol"), ("carol", "alice")):
                subprocess.run([B, "send", "--dir", D, "--node", f"127.0.0.1:{P}", "--from", who, "--to", to, "--amount", "5"], env=env, capture_output=True, timeout=20)
            h = height(0)
            if not wait(f"{what}: the chain stopped at block {h}", 60, lambda: min(height(i) for i in (0, 1, 3)) >= h + 2):
                break
        copies = open(f"{D}/evil.txt").read().count("changed copy")
        if copies < 3:
            bad.append(f"{what}: only {copies} changed copies were sent, nothing tested")
        top = height(3)
        same = sum(api(0, f"block/{h}")["hash"] == api(3, f"block/{h}")["hash"] for h in range(1, top + 1))
        rounds = max(api(0, f"block/{h}")["round"] for h in range(1, top + 1))
        if same != top:
            bad.append(f"{what}: {top - same} blocks differ")
        stop("evil")
        stop(3)
        r = subprocess.run([B, "db", "verify", "--dir", D, "--key", "val3", "--deep"], env=env, capture_output=True, text=True)
        if r.returncode:
            bad.append(f"{what}: validator 3's own blocks are damaged: " + (r.stdout + r.stderr).strip().splitlines()[-1])
        # from its blocks alone, with nobody to ask
        r = subprocess.run([B, "db", "rebuild", "--dir", D, "--key", "val3"], env=env, capture_output=True, text=True)
        if r.returncode:
            bad.append(f"{what}: db rebuild fails: " + (r.stdout + r.stderr).strip().splitlines()[-1])
        node(3, "")
        wait(f"{what}: validator 3 does not start from its own blocks", 40, lambda: height(3) >= top)
        logs = open(f"{D}/log3.txt", errors="replace").read()
        others = {api(0, f"block/{h}")["proposer"] for h in range(1, top + 1) if api(0, f"block/{h}")["txs"]}
        if len(others) < 2 or "REJECT proposal" in logs:
            bad.append(f"{what}: validator 3 refused {logs.count('REJECT proposal')} good blocks because of a changed copy")
        if re.search("panicked|SLASH", logs):
            bad.append(f"{what}: something bad in a log, see {D}")
        print(f"{what}: {copies} changed copies, {top} blocks, highest round {rounds}; copies ignored by validator 3: {logs.count('IGNORE a')}")
    finally:
        for p in list(procs):
            stop(p)
        if not bad and not os.environ.get("KEEP"):
            shutil.rmtree(D)
        else:
            print("see", D)


for what in sys.argv[1:] or ["body", "pk", "list"]:
    round_(what)
print("EVIL RELAY: ALL PASS" if not bad else "EVIL RELAY: FAILED: " + "; ".join(bad))
sys.exit(bool(bad))
