#!/usr/bin/env python3
"""How a network grows with its validators: bytes and processor time for each validator and block, and time to final, with 4, 10, 20 and 30 of them.

All validators share ONE machine and the line between them is the loopback interface, so the time to final shows this machine (30 validators on two cores
wait for each other), while bytes and processor time are what each validator would need on a machine of its own. Bytes are those of the loopback
interface, with the TCP headers. Blocks carry nothing; what grows are the votes.
usage: [SIZES="4 10 20 30"] [SECS=60] [SETTLE=15] [QCHAIN_NEW_CHAIN_PROTOCOL=5] python3 tests/validators_bench.py      (ports 9500 to 9599 and 8650)"""
import json, os, shutil, statistics, subprocess, tempfile, time, urllib.request
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
B = os.environ.get("B", ROOT + "/target/release/qchain")
SECS, HZ = int(os.environ.get("SECS", "60")), os.sysconf("SC_CLK_TCK")
def api(p): return json.load(urllib.request.urlopen("http://127.0.0.1:8650/api/" + p, timeout=20))
def cpu(p):
    f = open(f"/proc/{p.pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / HZ
def rss(p): return next(int(l.split()[1]) for l in open(f"/proc/{p.pid}/status") if l.startswith("VmRSS")) / 1024
def lo(): return int(next(l for l in open("/proc/net/dev") if l.strip().startswith("lo:")).split(":")[1].split()[0])

print(f"{'validators':>10} {'blocks':>7} {'s/block':>8} {'later rounds':>12} {'kB sent/validator/block':>24} {'CPU ms/validator/block':>23} {'MiB':>5} {'block kB':>9}")
for n in map(int, os.environ.get("SIZES", "4 10 20 30").split()):
    D = tempfile.mkdtemp(prefix="qchain-many-")
    subprocess.run([B, "init", "--plaintext", "--dir", D, "--validators", str(n), "--wallets", "alice"], check=True, stdout=subprocess.DEVNULL)
    env = {**os.environ, "QCHAIN_IDLE_BLOCK_MS": "1000"}
    ps = []
    try:
        for i in range(n):
            more = ["--http", "127.0.0.1:8650"] if i == 0 else ["--seeds", "127.0.0.1:9500"]
            ps.append(subprocess.Popen([B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:{9500 + i}", *more], stdout=open(f"{D}/log{i}", "w"), stderr=subprocess.STDOUT, env=env))
            time.sleep(0.2)
        end = time.time() + 180
        while time.time() < end:  # everybody connected to everybody, and blocks coming
            try:
                s = api("status")
                if s.get("peers", 0) >= min(n - 1, 16) and s["height"] > 5: break
            except OSError: pass
            time.sleep(1)
        time.sleep(float(os.environ.get("SETTLE", "15")))
        h0, c0, b0, t0 = api("status")["height"], sum(map(cpu, ps)), lo(), time.time()
        time.sleep(SECS)
        h1, c1, b1, t1 = api("status")["height"], sum(map(cpu, ps)), lo(), time.time()
        k = h1 - h0
        if not k:
            print(f"{n:>10}: no block became final in {SECS} s"); continue
        got = [api(f"block/{h}") for h in range(h0 + 1, h1 + 1)]
        later = sum(b["round"] > 0 for b in got)
        assert all(p.poll() is None for p in ps), "a node ended"
        print(f"{n:>10} {k:>7} {(t1 - t0) / k:>8.2f} {later:>12} {(b1 - b0) / k / n / 1000:>24.0f} {(c1 - c0) * 1000 / k / n:>23.0f} {statistics.median(map(rss, ps)):>5.0f} {statistics.median(b['bytes'] for b in got) / 1000:>9.0f}", flush=True)
    finally:
        for p in ps: p.kill()
        for p in ps: p.wait()
        shutil.rmtree(D)
