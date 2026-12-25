#!/usr/bin/env python3
"""The draft of protocol 5 on a live network of four validators with unequal stakes, checked against a second implementation of its rules, written here
from docs/PROTOCOL_SPEC.md §17 and not from the Rust code:
  - who leads round 0 of each block (§17.8), from the stakes alone;
  - how many new coins there are (§17.4), from the blocks' times alone, and that all coins add up;
  - that a transaction below the lowest fee is refused (§17.2), and what the API says about the coin (§17.1);
  - the deposits for what contracts store (§17.9): whose, how much, and what comes back;
  - that a stop of the network is paid for one minute at most is a unit test (src/protocol5_tests.rs): it would take too long here.
usage: python3 tests/protocol5_live.py      (ports 9660 to 9663 and 8660; about two minutes)"""
import json, os, shutil, subprocess, sys, tempfile, time, urllib.request
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
B = os.environ.get("B", ROOT + "/target/release/qchain")
COIN, PER_MS, MAX_MS = 1_000_000, 30_000, 60_000
D = tempfile.mkdtemp(prefix="qchain-p5-")
bad = 0

def api(p): return json.load(urllib.request.urlopen("http://127.0.0.1:8660/api/" + p, timeout=10))
def cli(*a): return subprocess.run([B, a[0], "--dir", D, *a[1:]], capture_output=True, text=True).stdout
def check(what, ok, more=""):
    global bad
    bad += not ok
    print(f"  {'PASS' if ok else 'FAIL'}: {what}{' (' + more + ')' if more else ''}")

def next_leader(stakes, credit):
    """§17.8. stakes: {address: units}, all active; credit: {address: units so far}, changed in place."""
    total, who = sum(stakes.values()), sorted(stakes)
    for a in list(credit):
        if a not in stakes: del credit[a]
    for a in who: credit.setdefault(a, -(total + total // 8))
    spread = max(credit.values()) - min(credit.values())
    ratio = (spread + 2 * total - 1) // (2 * total)
    if ratio > 1:
        for a in who: credit[a] = abs(credit[a]) // ratio * (1 if credit[a] >= 0 else -1)  # towards zero
    middle = sum(credit.values()) // len(who)  # downwards
    for a in who: credit[a] += stakes[a] - middle
    lead = min(who, key=lambda a: (-credit[a], a))
    credit[lead] -= total
    return lead

nodes = []
try:
    print(cli("init", "--plaintext", "--protocol", "5", "--validators", "4", "--wallets", "alice,bob").splitlines()[0])
    env = {**os.environ, "QCHAIN_IDLE_BLOCK_MS": "1500"}
    for i in range(4):
        more = ["--http", "127.0.0.1:8660"] if i == 0 else ["--seeds", "127.0.0.1:9660"]
        nodes.append(subprocess.Popen([B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:966{i}", *more], stdout=open(f"{D}/log{i}", "w"), stderr=subprocess.STDOUT, env=env))
    time.sleep(6)
    N = ("--node", "127.0.0.1:9660")
    st = api("status")
    check("the API says what a coin is", (st["coin"], st["decimals"], st["min_fee"], st["gas_per_unit"]) == (COIN, 6, 100_000, 1))
    out = cli("send", *N, "--from", "alice", "--to", "bob", "--amount", "1.000001", "--fee", "0.099999")
    check("a fee below 0.1 is refused", "accepted" not in out, out.strip()[:90])
    out = cli("send", *N, "--from", "alice", "--to", "bob", "--amount", "1.0000001")
    check("seven decimals are refused", "accepted" not in out)
    # unequal stakes, so that the order of the leaders says something
    vals = sorted(v["address"] for v in api("validators")["validators"])
    cli("delegate", *N, "--from", "alice", "--validator", vals[0], "--amount", "250000.5")
    cli("delegate", *N, "--from", "bob", "--validator", vals[2], "--amount", "77777.777777")
    cli("send", *N, "--from", "alice", "--to", "bob", "--amount", "1.000001")
    time.sleep(50)
    st = api("status")
    tip = st["height"]
    blocks = [api(f"block/{h}") for h in range(1, tip + 1)]
    st = api("status") if api("status")["height"] == tip else None  # may have moved on: ask until both fit
    while st is None or st["height"] != tip:
        st = api("status"); tip = st["height"]
        while len(blocks) < tip: blocks.append(api(f"block/{len(blocks) + 1}"))
        if api("status")["height"] != tip: st = None
    # stakes as they were before each block: 100,000 coins each, and the delegations from the block they are in on
    stakes = {v: 100_000 * COIN for v in vals}
    credit, wrong, led = {}, [], {v: 0 for v in vals}
    for b in blocks:
        want = next_leader(dict(stakes), credit)
        led[want] += 1
        if b["round"] == 0 and b["proposer"] != want: wrong.append(b["height"])
        for t in b["transactions"]:
            if t["kind"]["type"] == "delegate": stakes[t["kind"]["to"]] += t["kind"]["amount"]
    first = sum(b["round"] == 0 for b in blocks)
    check("every leader is the one the stakes say", not wrong and first > 0.9 * len(blocks), f"{first} of {len(blocks)} blocks in round 0, wrong at {wrong[:5]}")
    print("   turns:", ", ".join(f"{led[v]} for {stakes[v] / COIN:,.6g}" for v in vals))
    times = [b["time"] for b in blocks]
    paid = sum(min(b - a, MAX_MS) for a, b in zip(times[:-1], times[1:-1])) * PER_MS
    check("the new coins are for the time between the blocks", st["minted"] == paid, f"{st['minted'] / COIN:,.3f} coins for {(times[-2] - times[0]) / 1000:.1f} s")
    check("all coins add up", st["supply"] == (4 * 100_000 + 2 * 1_000_000) * COIN + st["minted"] - st["burned"])
    BOB = [t["kind"]["to"] for b in blocks for t in b["transactions"] if t["kind"]["type"] == "transfer"][0]
    got = api("account/" + BOB)
    check("bob has every millionth", got["balance"] == 1_000_000 * COIN - 77_777_777_777 - 100_000 + 1_000_001, str(got["balance"]))
    # storage: bob makes a counter and counts, then alice does
    had = api("account/" + BOB)["balance"]
    cli("deploy", *N, "--from", "bob", "--wasm", f"{ROOT}/contracts/build/counter.wasm", "--gas", "2000000", "--name", "count")
    c = open(f"{D}/contracts/count").read().strip()
    cli("call", *N, "--from", "bob", "--contract", c, "--method", "increment", "--gas", "1000000")
    cli("call", *N, "--from", "alice", "--contract", c, "--method", "increment", "--gas", "1000000")
    time.sleep(3)
    s, st = api("contract/" + c), api("status")
    each = [(64 + (len(e["key"]) + len(e["value"])) // 2) * 1000 for e in s["storage"]]
    now = api("account/" + BOB)["balance"]
    check("bob's deposit is 1,000 millionths for each byte and 64 more", len(each) > 0 and st["deposits"] == s["deposit"] == sum(each) == had - now - 3_000_000, f"{sum(each)} for {len(each)} entries")
    check("it stays his when alice changes the value", {e["deposit_of"] for e in s["storage"]} == {BOB})
    check("all coins add up with it", st["supply"] == (4 * 100_000 + 2 * 1_000_000) * COIN + st["minted"] - st["burned"])
    logs = "".join(open(f"{D}/log{i}").read() for i in range(4))
    check("nobody refused a block", "REJECT block" not in logs and "BadStateRoot" not in logs)
finally:
    for n in nodes: n.kill()
    for n in nodes: n.wait()
    shutil.rmtree(D)
print("PROTOCOL 5 LIVE: " + ("ALL PASS" if not bad else "FAILED"))
sys.exit(bad > 0)
