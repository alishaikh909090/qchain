#!/usr/bin/env python3
"""Network-fault tests on a live 4-validator network (reproducible, Linux, needs root).

Each validator runs as its own Unix user on its own loopback address (127.0.1.1-4). iptables gives
every packet a node sends that node's address (SNAT by owner) and drops packets between chosen
addresses (INPUT), so a "partition" is real packet loss on established TCP connections, as on a
broken WAN link: nothing in qchain is told about it.

Scenarios (each prints PASS/FAIL with the numbers it saw):
  A. 2|2 split for SPLIT_SECS: no side finalizes (no fork), then heal: finality resumes, all agree.
  B. one validator isolated: the other three keep finalizing; after heal it catches up.
  C. crash (kill -9) and restart of a validator while the network runs: it rejoins, nobody is
     slashed, no double-sign is reported.
  D. rolling restart of all four validators, one at a time.
  E. every node's stored chain is a prefix of every other's (byte-identical blocks).

Usage: sudo python3 tests/net_faults.py      (SPLIT_SECS=60 by default; env var to change)
"""
import os, re, shutil, signal, subprocess, sys, time, hashlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
W = "/tmp/qnet-faults"
N = 4
SPLIT = int(os.environ.get("SPLIT_SECS", "60"))
IP = [f"127.0.1.{i + 1}" for i in range(N)]
PORT = 9400
USERS = [f"q{i}" for i in range(N)]
fails = []
procs = {}


def ok(c, what):
    print(("  PASS: " if c else "  FAIL: ") + what, flush=True)
    if not c:
        fails.append(what)


def sh(*a, check=True):
    return subprocess.run(a, check=check, capture_output=True, text=True)


def need_root():
    if os.geteuid() != 0 or shutil.which("iptables") is None or shutil.which("setpriv") is None:
        print("SKIP: needs root, iptables and setpriv")
        sys.exit(0)


def users():
    for u in USERS:
        if sh("id", u, check=False).returncode != 0:
            sh("useradd", "-M", "-s", "/usr/sbin/nologin", u)


def fw_setup():
    for t, chain, hook in (("nat", "QFAULT_NAT", "POSTROUTING"), ("filter", "QFAULT", "INPUT")):
        sh("iptables", "-t", t, "-N", chain, check=False)
        sh("iptables", "-t", t, "-F", chain)
        if sh("iptables", "-t", t, "-C", hook, "-j", chain, check=False).returncode != 0:
            sh("iptables", "-t", t, "-I", hook, "-j", chain)
    for i in range(N):
        sh("iptables", "-t", "nat", "-A", "QFAULT_NAT", "-m", "owner", "--uid-owner", USERS[i],
           "-j", "SNAT", "--to-source", IP[i])


def fw_teardown():
    for t, chain, hook in (("nat", "QFAULT_NAT", "POSTROUTING"), ("filter", "QFAULT", "INPUT")):
        sh("iptables", "-t", t, "-D", hook, "-j", chain, check=False)
        sh("iptables", "-t", t, "-F", chain, check=False)
        sh("iptables", "-t", t, "-X", chain, check=False)


def partition(groups):
    sh("iptables", "-F", "QFAULT")
    for a in range(N):
        for b in range(N):
            if a != b and not any(a in g and b in g for g in groups):
                sh("iptables", "-A", "QFAULT", "-s", IP[a], "-d", IP[b], "-j", "DROP")


def heal():
    sh("iptables", "-F", "QFAULT")


def node_dir(i):
    return f"{W}/n{i}"


def start(i):
    args = [f"{W}/qchain", "node", "--dir", node_dir(i), "--key", f"val{i}",
            "--listen", f"{IP[i]}:{PORT}", "--seeds", ",".join(f"{IP[j]}:{PORT}" for j in range(N) if j != i),
            # one block a second even when idle, as these scenarios were measured with (v0.20: 30 s idle)
            "--idle-block-ms", os.environ.get("QCHAIN_IDLE_BLOCK_MS", "1000")]
    log = open(f"{node_dir(i)}/log.txt", "a")
    procs[i] = subprocess.Popen(["setpriv", f"--reuid={USERS[i]}", f"--regid={USERS[i]}", "--clear-groups"] + args,
                                stdout=log, stderr=subprocess.STDOUT)


def kill(i, sig=signal.SIGKILL):
    p = procs.pop(i, None)
    if p:
        # setpriv execs qchain, so the pid is the node's
        p.send_signal(sig)
        p.wait(10)


def status(i):
    r = sh(f"{W}/qchain", "status", "--dir", node_dir(0), "--node", f"{IP[i]}:{PORT}", check=False)
    m = re.search(r"height=(\d+) tip=([0-9a-f]+) round=(\d+)", r.stdout)
    return (int(m.group(1)), m.group(2), int(m.group(3))) if m else None


def heights():
    return [status(i) for i in range(N)]


def agree(st):
    """Safety: nodes at the same height have the same tip."""
    by = {}
    for s in st:
        if s:
            by.setdefault(s[0], set()).add(s[1])
    return all(len(v) == 1 for v in by.values())


def wait_until(cond, secs):
    t = time.time()
    while time.time() - t < secs:
        st = heights()
        if cond(st):
            return time.time() - t, st
        time.sleep(1)
    return None, heights()


def maxh(st):
    return max(s[0] for s in st if s)


def logs_grep(pat):
    n = 0
    for i in range(N):
        with open(f"{node_dir(i)}/log.txt", errors="replace") as f:
            n += sum(1 for line in f if re.search(pat, line))
    return n


def block_log(i):
    """A node's stored blocks: the v0.21 segment files in order (or a pre-v0.21 blocks.bin)."""
    d = f"{node_dir(i)}/node-val{i}"
    segs = sorted(f for f in os.listdir(f"{d}/blocks") if f.endswith(".qlog")) if os.path.isdir(f"{d}/blocks") else []
    if segs:
        return b"".join(open(f"{d}/blocks/{f}", "rb").read() for f in segs)
    return open(f"{d}/blocks.bin", "rb").read() if os.path.exists(f"{d}/blocks.bin") else b""


def chains_are_prefixes():
    blobs = [block_log(i) for i in range(N)]
    m = min(len(b) for b in blobs)
    return all(b[:m] == blobs[0][:m] for b in blobs), m


def main():
    need_root()
    users()
    binary = os.environ.get("QCHAIN_BIN")  # test another build (e.g. an older release) instead
    if not binary:
        subprocess.run(["cargo", "build", "--release", "-q"], cwd=ROOT, check=True)
    for i in range(N):
        sh("pkill", "-f", f"{IP[i]}:{PORT}", check=False)
    shutil.rmtree(W, ignore_errors=True)
    os.makedirs(W)
    shutil.copy(binary or f"{ROOT}/target/release/qchain", f"{W}/qchain")
    os.chmod(W, 0o755)
    sh(f"{W}/qchain", "init", "--plaintext", "--dir", f"{W}/gen", "--validators", str(N), "--wallets", "alice")
    for i in range(N):
        os.makedirs(f"{node_dir(i)}/keys")
        shutil.copy(f"{W}/gen/genesis.bin", node_dir(i))
        shutil.copy(f"{W}/gen/keys/val{i}.seed", f"{node_dir(i)}/keys/")
        sh("chown", "-R", f"{USERS[i]}:{USERS[i]}", node_dir(i))
    fw_setup()
    try:
        for i in range(N):
            start(i)
        dt, st = wait_until(lambda s: all(s) and min(x[0] for x in s) >= 5, 60)
        ok(dt is not None, f"network up: heights {[x and x[0] for x in st]}")

        print(f"\n=== A. 2|2 split for {SPLIT} s ===", flush=True)
        partition([{0, 1}, {2, 3}])
        time.sleep(3)  # a block that was already being decided may still land
        h0 = maxh(heights())
        samples_agree = True
        t = time.time()
        while time.time() - t < SPLIT:
            st = heights()
            samples_agree &= agree(st)
            time.sleep(2)
        st = heights()
        h1 = maxh(st)
        rounds = [x[2] for x in st if x]
        ok(h1 <= h0 + 1, f"no finality while split (max height {h0} -> {h1}); rounds now {rounds}")
        ok(samples_agree and agree(st), "no conflicting tips at any sampled height (no fork)")
        heal()
        dt, st = wait_until(lambda s: all(s) and min(x[0] for x in s) >= h1 + 3 and agree(s), 180)
        ok(dt is not None, f"after heal all 4 finalize again and agree: {dt and round(dt, 1)} s "
           f"(heights {[x and x[0] for x in st]})")

        print(f"\n=== B. validator 3 isolated for {SPLIT // 2} s ===", flush=True)
        partition([{0, 1, 2}, {3}])
        time.sleep(3)
        st0 = heights()
        time.sleep(SPLIT // 2)
        st1 = heights()
        maj = min(st1[i][0] - st0[i][0] for i in range(3))
        ok(maj >= SPLIT // 4, f"the other three kept finalizing: +{maj} blocks in {SPLIT // 2} s")
        ok(st1[3][0] <= st0[3][0] + 1, f"isolated node stopped at {st1[3][0]}")
        heal()
        dt, st = wait_until(lambda s: all(s) and s[3][0] >= max(x[0] for x in s[:3]) - 1 and agree(s), 120)
        ok(dt is not None, f"isolated node caught up after heal: {dt and round(dt, 1)} s")

        print("\n=== C. crash (kill -9) and restart of validator 1 ===", flush=True)
        kill(1)
        st0 = heights()
        time.sleep(15)
        st1 = heights()
        ok(st1[1] is None and min(st1[i][0] - st0[i][0] for i in (0, 2, 3)) >= 5,
           f"three validators keep finalizing while one is down: {[x and x[:3:2] for x in st0]} -> "
           f"{[x and x[:3:2] for x in st1]} (height, round)")
        start(1)
        dt, st = wait_until(lambda s: all(s) and s[1][0] >= max(x[0] for x in s) - 1 and agree(s), 90)
        ok(dt is not None, f"restarted validator rejoined: {dt and round(dt, 1)} s")

        print("\n=== D. rolling restart of all four ===", flush=True)
        h0 = maxh(heights())
        for i in range(N):
            kill(i, signal.SIGTERM)
            time.sleep(4)
            start(i)
            time.sleep(6)
        dt, st = wait_until(lambda s: all(s) and min(x[0] for x in s) >= h0 + 5 and agree(s), 120)
        ok(dt is not None, f"network finalizing after rolling restart: heights {[x and x[0] for x in st]}")

        print("\n=== E. agreement and accountability ===", flush=True)
        ds, sl = logs_grep("DOUBLE-SIGN|LEADER EQUIVOCATION"), logs_grep("SLASHED|JAILED")
        ok(ds == 0, f"no double-sign or leader equivocation reported ({ds})")
        ok(sl == 0, f"no validator slashed or jailed ({sl})")
        for i in range(N):
            kill(i, signal.SIGTERM)
        same, n = chains_are_prefixes()
        ok(same and n > 0, f"stored chains are byte-identical prefixes of each other ({n} bytes compared)")
    finally:
        for i in list(procs):
            kill(i)
        fw_teardown()
    print("\nNET FAULTS:", "ALL PASS" if not fails else f"{len(fails)} FAILED")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
