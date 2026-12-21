#!/usr/bin/env python3
"""Network-fault tests on a live 4-validator network (reproducible, Linux, needs root).

Each validator runs as its own Unix user on its own loopback address (127.0.1.1-4). iptables gives
every packet a node sends that node's address (SNAT by owner) and drops packets between chosen
addresses (INPUT), so a "partition" is real packet loss on established TCP connections, as on a
broken WAN link: nothing in qchain is told about it.

Scenarios (each prints PASS/FAIL with the numbers it saw):
  A. 2|2 split for SPLIT_SECS: no side finalizes (no fork), then heal: finality resumes, all agree.
  B. one validator isolated: the other three keep finalizing; after heal it catches up.
     Checked two ways, side by side: the original count (at least SPLIT/4 blocks in SPLIT/2 s), and a
     time-based criterion from the propose timeouts (B-time, see check_b_time below). B-time decides
     the exit status; the count is still printed, with PASS or FAIL, and listed at the end when it
     fails (NF_COUNT_GATING=1 makes it decide again).
  C. crash (kill -9) and restart of a validator while the network runs: it rejoins, nobody is
     slashed, no double-sign is reported. Also prints, without asserting, how each height after the
     kill was finalized (round and time), from validator 0's log.
  D. rolling restart of all four validators, one at a time.
  E. every node's stored chain is a prefix of every other's (byte-identical blocks).

Usage: sudo python3 tests/net_faults.py      (SPLIT_SECS=60 by default; env var to change)
"""
import os, re, shutil, signal, subprocess, sys, threading, time, hashlib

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


notes = []  # checks that are reported but do not decide the exit status


def report(c, what):
    """A check that is printed and summarized but does not fail the run (see check B)."""
    print(("  PASS (reported, not gating): " if c else "  FAIL (reported, not gating): ") + what, flush=True)
    if not c:
        notes.append(what)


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


STATUS_TIMEOUT = 5.0  # seconds; a status call to an unreachable node otherwise waits for TCP's own timeout
slow_status = []      # (node, seconds) of every status call that timed out


def status(i):
    try:
        r = subprocess.run([f"{W}/qchain", "status", "--dir", node_dir(0), "--node", f"{IP[i]}:{PORT}"],
                           capture_output=True, text=True, timeout=STATUS_TIMEOUT)
    except subprocess.TimeoutExpired:
        slow_status.append((i, STATUS_TIMEOUT))
        return None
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


class HeightClock:
    """Watches one node's log and records when each FINAL line (height, round) first appears.

    Reads the log file every 50 ms; it makes no network call, so it cannot be slowed by the node's
    connection handling. The node writes each line as it finalizes (line-buffered stdout)."""

    def __init__(self, i):
        self.path, self.seen, self.rounds, self.stop = f"{node_dir(i)}/log.txt", {}, {}, False
        self.f = open(self.path, errors="replace")
        self.f.seek(0, 2)
        self.t = threading.Thread(target=self.run, daemon=True)
        self.t.start()

    def run(self):
        buf = ""
        while not self.stop:
            chunk = self.f.read()
            now = time.time()
            if chunk:
                buf += chunk
                *lines, buf = buf.split("\n")
                for line in lines:
                    m = re.search(r"FINAL #(\d+) .* round=(\d+)", line)
                    if m and int(m.group(1)) not in self.seen:
                        self.seen[int(m.group(1))] = now
                        self.rounds[int(m.group(1))] = int(m.group(2))
            time.sleep(0.05)

    def end(self):
        self.stop = True
        self.t.join(10)


# Time-based criterion for scenario B. With one of four validators unreachable, a height whose round-0
# leader is reachable takes about one block time; one whose round-0 leader is the isolated validator
# waits for the round-0 propose timeout (3 s, consensus.rs) and is finished in round 1 by the next
# leader, who is reachable. So: every height in the window must be finished in round 0 or 1 (round 2
# would mean a reachable leader failed too), round-0 heights within ROUND0_MAX and round-1 heights within
# ROUND1_MAX. These are the same bounds as tests/net_faults_timing.py. They do not depend on which
# validator the pseudo-random leader schedule picks, which is what makes the count check flaky.
ROUND0_MAX, ROUND1_MAX = 2.5, 5.5


def check_b_time(clock, t_start, t_end, h_start, h_end):
    rounds = clock.rounds
    hs = sorted(h for h in clock.seen if h_start < h <= h_end)
    per = []  # (height, seconds since the previous height was first seen, round)
    for h in hs:
        if h - 1 in clock.seen:
            per.append((h, clock.seen[h] - clock.seen[h - 1], rounds.get(h)))
    r0 = [d for h, d, r in per if r == 0]
    r1 = [d for h, d, r in per if r == 1]
    rx = [h for h, d, r in per if r is None or r >= 2]
    slow0 = [(h, round(d, 2)) for h, d, r in per if r == 0 and d > ROUND0_MAX]
    slow1 = [(h, round(d, 2)) for h, d, r in per if r == 1 and d > ROUND1_MAX]
    gaps = [h for h in range(h_start + 1, h_end + 1) if h not in clock.seen]
    win = t_end - t_start
    covered = sum(d for h, d, r in per)
    in_win = sum(1 for h, t in clock.seen.items() if t_start < t <= t_end)
    print(f"    B-time: validator 0's log shows {in_win} heights finalized inside the count window "
          f"(the count check saw +{h_end - h_start} on validator 0)")
    print(f"    B-time: window {win:.1f} s, heights {h_start + 1}..{h_end} on validator 0: {len(r0)} in round 0 "
          f"(max {max(r0, default=0):.2f} s), {len(r1)} in round 1 (max {max(r1, default=0):.2f} s), "
          f"{len(rx)} other; heights account for {covered:.1f} s")
    if per:
        print("    B-time per height: " + " ".join(f"#{h}:{d:.2f}s/r{r}" for h, d, r in per))
    ok(not rx and not slow0 and not slow1 and not gaps and len(per) >= 3,
       f"B-time: every height while one validator was isolated finished in round 0 within {ROUND0_MAX} s "
       f"or in round 1 within {ROUND1_MAX} s ({len(per)} heights; slow {slow0 + slow1}; "
       f"round >= 2 or unknown {rx}; unseen {gaps})")


def following_live(i, n=3):
    """True once node i has finalized at least n heights after its last "synced N blocks" line.

    A node that has just caught up by sync starts the next height late: as the round-0 leader its
    proposal can then arrive after the others' 3 s propose timeout (seen in check C, AUDIT_PREP O23).
    This only decides when scenario C starts; it changes nothing that C asserts."""
    with open(f"{node_dir(i)}/log.txt", errors="replace") as f:
        lines = f.read().splitlines()
    last_sync = max((k for k, line in enumerate(lines) if re.search(r"\bsynced \d+ blocks", line)), default=-1)
    return sum(1 for line in lines[last_sync + 1:] if re.search(r"FINAL #\d+ ", line)) >= n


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
        clock = HeightClock(0)
        partition([{0, 1, 2}, {3}])
        time.sleep(3)
        t0 = time.time()
        st0 = heights()
        t1 = time.time()
        time.sleep(SPLIT // 2)
        t2 = time.time()
        st1 = heights()
        t3 = time.time()
        # the clock reads the log every 50 ms: let it see the last height the status read reported
        # before stopping it, or B-time would call that height unseen (a race in this test, seen once)
        t_seen = time.time()
        while st1[0] and st1[0][0] not in clock.seen and time.time() - t_seen < 3:
            time.sleep(0.05)
        clock.end()
        # a status read that took seconds measures a different window than intended: say so
        valid = (t1 - t0) < 2 and (t3 - t2) < 2 and all(st0[i] and st1[i] for i in range(3))
        if not valid:
            ok(False, f"check B measurement valid: status reads took {t1 - t0:.1f} s and {t3 - t2:.1f} s "
                      f"(must be under 2 s), results {[x and x[0] for x in st0]} -> {[x and x[0] for x in st1]}")
        maj = min(st1[i][0] - st0[i][0] for i in range(3)) if valid else -1
        # The original count check, unchanged in what it measures and prints. Since v0.21.3 it is
        # reported but does not decide the exit status: B-time below does. The count depends on how
        # often the pseudo-random schedule picks the isolated validator as round-0 leader (each such
        # height costs the 3 s propose timeout), so it fails in about a third of correct runs
        # (docs/BENCHMARKS.md, AUDIT_PREP O23). Set NF_COUNT_GATING=1 to make it decide again.
        (ok if os.environ.get("NF_COUNT_GATING") == "1" else report)(
            maj >= SPLIT // 4, f"the other three kept finalizing: +{maj} blocks in {SPLIT // 2} s")
        print(f"    (count window as measured: st0 read in {t1 - t0:.2f} s, st1 in {t3 - t2:.2f} s, "
              f"{t2 - t1:.1f} s between them; per node {[st1[i][0] - st0[i][0] for i in range(3)]})")
        check_b_time(clock, (t0 + t1) / 2, (t2 + t3) / 2, st0[0][0], st1[0][0])
        ok(st0[3] is not None and st1[3] is not None and st1[3][0] <= st0[3][0] + 1,
           f"isolated node stopped at {st1[3] and st1[3][0]} (was {st0[3] and st0[3][0]})")
        heal()
        dt, st = wait_until(lambda s: all(s) and s[3][0] >= max(x[0] for x in s[:3]) - 1 and agree(s), 120)
        ok(dt is not None, f"isolated node caught up after heal: {dt and round(dt, 1)} s")

        print("\n=== C. crash (kill -9) and restart of validator 1 ===", flush=True)
        # Precondition (not an assertion about C): validator 3, isolated in B, must be following
        # consensus live again, not still catching up by sync. Before v0.21.3 C started as soon as
        # validator 3 was within one height; C failed in 8 of 40 runs, and in both round-2 cases that were
        # traced validator 3 was still syncing (O23).
        t_wait = time.time()
        while not following_live(3) and time.time() - t_wait < 60:
            time.sleep(0.5)
        live = following_live(3)
        ok(live, f"C precondition: validator 3 finalized 3 heights after its last sync "
                 f"({time.time() - t_wait:.1f} s wait)")
        clock = HeightClock(0)
        t_kill = time.time()
        kill(1)
        st0 = heights()
        time.sleep(15)
        st1 = heights()
        ok(st1[1] is None and min(st1[i][0] - st0[i][0] for i in (0, 2, 3)) >= 5,
           f"three validators keep finalizing while one is down: {[x and x[:3:2] for x in st0]} -> "
           f"{[x and x[:3:2] for x in st1]} (height, round)")
        # diagnostic only (no assertion): how each height in that window was finalized
        per = [(h, clock.seen[h] - clock.seen[h - 1], clock.rounds.get(h)) for h in sorted(clock.seen)
               if h - 1 in clock.seen and clock.seen[h] <= time.time()]
        print("    C per height: " + " ".join(f"#{h}:{d:.2f}s/r{r}" for h, d, r in per), flush=True)
        start(1)
        dt, st = wait_until(lambda s: all(s) and s[1][0] >= max(x[0] for x in s) - 1 and agree(s), 90)
        ok(dt is not None, f"restarted validator rejoined: {dt and round(dt, 1)} s")
        clock.end()
        print("    C timeline (s after the kill, height/round): " + " ".join(
            f"{clock.seen[h] - t_kill:.1f}:#{h}/r{clock.rounds.get(h)}" for h in sorted(clock.seen)), flush=True)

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
    if slow_status:
        print(f"status calls that timed out after {STATUS_TIMEOUT} s: {len(slow_status)} "
              f"(nodes {sorted(set(i for i, _ in slow_status))})")
    for n in notes:
        print(f"REPORTED, NOT GATING: FAIL: {n}")
    print("\nNET FAULTS:", "ALL PASS" if not fails else f"{len(fails)} FAILED",
          f"({len(notes)} reported-only check(s) failed)" if notes else "")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
