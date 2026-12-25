#!/usr/bin/env python3
"""Votes go where they are missing (src/routes.rs), on a live network of six validators, each with its own address, between which connections can be cut.

  A. All connected: after some blocks each validator sends little more than its own votes.
  B. Only a line is left, 0-1-2-3-4-5, and the cuts come without warning: every vote has to be passed on up to four times. Blocks go on, nearly
     all in round 0, and after a while all six votes are in them.
  C. All connected again: the traffic falls to what it was.
  D. A validator that signs two votes, each sent to another node, is found out though no node was told both; so is a leader with two blocks.
usage: sudo python3 tests/routes.py      (six minutes; QCHAIN_BIN=<binary>, QCHAIN_SEND_ALL=1 for the way it was)"""
import os, re, shutil, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import net_faults as nf
from net_faults import ok, sh
N = nf.N = 6
nf.W, nf.PORT = "/tmp/qnet-routes", 9440
nf.IP, nf.USERS = [f"127.0.1.{i + 1}" for i in range(N)], [f"q{i}" for i in range(N)]

def finals(i=0):
    "height, votes and round of each block in a node's log"
    return [tuple(map(int, m)) for m in re.findall(r"FINAL #(\d+) .*?votes=(\d+) .*?round=(\d+)", open(f"{nf.node_dir(i)}/log.txt", errors="replace").read())]
def lo(): return int(next(l for l in open("/proc/net/dev") if l.strip().startswith("lo:")).split(":")[1].split()[0])
def watch(secs):
    h0, b0, t0 = len(finals()), lo(), time.time()
    time.sleep(secs)
    got = finals()[h0:]
    return got, (lo() - b0) / max(1, len(got)) / N / 1000, (time.time() - t0) / max(1, len(got))

def main():
    nf.need_root(); nf.users()
    binary = os.environ.get("QCHAIN_BIN") or f"{nf.ROOT}/target/release/qchain"
    for i in range(N): sh("pkill", "-f", f"{nf.IP[i]}:{nf.PORT}", check=False)
    shutil.rmtree(nf.W, ignore_errors=True); os.makedirs(nf.W); os.chmod(nf.W, 0o755)
    shutil.copy(binary, f"{nf.W}/qchain")
    sh(f"{nf.W}/qchain", "init", "--plaintext", "--dir", f"{nf.W}/gen", "--validators", str(N), "--wallets", "alice")
    for i in range(N):
        os.makedirs(f"{nf.node_dir(i)}/keys")
        shutil.copy(f"{nf.W}/gen/genesis.bin", nf.node_dir(i)); shutil.copy(f"{nf.W}/gen/keys/val{i}.seed", f"{nf.node_dir(i)}/keys/")
        sh("chown", "-R", f"{nf.USERS[i]}:{nf.USERS[i]}", nf.node_dir(i))
    nf.fw_setup()
    try:
        for i in range(N): nf.start(i)
        dt, st = nf.wait_until(lambda s: all(s) and min(x[0] for x in s) >= 5, 60)
        ok(dt is not None, "network up")
        print("\n=== A. everybody connected to everybody ===", flush=True)
        time.sleep(15)
        got, kb, sec = watch(30)
        # its own two votes and what stands in a block, to five others, are 35 to 70 kB; with everything sent to everybody it is about 450
        ok(len(got) > 20 and kb < 130, f"{kb:.0f} kB for each validator and block, {sec:.2f} s a block")
        print("\n=== B. a line: each node reaches only its neighbours ===", flush=True)
        nf.partition([{i, i + 1} for i in range(N - 1)])
        t0 = time.time(); h0 = nf.maxh(nf.heights())
        dt, _ = nf.wait_until(lambda s: all(s) and min(x[0] for x in s) >= h0 + 3, 90)
        ok(dt is not None, f"three more blocks everywhere {time.time() - t0:.0f} s after the cuts")
        time.sleep(45)
        got, kb, sec = watch(60)
        late = sum(g[2] > 0 for g in got)
        ok(sec < 2 and late <= len(got) / 10, f"{len(got)} blocks, {sec:.2f} s each, {late} not in round 0, {kb:.0f} kB")
        jailed = nf.logs_grep("JAILED|SLASHED")
        ok(jailed == 0, "nobody is jailed: votes arrive in time to stand in a block")
        st = nf.heights()
        ok(all(st) and nf.maxh(st) - min(x[0] for x in st) <= 2, f"all six keep up ({[x and x[0] for x in st]})")
        print("\n=== C. all connections back ===", flush=True)
        nf.heal()
        time.sleep(60)
        got, kb, sec = watch(30)
        ok(len(got) > 20 and kb < 130, f"{kb:.0f} kB for each validator and block again, {sec:.2f} s a block")
        print("\n=== D. two votes, two nodes ===", flush=True)
        q = lambda *a: print("  " + subprocess.run([f"{nf.W}/qchain", *a], capture_output=True, text=True).stdout.strip().replace("\n", "\n  "), flush=True)
        for v, extra, what in ((5, [], "a double vote"), (4, ["--proposal"], "a leader with two blocks")):
            q("equivocate", "--dir", f"{nf.W}/gen", "--node", f"{nf.IP[0]}:{nf.PORT}", "--other", f"{nf.IP[3]}:{nf.PORT}", "--key", f"val{v}", *extra)
            end = time.time() + 25
            before = 1 if v == 4 else 0
            seen = lambda: re.findall("SLASHED validator", open(f"{nf.node_dir(1)}/log.txt", errors="replace").read())
            while time.time() < end and len(seen()) <= before: time.sleep(0.5)
            ok(len(seen()) == before + 1, f"{what} is found and punished, {25 - end + time.time():.0f} s later")
        h0 = nf.maxh(nf.heights())
        dt, st = nf.wait_until(lambda s: all(s) and min(x[0] for x in s) >= h0 + 3 and nf.agree(s), 60)
        ok(dt is not None, "and the four others go on")
    finally:
        for i in range(N): nf.kill(i)
        nf.fw_teardown()
    print("ROUTES: " + ("ALL PASS" if not nf.fails else f"FAILED {nf.fails}"))
    sys.exit(bool(nf.fails))
main()
