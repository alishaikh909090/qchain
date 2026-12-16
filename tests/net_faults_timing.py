#!/usr/bin/env python3
"""Per-height timing under faults (Phase 1 review, item 6). Same harness as tests/net_faults.py.

Why: net_faults.py checks B and C count blocks in a fixed window while one validator is unreachable.
The round-0 leader of each height is drawn pseudo-randomly from the previous block's hash
(`pick_proposer`), so how many heights in a window have the missing validator as leader is random
(about 1 in 4, binomial). A block count in a fixed window is then random too, and the window check
fails some runs although nothing is wrong. Those checks stay in net_faults.py unchanged.

What this checks instead, per height, from protocol constants (block time 1 s, round-0 propose timeout
3 s; consensus.rs `timeout_ms`), with one validator missing:
  1. a height finalized in round 0 takes at most block time + SLACK;
  2. a height finalized in round 1 (its round-0 leader was the missing validator) takes at most
     propose timeout + block time + SLACK;
  3. NO height needs round 2 or later: with one validator missing, the round-1 leader is the next
     validator in the set (pick_proposer: start + round), which is reachable. This is stricter than
     anything net_faults.py checks.
  4. the whole window takes at most the sum of the per-height bounds for the rounds it actually used.
Heights are timed when node 0 first reports them (polled every POLL seconds); rounds come from node
0's FINAL log lines.

Usage: sudo python3 tests/net_faults_timing.py   (WINDOW_SECS=120 by default)
"""
import os, re, signal, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import net_faults as nf  # noqa: E402

WINDOW = int(os.environ.get("WINDOW_SECS", "120"))
POLL = 0.2
BLOCK_TIME = 1.0
PROPOSE_TIMEOUT_R0 = 3.0
SLACK = float(os.environ.get("SLACK_SECS", "1.5"))


def h0():
    s = nf.status(0)
    return s and s[0]


def record(secs):
    """(height, first time node 0 reported it) for every height seen in `secs` seconds."""
    seen = []
    last = h0()
    end = time.time() + secs
    while time.time() < end:
        h = h0()
        if h and last and h > last:
            t = time.time()
            for x in range(last + 1, h + 1):
                seen.append((x, t))
            last = h
        elif h and not last:
            last = h
        time.sleep(POLL)
    return seen


def rounds_from_log():
    r = {}
    with open(f"{nf.node_dir(0)}/log.txt", errors="replace") as f:
        for line in f:
            m = re.search(r"FINAL #(\d+) .* round=(\d+)", line)
            if m:
                r[int(m.group(1))] = int(m.group(2))
    return r


def judge(name, seen):
    rounds = rounds_from_log()
    rows = []
    for (ha, ta), (hb, tb) in zip(seen, seen[1:]):
        if hb != ha + 1:
            continue
        rows.append((hb, tb - ta, rounds.get(hb)))
    by_round = {}
    for _, dt, r in rows:
        by_round.setdefault(r, []).append(dt)
    worst = {r: max(v) for r, v in by_round.items()}
    print(f"  {len(rows)} heights timed; by round: "
          + ", ".join(f"round {r}: {len(v)} (max {max(v):.2f} s, mean {sum(v)/len(v):.2f} s)"
                      for r, v in sorted(by_round.items(), key=lambda x: (x[0] is None, x[0]))))
    late = [(h, round(dt, 2), r) for h, dt, r in rows
            if r == 0 and dt > BLOCK_TIME + SLACK or r == 1 and dt > PROPOSE_TIMEOUT_R0 + BLOCK_TIME + SLACK]
    nf.ok(not late, f"{name}: every height within its bound (round 0 <= {BLOCK_TIME + SLACK:.1f} s, "
          f"round 1 <= {PROPOSE_TIMEOUT_R0 + BLOCK_TIME + SLACK:.1f} s); over: {late[:10]}")
    high = [(h, r) for h, _, r in rows if r is not None and r >= 2]
    nf.ok(not high, f"{name}: no height needed round 2 or later with one validator missing; got {high[:10]}")
    unknown = [h for h, _, r in rows if r is None]
    nf.ok(not unknown, f"{name}: round known for every height (FINAL lines); missing {unknown[:10]}")
    if rows:
        budget = sum(BLOCK_TIME + SLACK if r == 0 else PROPOSE_TIMEOUT_R0 + BLOCK_TIME + SLACK for _, _, r in rows if r in (0, 1))
        took = seen[-1][1] - seen[0][1]
        share = len(by_round.get(1, [])) / len(rows)
        nf.ok(took <= budget, f"{name}: window took {took:.1f} s, within the {budget:.1f} s the rounds it used allow; "
              f"heights needing round 1: {share:.0%} (expected about 25% with 1 of 4 missing)")
    return rows


def main():
    nf.need_root()
    nf.users()
    binary = os.environ.get("QCHAIN_BIN")
    import shutil, subprocess
    if not binary:
        subprocess.run(["cargo", "build", "--release", "-q"], cwd=nf.ROOT, check=True)
    for i in range(nf.N):
        nf.sh("pkill", "-f", f"{nf.IP[i]}:{nf.PORT}", check=False)
    shutil.rmtree(nf.W, ignore_errors=True)
    os.makedirs(nf.W)
    shutil.copy(binary or f"{nf.ROOT}/target/release/qchain", f"{nf.W}/qchain")
    os.chmod(nf.W, 0o755)
    nf.sh(f"{nf.W}/qchain", "init", "--plaintext", "--dir", f"{nf.W}/gen", "--validators", str(nf.N), "--wallets", "alice")
    for i in range(nf.N):
        os.makedirs(f"{nf.node_dir(i)}/keys")
        shutil.copy(f"{nf.W}/gen/genesis.bin", nf.node_dir(i))
        shutil.copy(f"{nf.W}/gen/keys/val{i}.seed", f"{nf.node_dir(i)}/keys/")
        nf.sh("chown", "-R", f"{nf.USERS[i]}:{nf.USERS[i]}", nf.node_dir(i))
    nf.fw_setup()
    try:
        for i in range(nf.N):
            nf.start(i)
        dt, st = nf.wait_until(lambda s: all(s) and min(x[0] for x in s) >= 5, 60)
        nf.ok(dt is not None, f"network up: heights {[x and x[0] for x in st]}")

        print(f"\n=== baseline: all four, {WINDOW // 2} s ===", flush=True)
        rows = judge("baseline", record(WINDOW // 2))
        nf.ok(all(r == 0 for _, _, r in rows), "baseline: every height in round 0")

        print(f"\n=== B'. validator 3 isolated, {WINDOW} s ===", flush=True)
        nf.partition([{0, 1, 2}, {3}])
        time.sleep(5)  # the height in progress when the link broke is not counted
        judge("isolated", record(WINDOW))
        nf.heal()
        time.sleep(10)

        print(f"\n=== C'. validator 1 killed, {WINDOW} s ===", flush=True)
        nf.kill(1)
        time.sleep(5)
        judge("crashed", record(WINDOW))
        nf.start(1)
        dt, st = nf.wait_until(lambda s: all(s) and s[1][0] >= max(x[0] for x in s) - 1 and nf.agree(s), 90)
        nf.ok(dt is not None, f"restarted validator rejoined: {dt and round(dt, 1)} s")
    finally:
        for i in list(nf.procs):
            nf.kill(i, signal.SIGTERM)
        nf.fw_teardown()
    print("\nTIMING: " + ("ALL PASS" if not nf.fails else f"{len(nf.fails)} FAILED"))
    sys.exit(1 if nf.fails else 0)


if __name__ == "__main__":
    main()
