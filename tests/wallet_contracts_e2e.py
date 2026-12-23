#!/usr/bin/env python3
"""Browser test of the wallet's Contracts tab against a live 4-node network (protocol 3).

Creates a wallet in headless Chrome, takes faucet coins, deploys contracts/build/counter.wasm as
upgradeable, calls it, upgrades it to counter_v2.wasm from the wallet, calls the new `add`, hands
the admin role to another address, and gives up the admin role of a second contract. Every step
is checked against the node's own API (/api/contract, /api/view), not the wallet's messages.

Usage: python3 tests/wallet_contracts_e2e.py   (needs: cargo, python playwright, google-chrome)
"""
import json, os, subprocess, sys, time, urllib.request, shutil, signal

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
B = os.path.join(ROOT, "target/release/qchain")
# one block a second even when idle, as this test was written for (v0.20 default: 30 s idle)
os.environ.setdefault("QCHAIN_IDLE_BLOCK_MS", "1000")
D = os.path.join(ROOT, "net-wallet-e2e")
W = os.path.join(ROOT, "contracts/build")
API = "http://127.0.0.1:8090"
fails = []


def ok(c, what):
    print(("  PASS: " if c else "  FAIL: ") + what)
    if not c:
        fails.append(what)


def get(path):
    with urllib.request.urlopen(API + path, timeout=5) as r:
        return json.loads(r.read())


def view(contract, method):
    req = urllib.request.Request(API + "/api/view", data=json.dumps(
        {"contract": contract, "method": method, "input": ""}).encode(),
        headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read())


def wait(cond, secs=30):
    for _ in range(secs * 2):
        try:
            if cond():
                return True
        except Exception:
            pass
        time.sleep(0.5)
    return False


def until(pg, js, secs):
    """Playwright's wait_for_function needs eval, which the page's own rules (CSP) forbid."""
    end = time.time() + secs
    while not pg.evaluate(js):
        if time.time() > end:
            raise TimeoutError(js)
        pg.wait_for_timeout(100)


subprocess.run(["cargo", "build", "--release", "-q"], cwd=ROOT, check=True)
shutil.rmtree(D, ignore_errors=True)
subprocess.run([B, "init", "--plaintext", "--dir", D, "--validators", "4", "--wallets", "faucet"],
               check=True, stdout=subprocess.DEVNULL)
other = os.urandom(32).hex()  # any address can be made admin
procs = [subprocess.Popen([B, "node", "--dir", D, "--key", "val0", "--listen", "127.0.0.1:9200",
                           "--http", "127.0.0.1:8090", "--faucet", "faucet"],
                          stdout=open(os.path.join(D, "log0.txt"), "w"), stderr=subprocess.STDOUT)]
for i in (1, 2, 3):
    procs.append(subprocess.Popen([B, "node", "--dir", D, "--key", f"val{i}", "--listen", f"127.0.0.1:920{i}",
                                   "--seeds", "127.0.0.1:9200"],
                                  stdout=open(os.path.join(D, f"log{i}.txt"), "w"), stderr=subprocess.STDOUT))
try:
    ok(wait(lambda: get("/api/status")["height"] >= 2), "network finalizes blocks")

    from playwright.sync_api import sync_playwright
    with sync_playwright() as pw:
        br = pw.chromium.launch(executable_path="/usr/bin/google-chrome", args=["--no-sandbox"])
        pg = br.new_page()
        pg.on("dialog", lambda d: d.accept())
        errors = []
        pg.on("pageerror", lambda e: errors.append(str(e)))
        pg.goto(API + "/wallet")
        pg.click("#b-new")
        pg.check("#saved")
        pg.fill("#pw1", "correct horse battery 1")
        pg.fill("#pw2", "correct horse battery 1")
        pg.click("#b-create")
        pg.wait_for_selector("#v-main:not(.hide)", timeout=60000)
        me = pg.evaluate("keys.address")
        pg.click("#b-faucet")
        ok(wait(lambda: get(f"/api/account/{me}")["balance"] > 0), "faucet coins arrive in the browser wallet")
        pg.click("#tabs button[data-t=contract]")
        pg.evaluate("document.querySelectorAll('#t-contract details').forEach(d=>d.open=true)")

        def act(button, expect, secs=40, sign=True):
            """Press, look at what is to be signed, sign, wait for the answer."""
            pg.evaluate("(m=>{m.textContent='';m.className='msg'})(document.getElementById('m-act'))")
            pg.click(button)
            if sign:
                pg.wait_for_selector("#cf[open]", timeout=secs * 1000)
                pg.click("#cf-yes")
            until(pg, f"document.getElementById('m-act').textContent.includes({json.dumps(expect)})"
                      f"||document.getElementById('m-act').className.includes('bad')", secs)
            return pg.inner_text("#m-act")

        # 1. deploy an upgradeable counter
        pg.set_input_files("#c-wasm", os.path.join(W, "counter.wasm"))
        pg.check("#c-upg")
        pg.fill("#c-args", "")
        t = act("#b-deploy", "succeeded")
        print("   ", t)
        c1 = pg.input_value("#c-addr")
        info = get(f"/api/contract/{c1}")
        ok(info["admin"] == me, "deployed from the wallet with the wallet as admin")

        # 2. call it once
        pg.fill("#c-meth", "increment")
        t = act("#b-call", "succeeded")
        ok(view(c1, "count").get("ok"), "count readable after increment")
        before = view(c1, "count")

        # 3. upgrade to counter_v2 from the wallet
        pg.set_input_files("#u-wasm", os.path.join(W, "counter_v2.wasm"))
        t = act("#b-upgrade", "succeeded")
        print("   ", t)
        info = get(f"/api/contract/{c1}")
        ok(info.get("upgraded_at", 0) > 0, "upgrade recorded by the node (upgraded_at set)")
        ok(view(c1, "count").get("return") == before.get("return"), "storage kept across the upgrade")

        # 4. the new method exists
        pg.fill("#c-meth", "add")
        pg.fill("#c-args", "u64:5")
        t = act("#b-call", "succeeded")
        ok("succeeded" in t, "new method `add` from counter_v2 works: " + t[:80])

        # 5. hand the admin role to another address
        pg.fill("#c-args", "")
        pg.fill("#u-admin", other)
        act("#b-setadmin", "new admin")
        ok(wait(lambda: get(f"/api/contract/{c1}")["admin"] == other), "admin handed over to another address")

        # 6. the wallet now refuses to upgrade it (no longer admin)
        t = act("#b-upgrade", "only its admin", 10, sign=False)
        ok("only its admin" in t, "wallet refuses upgrade after hand-over")

        # 7. a second contract: give up the admin role for good
        pg.set_input_files("#c-wasm", os.path.join(W, "counter.wasm"))
        pg.check("#c-upg")
        act("#b-deploy", "succeeded")
        c2 = pg.input_value("#c-addr")
        ok(c2 != c1 and get(f"/api/contract/{c2}")["admin"] == me, "second contract deployed as admin")
        act("#b-dropadmin", "never change")
        gone = wait(lambda: get(f"/api/contract/{c2}")["admin"] is None)
        ok(gone, "admin given up: contract is immutable" + ("" if gone else " (wallet said: " + pg.inner_text("#m-act") + ")"))
        t = act("#b-upgrade", "immutable", 10, sign=False)
        ok("immutable" in t, "wallet says the contract is immutable")

        ok(not errors, "no JavaScript errors on the page" + (": " + "; ".join(errors) if errors else ""))
        br.close()

    h = get("/api/status")["height"]
    ok(wait(lambda: get("/api/status")["height"] > h + 2), "network still finalizing after all contract transactions")
finally:
    for p in procs:
        p.send_signal(signal.SIGTERM)
    for p in procs:
        p.wait(10)
    shutil.rmtree(D, ignore_errors=True)

print("\nWALLET CONTRACTS E2E:", "ALL PASS" if not fails else f"{len(fails)} FAILED")
sys.exit(1 if fails else 0)
