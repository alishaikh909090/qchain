#!/usr/bin/env python3
"""Backup and restore on live 4-validator networks (docs/STORAGE.md, "Backup and restore").

  A. A backup of a running validator under load: complete, executes from genesis, and the network does not notice.
  B. That validator's disk is lost while the chain cannot go on without it, after it signed for the height that is
     waiting. It comes back from the (older) backup: it signs nothing, also while the chain waits, until a block made after the
     restore is final; then it signs again. Nobody is slashed. Its blocks are the same as the others', byte for byte.
  C. The same loss with --sign-at-once instead: the validator signs another proposal for the height it had signed one for.
     If the others get to see it, its whole stake is burned. This shows that B tests something.
  D. An rpc node from a backup has the same indexes; a whole network goes back to a backup and runs on.
  E. Backups and restores killed at random moments: no half file has the name asked for, no half directory the name of a
     node, and the next try works.
  F. The old machine still runs with the same key: the restored node sees its signatures and signs nothing for as long as it
     runs; when it is off, the restored node takes over. Nobody is slashed.
  G. Older versions (binaries named in OLD, separated by spaces) do not start on a restored directory that must not sign; those that
     know of the wait (v0.24.0 and later) start and sign nothing.

usage: [OLD="<binary> ..."] python3 tests/backup.py [A B C D E F G]    needs: cargo build --release; exit 1 on a failure
"""
import json, os, random, re, shutil, signal, subprocess, sys, time

from livenet import P, Q, env, finish, ok, run, running, up


def stake(n, i, at=0):
    v = {x["address"]: x for x in n.api(at, "validators")["validators"]}[n.addr(i)]
    return v["stake"], v["status"]


def lose_disk(n):
    """val3 signs for a height that cannot become final (val0 and val1 are down), then its disk is lost."""
    old = f"{n.d}/older.qbak"
    n.addr(3)  # asked for now, while a node answers
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", old)
    assert c == 0, o
    top = n.h(0)
    n.wait("more blocks", lambda: n.h(3) >= top + 5)
    # until val3 is the leader of the height that has to wait: then it has signed a proposal val2 has seen
    for _ in range(40):
        n.stop(0), n.stop(1)
        time.sleep(3)
        stuck = n.h(2)
        if re.search(rf"\[val3 #{stuck}\] propose \w+ \(round 0", n.log(3)):
            break
        n.start(0), n.start(1)
        n.wait("blocks", lambda: n.h(0) > stuck + 1)
    else:
        raise SystemExit("val3 never led the waiting height")
    time.sleep(5)
    ok(n.h(3) == stuck, f"two of four validators cannot finalize: the chain waits after block {stuck}; val3 has signed a proposal for the next")
    n.stop(3, signal.SIGKILL)
    os.rename(f"{n.d}/node-val3", f"{n.d}/lost-disk")
    return old, stuck


def a():
    print("A. backup of a running validator under load")
    n = up("a")
    load = subprocess.Popen([Q, "loadtest", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", "6000"],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
    n.wait("load", lambda: (n.api(3, "status") or {}).get("mempool", 0) > 100)
    sizes = []
    for k in range(6):
        f = f"{n.d}/hot{k}.qbak"
        before = n.h(3)
        c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f)
        after = n.h(3)
        m = re.search(r": (\d+) blocks, to block", o)
        blocks = int(m[1]) if m else -1
        sizes.append((blocks, os.path.getsize(f) if os.path.exists(f) else 0))
        if c or not before - 2 <= blocks <= after:
            ok(False, f"backup {k}: exit {c}, {blocks} blocks, node at {before} to {after}\n{o}")
        c, o = run("db", "check-backup", f, "--deep")
        if c:
            ok(False, f"backup {k} does not check: {o}")
        time.sleep(1)
    ok(sizes[-1][0] > sizes[0][0], f"six backups while blocks arrive, each executed from genesis: {sizes}")
    out = load.communicate()[0]
    ok(re.search(r"FINALIZED (\d+)/\1 ", out), "the load finished: " + out.strip().split("\n")[-1])
    s = [n.api(i, "status")["height"] for i in range(4)]
    ok(max(s) - min(s) <= 1 and n.slashed() == 0, f"all four validators are level: {s}")
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f"{n.d}/hot0.qbak")
    ok(c == 2 and "never overwrites" in o, "an existing file is not overwritten")
    n.end()
    c, o = run("db", "verify", "--dir", n.d, "--key", "val3", "--deep")
    ok(c == 0, "the directory that was backed up is untouched (db verify --deep)")


def b():
    print("B. a lost disk, a restore, and no second signature")
    n = up("b")
    old, stuck = lose_disk(n)
    c, o = run("db", "restore", "--from", old, "--dir", n.d, "--key", "val3", "--role", "validator")
    ok(c == 0 and "signs nothing until" in o, "restored from the older backup: " + o.strip().split("\n")[-2][:150])
    n.start(3, fresh_log=True)
    ok(n.wait("sync", lambda: n.h(3) == stuck), f"it catches up with val2 to block {stuck}")
    me = n.addr(3)
    time.sleep(25)
    ok(n.api(3, "status")["restored_waiting"] and n.h(2) == stuck, "it waits; the chain waits with it")
    ok(f"#{stuck}] propose" not in n.log(3), f"it leads block {stuck+1} and proposes nothing")
    n.start(0), n.start(1)
    ok(n.wait("blocks", lambda: n.h(0) > stuck + 2), "with the other validators back the chain goes on")
    ok(n.wait("sign", lambda: n.api(3, "status")["restored_waiting"] is False, 120), "a later block ends the wait")
    first = int(re.search(r"block (\d+) was made after this node was restored", n.log(3))[1])
    n.wait("signed blocks", lambda: n.h(0) >= first + 6)
    signed = {h: me in (n.api(0, f"block/{h}")["voters"] or []) for h in range(stuck - 3, first + 5)}
    lost = json.dumps([h for h in range(stuck + 1, first + 1) if signed[h]])
    ok(not any(signed[h] for h in range(stuck + 1, first + 1)), f"no signature of it in blocks {stuck+1} to {first}: {lost}")
    ok(any(signed[h] for h in range(first + 1, first + 5)), f"it signs again after block {first}")
    ok(not os.path.exists(f"{n.d}/node-val3/RESTORED"), "the mark is gone")
    s, st = stake(n, 3)
    ok(n.slashed() == 0 and s >= 99_000 and "SLASH" not in st, f"nobody was slashed; stake {s}, {st}")
    n.wait("level", lambda: n.h(0) == n.h(3))
    n.end()
    c, o = run("db", "verify", "--dir", n.d, "--key", "val3", "--deep")
    ok(c == 0, "db verify --deep of the restored directory")
    x, y = (open(f"{n.d}/node-val{i}/blocks/seg-000000.qlog", "rb").read() for i in (0, 3))
    k = min(len(x), len(y))
    ok(k > 100_000 and x[:k] == y[:k], f"its block log is the same as val0's ({k} bytes compared)")


def c_():
    print("C. the same with --sign-at-once: the danger is real")
    n = up("c")
    old, stuck = lose_disk(n)
    c, o = run("db", "restore", "--from", old, "--dir", n.d, "--key", "val3", "--role", "validator", "--sign-at-once")
    ok(c == 0 and "WARNING" in o, "restored with a warning")
    n.start(3, fresh_log=True)
    me = n.addr(3)[:12]
    ok(n.wait("second proposal", lambda: f"LEADER EQUIVOCATION by {me}" in n.log(3)),
       f"it signs a second proposal for block {stuck+1}: " + (re.findall(r"EQUIVOCATION.*? -> ", n.log(3)) or ["none"])[0])
    n.start(0), n.start(1)
    n.wait("blocks", lambda: n.h(0) > stuck + 8, 90)
    print(f"  stake afterwards: {stake(n, 3)} (burned if another validator received both)")
    n.end()


def d():
    print("D. an rpc node from a backup, and a whole network taken back")
    n = up("d")
    for k in range(3):
        run("send", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--to", "bob", "--amount", 100 + k)
    n.wait("blocks", lambda: n.h(0) >= 8)
    alice = n.api(0, "txs?limit=5")[0]["from"]
    f = f"{n.d}/all.qbak"
    c, o = run("db", "backup", "--dir", n.d, "--key", "val0", "--out", f)
    top = int(re.search(r": (\d+) blocks, to block", o)[1])
    want = n.api(0, f"account/{alice}/txs")
    tip = n.api(0, f"block/{top}")["hash"]
    # a new computer: only the backup
    new = f"{n.d}/elsewhere"
    c, o = run("db", "restore", "--from", f, "--dir", new, "--key", "watch")
    ok(c == 0 and "compare its hash" in re.sub(r"\s+", " ", o), "restored without a genesis file; its hash is shown to compare")
    ok(open(f"{new}/genesis.bin", "rb").read() == open(f"{n.d}/genesis.bin", "rb").read(), "the genesis file is the same")
    run("keygen", "--dir", new, "--name", "watch", "--plaintext")
    n.stop(3)
    n.start(3, d=new, key="watch", fresh_log=True)
    ok(n.wait("rpc", lambda: n.h(3) >= n.h(0) > top), "a node with a new key runs on it and follows the network")
    got = n.api(3, f"account/{alice}/txs")
    ok(want and got == want, f"the same {len(want or [])} transactions of an account from its index")
    n.stop(3)
    n.end()
    # all four go back to the backup
    for i in range(4):
        os.rename(f"{n.d}/node-val{i}", f"{n.d}/gone-val{i}")
        c, o = run("db", "restore", "--from", f, "--dir", n.d, "--key", f"val{i}", "--role", "rpc", "--sign-at-once")
        if c:
            ok(False, o)
    for i in range(4):
        n.start(i, fresh_log=True)
    ok(n.wait("new blocks", lambda: n.h(0) > top + 3 and n.h(3) > top + 3), f"the network goes on from block {top}")
    ok(n.api(1, f"block/{top}")["hash"] == tip and n.slashed() == 0, "with the same history before it; nobody slashed")
    n.end()


def e():
    print("E. killed at random moments")
    n = up("e")
    run("loadtest", "--dir", n.d, "--node", f"127.0.0.1:{P}", "--from", "alice", "--txs", 3000)
    n.end()
    rnd = random.Random(int(os.environ.get("SEED", "1")))

    def timed(*a):
        t = time.time()
        c, o = run(*a)
        return c, time.time() - t

    def killed(after, *a):
        p = subprocess.Popen([Q, *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
        try:
            p.wait(after)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
            return True
        return False

    c, full = timed("db", "backup", "--dir", n.d, "--key", "val0", "--out", f"{n.d}/good.qbak")
    assert c == 0
    cut, half = 0, []
    for k in range(25):
        f = f"{n.d}/k{k}.qbak"
        cut += killed(rnd.random() * full, "db", "backup", "--dir", n.d, "--key", "val0", "--out", f)
        if os.path.exists(f) and run("db", "check-backup", f)[0]:
            half.append(f)
    ok(cut >= 10 and not half, f"25 backups, {cut} of them killed: every file with its name is complete {half}")
    good = f"{n.d}/good.qbak"
    c, full = timed("db", "restore", "--from", good, "--dir", f"{n.d}/r0", "--key", "x")
    assert c == 0
    cut, half, done = 0, [], 0
    for k in range(25):
        a = ("db", "restore", "--from", good, "--dir", f"{n.d}/r", "--key", "x")
        cut += killed(rnd.random() * full, *a)
        if os.path.exists(f"{n.d}/r/node-x"):
            done += 1
            if run("db", "verify", "--dir", f"{n.d}/r", "--key", "x", "--deep")[0] or not os.path.exists(f"{n.d}/r/node-x/RESTORED"):
                half.append(k)
            shutil.rmtree(f"{n.d}/r/node-x")
    ok(cut >= 10 and not half, f"25 restores, {cut} of them killed, {done} finished: every node directory is whole and held back {half}")
    c, o = run(*a)
    ok(c == 0 and "can be deleted" in o, "the next restore works and names what the killed ones left")
    c, o = run("db", "export-legacy", "--dir", f"{n.d}/r", "--key", "x")
    ok(c == 2 and "must not sign yet" in o, "no way back to an older version while it must not sign")


def f():
    print("F. the old machine still runs with the same key")
    n = up("f")
    me = n.addr(3)
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f"{n.d}/v3.qbak")
    assert c == 0, o
    old = f"{n.d}/old-machine"
    os.makedirs(old)
    shutil.copy(f"{n.d}/genesis.bin", old)
    shutil.copytree(f"{n.d}/keys", f"{old}/keys")
    n.stop(3)
    os.rename(f"{n.d}/node-val3", f"{old}/node-val3")
    n.start(4, d=old, key="val3")  # it comes back up while the operator restores the new one
    c, o = run("db", "restore", "--from", f"{n.d}/v3.qbak", "--dir", n.d, "--key", "val3", "--role", "validator")
    assert c == 0, o
    n.start(3, fresh_log=True)
    ok(n.wait("seen", lambda: (n.api(3, "status") or {}).get("key_used_elsewhere"), 60), "the restored node sees that its key signs elsewhere")
    ok("ANOTHER NODE RUNS WITH THIS KEY" in n.log(3), "and says so")
    time.sleep(70)
    s = n.api(3, "status")
    ok(s["restored_waiting"] and "] propose" not in n.log(3), "70 s later it still waits and has proposed nothing")
    ok(n.h(3) >= n.h(0) - 1 and n.slashed() == 0, f"it follows the chain (block {n.h(3)}); nobody is slashed")
    n.stop(4)
    off = n.h(0)
    ok(n.wait("sign", lambda: n.api(3, "status")["restored_waiting"] is False, 150), f"the old machine is off after block {off}: the wait ends")
    first = n.h(0)
    n.wait("signed", lambda: n.h(0) >= first + 6)
    signed = [h for h in range(off + 3, first + 5) if me in (n.api(0, f"block/{h}")["voters"] or [])]
    ok(signed and min(signed) >= first - 1, f"it signs again from block {min(signed or [0])} on, not before")
    st = stake(n, 3)
    ok(n.slashed() == 0 and "EQUIVOCATION" not in "".join(n.log(i) for i in range(4)) and "SLASH" not in st[1], f"no double signature seen by anyone; stake {st}")
    n.end()


def g():
    print("G. older versions on a restored directory")
    olds = os.environ.get("OLD", "").split()
    if not olds:
        print("  not run: no older binaries given (OLD)")
        return
    n = up("g")
    n.wait("blocks", lambda: n.h(0) >= 6)
    c, o = run("db", "backup", "--dir", n.d, "--key", "val3", "--out", f"{n.d}/v3.qbak")
    assert c == 0, o
    n.stop(3)
    os.rename(f"{n.d}/node-val3", f"{n.d}/lost-disk")
    c, o = run("db", "restore", "--from", f"{n.d}/v3.qbak", "--dir", n.d, "--key", "val3", "--role", "validator")
    assert c == 0, o
    tree = lambda: {f"{r}/{x}"[len(n.d) + 11:]: open(f"{r}/{x}", "rb").read() for r, _, fs in os.walk(f"{n.d}/node-val3") for x in fs}
    before = tree()
    knows = {q: subprocess.run([q, "db", "restore", "--help"], capture_output=True).returncode == 0 for q in olds}
    for q in [q for q in olds if knows[q]]:  # on a restored directory of its own: it may write to it
        x = f"{n.d}/{os.path.basename(q)}"
        os.makedirs(x)
        shutil.copy(f"{n.d}/genesis.bin", x)
        shutil.copytree(f"{n.d}/keys", f"{x}/keys")
        c, o = run("db", "restore", "--from", f"{n.d}/v3.qbak", "--dir", x, "--key", "val3", "--role", "validator")
        assert c == 0, o
        pr = subprocess.Popen([q, "node", "--dir", x, "--key", "val3", "--listen", f"127.0.0.1:{P+3}", "--seeds", f"127.0.0.1:{P}", "--http",
                               f"127.0.0.1:{P+103}"], stdout=open(f"{x}/log.txt", "w"), stderr=subprocess.STDOUT, env=env)
        running.add(pr)
        time.sleep(15)
        h, s = n.h(3), n.api(3, "status") or {}
        ok(h >= n.h(0) - 1 > 0 and s.get("restored_waiting") is True and "] propose" not in open(f"{x}/log.txt").read(),
           f"{os.path.basename(q)} knows of the wait: it follows the chain (block {h}) and has proposed nothing")
        pr.kill()
        pr.wait()
    for q in [q for q in olds if not knows[q]]:
        v = subprocess.run([q, "--version"], capture_output=True, text=True).stdout.strip() or os.path.basename(q)
        x = subprocess.Popen([q, "node", "--dir", n.d, "--key", "val3", "--listen", f"127.0.0.1:{P+3}", "--seeds", f"127.0.0.1:{P}", "--http",
                              f"127.0.0.1:{P+103}"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
        try:
            out = x.communicate(timeout=20)[0]
        except subprocess.TimeoutExpired:
            x.kill()
            out = x.communicate()[0]
            ok(False, f"{os.path.basename(q)} started: {out[-300:]}")
            continue
        ok(x.returncode != 0 and "FINAL" not in out, f"{os.path.basename(q)} does not start: {([l for l in out.splitlines() if re.search("refus|FATAL|panicked|rror", l)] or [out.strip()])[0][:170]}")
        now = tree()
        new = {x: len(now[x]) for x in now if x not in before}
        ok(all(now.get(x) == before[x] for x in before) and not any(new.values()),
           f"{os.path.basename(q)} changed no file" + (f"; it left an empty {list(new)}" if new else ""))
        before = now
    n.start(3, fresh_log=True)
    ok(n.wait("up", lambda: n.h(3) >= n.h(0) - 1 > 0) and n.api(3, "status")["restored_waiting"], "this version starts on it and waits")
    ok(n.wait("sign", lambda: n.api(3, "status")["restored_waiting"] is False, 120), "and signs again later")
    ok(not os.path.exists(f"{n.d}/node-val3/blocks.bin"), "what kept older versions off is gone then")
    n.end()


for name in sys.argv[1:] or ["A", "B", "C", "D", "E", "F", "G"]:
    {"A": a, "B": b, "C": c_, "D": d, "E": e, "F": f, "G": g}[name.upper()]()
finish("BACKUP")
