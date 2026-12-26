#!/usr/bin/env python3
"""What nodes do when more transactions wait than fit (src/pool.rs), on a live network of four validators that keep 400 each.

  A. Two validators are off, so no block comes and the pools fill with payments that pay just enough. One more of those is turned away and told
     what it has to pay; one that pays more gets in, on both nodes, and one that pays least goes for it.
  B. A payment that waits can be replaced with a better paid one, not with one that pays the same.
  C. A third validator comes: the better paid ones are in the first block with payments, before 400 that came earlier. Everybody agrees.
  D. The faucet pays the price of the moment, and with nothing waiting the price is the lowest again.
usage: python3 tests/fees.py     (two minutes; B=<binary>, QCHAIN_NEW_CHAIN_PROTOCOL=5 for the draft)"""
import json, os, re, subprocess, time, urllib.error, urllib.request
import livenet
from livenet import Net, Q, finish, ok, run, P
if "QCHAIN_NEW_CHAIN_PROTOCOL" in os.environ:
    livenet.env["QCHAIN_NEW_CHAIN_PROTOCOL"] = os.environ["QCHAIN_NEW_CHAIN_PROTOCOL"]
livenet.env |= {"QCHAIN_MEMPOOL": "400", "QCHAIN_IDLE_BLOCK_MS": "4000"}
N = 10  # senders, 64 payments each: more than there is room for
n = Net("fees", ",".join(["alice", "bob", "carol", "faucet"] + [f"w{i + 1}" for i in range(N)]))


def pay(frm, to, amount, fee=None):
    "qchain send, which waits for the block: what it says first"
    a = [Q, "send", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", frm, "--to", to, "--amount", str(amount)] + (["--fee", str(fee)] if fee else [])
    p = subprocess.Popen(a, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=livenet.env)
    livenet.running.add(p)
    return p.stdout.readline().strip()


for i in (0, 1):
    n.start(i, *(["--faucet", "faucet"] if i == 0 else []))
assert n.wait("both nodes", lambda: all((n.api(i, "status") or {}).get("peers", 0) >= 1 for i in (0, 1)))
s = n.api(0, "status")
coin, low = s["coin"], s["min_fee"]
show = lambda units: str(units / coin).removesuffix(".0")
ok(s["price"] == 1000 and s["mempool"] == 0, "nothing waits: the price is the lowest fee")

print("\n=== A. more than there is room for ===", flush=True)
load = subprocess.Popen([Q, "bench", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--prefix", "w", "--senders", str(N), "--per-sender", "64", "--conns", "10"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=livenet.env)
livenet.running.add(load)
ok(n.wait("full pools", lambda: all(n.api(i, "status")["mempool"] == 400 for i in (0, 1)), 40), "both nodes keep 400")
time.sleep(1.5)
s = n.api(0, "status")
ok(s["price"] == 1100 and n.api(0, "account/" + "11" * 32)["price"] == 1100, f"the price is a tenth more: {s['price']}")
r = pay("alice", "bob", 5)
need = {1: 2, 1_000_000: 100_100}[coin]
ok("mempool full" in r and f"needs a fee of {show(need)} now" in r, f"just enough is not enough now: {r}")
r = pay("alice", "bob", 5, show(2 * low))
early = set(re.findall(r" propose (\w+)", n.log(0) + n.log(1)))  # a leader has made its block already and waits for votes: what comes now cannot be in it
ok("accepted" in r, f"twice the lowest fee: {r}")
gone = re.findall(r"tx (\w+) goes for (\w+), which pays more", n.log(0))
ok(len(gone) == 1 and n.api(0, "status")["mempool"] == 400, f"one of the others went for it: {gone}")
first = gone[0][1] if gone else "?"
ok(n.wait("the other node has it", lambda: f"goes for {first}" in n.log(1), 10), "the other node did the same")

print("\n=== B. another one in its place ===", flush=True)
r = pay("alice", "bob", 6, show(2 * low))
ok("already pending" in r and f"needs a fee of {show({1: 3, 1_000_000: 220_000}[coin])}" in r, f"the same fee: {r}")
r = pay("alice", "carol", 7, show(4 * low))
ok("accepted" in r, f"twice as much: {r}")
second = re.findall(r"goes for (\w+), which pays more", n.log(0))[-1]
ok(f"tx {first} goes for {second}" in n.log(0) and n.wait("the other node", lambda: f"tx {first} goes for {second}" in n.log(1), 10), "it is there instead, on both nodes")
r = pay("carol", "alice", 1, show(3 * low))
ok("accepted" in r, f"somebody else, three times the lowest: {r}")

print("\n=== D. the faucet ===", flush=True)
q = urllib.request.Request(f"http://127.0.0.1:{P + 100}/api/faucet", data=json.dumps({"address": "ab" * 32}).encode(), headers={"Content-Type": "application/json"})
f = json.load(urllib.request.urlopen(q))
x = n.api(0, "tx/" + f["tx"])
ok(x["fee"] == {1: 2, 1_000_000: 110_000}[coin], f"it pays {x['fee']} units, a tenth more than the lowest or the next whole coin")

print("\n=== C. blocks again ===", flush=True)
n.start(2)
ok(n.wait("a block", lambda: n.h(0) >= 1, 60), "a third validator: blocks")
b = []
def filled():
    global b
    b = [x for x in (n.api(0, f"block/{h}") for h in range(1, n.h(0) + 1)) if x and x["txs"] and x["hash"][:12] not in early]
    return bool(b)
ok(n.wait("a block with payments", filled, 60), "a block with payments that was made after that")
n.wait("two more", lambda: n.h(0) >= b[0]["height"] + 2, 60); filled()
at = {t["id"][:len(second)]: (k, i) for k, x in enumerate(b) for i, t in enumerate(x["transactions"])}
print("  payments in the blocks:", [x["txs"] for x in b], "fees of the first:", [t["fee"] for t in b[0]["transactions"][:5]])
ok(at.get(second) == (0, 0) and first not in at, "alice's second one is the very first payment, and her first one is in no block")
fees = [[t["fee"] for t in x["transactions"]] for x in b]
ok(all(f == sorted(f, reverse=True) for f in fees) and sorted(sum(fees, []))[-3:] == sorted([x["fee"], 3 * low, 4 * low]), "in every block the better paid ones come first")
load.kill(); load.wait(); livenet.running.discard(load)  # it waits for all of its own, and some had to go
# two empty blocks in a row: nobody has one that could go in. Each node chose for itself which ones had to go, so they need not have the same ones left
empty = lambda: all(n.api(0, f"block/{h}")["txs"] == 0 for h in (n.h(0), n.h(0) - 1))
ok(n.wait("the rest", empty, 60) and all(n.api(i, "status")["mempool"] <= 64 * N - 400 for i in (0, 1, 2)), "the others follow")
h = n.h(0); time.sleep(12)
left = n.api(0, "status")
ok(left["mempool"] == 0 or n.h(0) - h <= 4, f"{left['mempool']} wait for one that had to go, and make no blocks: {n.h(0) - h} empty ones in 12 s")
ok(left["price"] == 1000, "the price is the lowest again")
n.start(3)
ok(n.wait("the fourth", lambda: n.h(3) >= n.h(0) > 0, 60), "the fourth node catches up")
h = min(n.h(i) for i in range(4))
ok(len({n.api(i, f"block/{h}")["hash"] for i in range(4)}) == 1, f"the same block {h} on all four")
ids = [t["id"] for k in range(1, h + 1) for t in n.api(0, f"block/{k}")["transactions"]]
ok(len(ids) == len(set(ids)) >= 400, f"{len(ids)} payments, each once")
n.end()
finish("FEES")
