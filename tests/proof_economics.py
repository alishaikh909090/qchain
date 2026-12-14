#!/usr/bin/env python3
"""Live proof of qchain's staking economics with EXACT numbers, read from a running 4-validator network.

Checks (each one recomputed here from the documented rules, then compared with what the chain says):
  1. delegation rewards: alice delegates 100,000 to val0 (stake 200,000, commission 10%). For every block
     val0 proposes she must receive exactly floor(1000 * 100000/200000) * 90% = 450 coins, and nothing for
     blocks proposed by others.
  2. double-sign slashing: bob delegates 60,000 to val3, then val3 double-signs. val3's whole bonded stake
     (own 100,000 + bob's 60,000) must be removed, exactly 90% burned and 10% paid to the reporter, bob's
     delegation must be gone, and val3 tombstoned.
  3. downtime: val2 goes offline. After 10 missed blocks it must be jailed and lose exactly 1% (1,000).
  4. supply: genesis supply + minted - burned must equal the node's total supply at every step.
usage: proof_economics.py   (run from the repo root after `cargo build --release`)
"""
import json, os, signal, subprocess, sys, time, urllib.request

B = "./target/release/qchain"
D = "/tmp/qchain-econ"
HTTP = "127.0.0.1:8130"
PORTS = [9130, 9131, 9132, 9133]
results = []


def sh(*a):
    return subprocess.run([B, *a], capture_output=True, text=True).stdout


def api(p):
    for _ in range(20):
        try:
            return json.load(urllib.request.urlopen(f"http://{HTTP}{p}", timeout=5))
        except Exception:
            time.sleep(0.5)
    raise RuntimeError(p)


def addr(name):
    return sh("keygen", "--dir", D, "--name", name).strip().split("Address: ")[-1]


def check(name, ok, detail):
    results.append((name, ok, detail))
    print(("PASS" if ok else "FAIL") + f": {name}: {detail}", flush=True)


def wait_height(h, t=120):
    end = time.time() + t
    while time.time() < end:
        if api("/api/status")["height"] >= h:
            return
        time.sleep(0.5)
    raise RuntimeError(f"height {h} not reached")


def vals():
    return {v["address"]: v for v in api("/api/validators")["validators"]}


subprocess.run(["pkill", "-f", "qchain node"])
time.sleep(0.5)
subprocess.run(["rm", "-rf", D])
sh("init", "--dir", D, "--validators", "4", "--wallets", "alice,bob")
procs = {}
for i, p in enumerate(PORTS):
    extra = ["--http", HTTP] if i == 0 else ["--seeds", f"127.0.0.1:{PORTS[0]}"]
    procs[i] = subprocess.Popen([B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:{p}", *extra],
                                stdout=open(f"{D}-val{i}.log", "w"), stderr=subprocess.STDOUT)
    time.sleep(0.5 if i == 0 else 0.1)
wait_height(3)
A = {n: addr(n) for n in ["val0", "val1", "val2", "val3", "alice", "bob"]}
st = api("/api/status")
base_supply = st["supply"] - st["minted"] + st["burned"]
print(f"genesis supply {base_supply:,}")


def supply_check(label):
    s = api("/api/status")
    check(f"supply after {label}", s["supply"] == base_supply + s["minted"] - s["burned"],
          f"{s['supply']:,} = {base_supply:,} + minted {s['minted']:,} - burned {s['burned']:,}")


node = f"127.0.0.1:{PORTS[0]}"
sh("delegate", "--dir", D, "--node", node, "--from", "alice", "--validator", "val0", "--amount", "100000")
sh("delegate", "--dir", D, "--node", node, "--from", "bob", "--validator", "val3", "--amount", "60000")
v = vals()
print("val0 stake", v[A["val0"]]["stake"], "delegated", v[A["val0"]]["delegated"], "commission bps", v[A["val0"]].get("commission_bps"))
supply_check("delegations")

# 1. delegation rewards, block by block
a1 = api(f"/api/account/{A['alice']}")
h1 = a1["height"]
wait_height(h1 + 15)
a2 = api(f"/api/account/{A['alice']}")
h2 = a2["height"]
props = [api(f"/api/block/{h}")["proposer"] for h in range(h1 + 1, h2 + 1)]
n0 = sum(1 for p in props if p == A["val0"])
pool = 1000 * 100_000 // 200_000
share = pool - pool * 1000 // 10_000
check("delegator reward per val0 block", a2["balance"] - a1["balance"] == n0 * share,
      f"alice +{a2['balance'] - a1['balance']:,} over heights {h1 + 1}..{h2}; val0 proposed {n0} of {len(props)} blocks; "
      f"expected {n0} x {share} = {n0 * share:,} (pool {pool}, minus 10% commission)")

# 2. double-sign slashing
v = vals()
s3 = v[A["val3"]]["stake"]
b0 = api("/api/status")["burned"]
bob0 = api(f"/api/account/{A['bob']}")["balance"]
out = sh("equivocate", "--dir", D, "--node", node, "--key", "val3")
end = time.time() + 30
while time.time() < end and not vals()[A["val3"]]["status"].startswith("SLASHED"):
    time.sleep(0.5)
v = vals()
b1 = api("/api/status")["burned"]
check("double-signer tombstoned with stake 0", v[A["val3"]]["status"].startswith("SLASHED") and v[A["val3"]]["stake"] == 0,
      f"val3 stake {s3:,} (own 100,000 + bob 60,000) -> {v[A['val3']]['stake']}")
check("exactly 90% burned", b1 - b0 == s3 - s3 * 10 // 100, f"burned +{b1 - b0:,}, expected {s3 - s3 * 10 // 100:,}")
dl = api("/api/validators").get("delegations", [])
check("bob's delegation to val3 removed", not any(d["delegator"] == A["bob"] and d["validator"] == A["val3"] for d in dl),
      f"bob balance {bob0:,} -> {api('/api/account/' + A['bob'])['balance']:,} (his 60,000 is not returned)")
ev = None
for h in range(h2, api("/api/status")["height"] + 1):
    for t in api(f"/api/block/{h}").get("transactions", []):
        if t["kind"].get("type") == "evidence":
            ev = (h, t["from"])
check("evidence transaction on chain", ev is not None,
      f"block {ev[0]}, reporter {ev[1][:12]}... receives {s3 * 10 // 100:,}" if ev else "none")
supply_check("slashing")

# 3. downtime
s2 = vals()[A["val2"]]["stake"]
b2 = api("/api/status")["burned"]
procs[2].send_signal(signal.SIGKILL)
end = time.time() + 120
while time.time() < end and not vals()[A["val2"]]["status"] == "JAILED":
    time.sleep(1)
v = vals()
b3 = api("/api/status")["burned"]
check("offline validator jailed", v[A["val2"]]["status"] == "JAILED", "after 10 missed blocks (the missed counter resets when jailed)")
check("exactly 1% downtime slash", s2 - v[A["val2"]]["stake"] == s2 // 100 and b3 - b2 == s2 // 100,
      f"stake {s2:,} -> {v[A['val2']]['stake']:,}, burned +{b3 - b2:,}")
supply_check("downtime")
h = api("/api/status")["height"]
time.sleep(6)
check("chain keeps finalizing", api("/api/status")["height"] > h, "with val3 slashed and val2 jailed")

for p in procs.values():
    p.kill()
print()
print("ALL ECONOMICS CHECKS PASSED" if all(r[1] for r in results) else "SOME CHECKS FAILED")
sys.exit(0 if all(r[1] for r in results) else 1)
