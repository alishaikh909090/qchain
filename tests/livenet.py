"""Helpers of the live tests (backup.py, scrub.py): a 4-validator network on this machine."""
import atexit, json, os, re, shutil, signal, subprocess, sys, time, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
Q = os.path.abspath(os.environ.get("B", ROOT + "/target/release/qchain"))
W = os.environ.get("OUT", "/tmp/claude-0/q%s-%d" % (os.path.basename(sys.argv[0]).split(".")[0], int(time.time())))
P = int(os.environ.get("PORT", "9650"))
env = {k: v for k, v in os.environ.items() if not k.startswith("QCHAIN_")} | {"QCHAIN_IDLE_BLOCK_MS": "1000"}
failed, running = [], set()
atexit.register(lambda: [p.kill() for p in running])


def ok(c, what):
    print(("  PASS: " if c else "  FAIL: ") + what, flush=True)
    if not c:
        failed.append(what)


def run(*a):
    r = subprocess.run([Q, *map(str, a)], capture_output=True, text=True, env=env)
    return r.returncode, r.stdout + r.stderr


class Net:
    def __init__(self, name, wallets="alice,bob"):
        self.d = f"{W}/{name}"
        os.makedirs(self.d)
        self.p, self.known = {}, {}
        c, o = run("init", "--plaintext", "--dir", self.d, "--validators", 4, "--wallets", wallets)
        assert c == 0, o

    def start(self, i, *opt, d=None, key=None, fresh_log=False, listen=None, external=None, seeds=None):
        log = f"{self.d}/log{i}.txt"
        f = open(log, "w" if fresh_log else "a")
        self.p[i] = subprocess.Popen(
            [Q, "node", "--dir", d or self.d, "--key", key or f"val{i}", "--listen", listen or f"127.0.0.1:{P+i}", "--seeds",
             seeds or f"127.0.0.1:{P},127.0.0.1:{P+1},127.0.0.1:{P+2}", "--http", f"127.0.0.1:{P+100+i}", *(["--external", external] if external else []), *opt], stdout=f, stderr=f, env=env)
        running.add(self.p[i])

    def stop(self, i, sig=signal.SIGTERM):
        self.p[i].send_signal(sig)
        p = self.p.pop(i)
        p.wait()
        running.discard(p)

    def end(self):
        for i in list(self.p):
            self.stop(i)

    def api(self, i, path):
        try:
            return json.load(urllib.request.urlopen(f"http://127.0.0.1:{P+100+i}/api/{path}", timeout=5))
        except Exception:
            return None

    def h(self, i):
        s = self.api(i, "status")
        return s["height"] if s else -1

    def wait(self, what, f, secs=60):
        t = time.time()
        while time.time() - t < secs:
            if f():
                return True
            time.sleep(0.2)
        print(f"  (waited {secs} s for: {what})")
        return False

    def log(self, i):
        return open(f"{self.d}/log{i}.txt").read()

    def slashed(self):
        return sum(self.log(i).count("SLASHED") for i in range(4))

    def addr(self, i, at=0):
        """The address of validator i: its node prints how it begins."""
        if i not in self.known:
            start = re.search(r"node up  addr=([0-9a-f]+)", self.log(i))[1]
            self.known[i] = [v["address"] for v in self.api(at, "validators")["validators"] if v["address"].startswith(start)][0]
        return self.known[i]


def up(name, opts={}):
    n = Net(name)
    for i in range(4):
        n.start(i, *opts.get(i, []))
    assert n.wait("first blocks", lambda: n.h(0) >= 3 and n.h(3) >= 3)
    return n


def finish(name):
    print("folder:", W)
    print(f"{name}: ALL PASS" if not failed else f"{name}: {len(failed)} FAILED")
    sys.exit(1 if failed else 0)
