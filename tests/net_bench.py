#!/usr/bin/env python3
"""Measure a live 4-validator network: throughput, finality latency, CPU, memory, bandwidth, disk.

Same setup as tests/net_faults.py (one Unix user and one loopback address per validator, needs
root): iptables counts the bytes each validator sends, /proc gives CPU time and resident memory of
each node process. All four validators and the load client share ONE machine, so absolute numbers
show this machine, not a network of separate machines (latency between them is ~0).

Phases:
  1. idle IDLE_SECS: blocks/s, CPU % and bytes sent per validator per block, memory and disk growth
  2. latency: LAT_TXS single transfers one after another (`qchain send` waits for finality)
  3. load: `qchain loadtest` of LOAD_TXS transfers: tx/s end to end, CPU, peak memory, bandwidth

Usage: sudo python3 tests/net_bench.py   (IDLE_SECS=120 LAT_TXS=20 LOAD_TXS=20000)
Writes the results to stdout and to $OUT (default /tmp/qnet-bench.json).
"""
import json, os, re, shutil, statistics, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import net_faults as nf  # noqa: E402

IDLE = int(os.environ.get("IDLE_SECS", "120"))
LAT = int(os.environ.get("LAT_TXS", "20"))
LOAD = int(os.environ.get("LOAD_TXS", "20000"))
OUT = os.environ.get("OUT", "/tmp/qnet-bench.json")
HZ = os.sysconf("SC_CLK_TCK")
UIDS = []


def pid_of(i):
    return nf.procs[i].pid


def cpu_secs(pid):
    f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / HZ  # utime + stime


def rss_mb(pid):
    m = re.search(r"VmRSS:\s+(\d+) kB", open(f"/proc/{pid}/status").read())
    return int(m.group(1)) / 1024


def sent_bytes():
    """Bytes each validator process has sent (iptables owner counters in OUTPUT: everything the
    node's sockets send, to other validators and, for the load-test node, its acks to the client)."""
    out = nf.sh("iptables", "-nvx", "-L", "QBENCH").stdout
    got = [0] * nf.N
    for line in out.splitlines():
        p = line.split()
        m = re.search(r"owner UID match (\d+)", line)
        if m and p and p[0].isdigit():
            got[UIDS.index(int(m.group(1)))] += int(p[1])
    return got


def disk(i):
    d = f"{nf.node_dir(i)}/node-val{i}"
    if os.path.isdir(f"{d}/blocks"):  # v0.21 block log segments
        return sum(os.path.getsize(f"{d}/blocks/{f}") for f in os.listdir(f"{d}/blocks"))
    p = f"{d}/blocks.bin"
    return os.path.getsize(p) if os.path.exists(p) else 0


def snap():
    return {
        "t": time.time(),
        "h": nf.maxh(nf.heights()),
        "cpu": [cpu_secs(pid_of(i)) for i in range(nf.N)],
        "rss": [rss_mb(pid_of(i)) for i in range(nf.N)],
        "sent": sent_bytes(),
        "disk": [disk(i) for i in range(nf.N)],
    }


def delta(a, b):
    dt, dh = b["t"] - a["t"], max(b["h"] - a["h"], 1)
    return {
        "secs": round(dt, 1),
        "blocks": b["h"] - a["h"],
        "blocks_per_s": round((b["h"] - a["h"]) / dt, 2),
        "cpu_pct_per_node": [round(100 * (y - x) / dt, 1) for x, y in zip(a["cpu"], b["cpu"])],
        "rss_mb_start": [round(x, 1) for x in a["rss"]],
        "rss_mb_end": [round(x, 1) for x in b["rss"]],
        "sent_kb_per_block_per_node": [round((y - x) / dh / 1024, 1) for x, y in zip(a["sent"], b["sent"])],
        "sent_kb_per_s_per_node": [round((y - x) / dt / 1024, 1) for x, y in zip(a["sent"], b["sent"])],
        "disk_kb_per_block": round((b["disk"][0] - a["disk"][0]) / dh / 1024, 2),
    }


def main():
    nf.need_root()
    nf.users()
    subprocess.run(["cargo", "build", "--release", "-q"], cwd=nf.ROOT, check=True)
    shutil.rmtree(nf.W, ignore_errors=True)
    os.makedirs(nf.W)
    shutil.copy(os.environ.get("B", f"{nf.ROOT}/target/release/qchain"), f"{nf.W}/qchain")
    os.chmod(nf.W, 0o755)
    nf.sh(f"{nf.W}/qchain", "init", "--plaintext", "--dir", f"{nf.W}/gen", "--validators", str(nf.N),
          "--wallets", "alice,bob")
    for i in range(nf.N):
        os.makedirs(f"{nf.node_dir(i)}/keys")
        shutil.copy(f"{nf.W}/gen/genesis.bin", nf.node_dir(i))
        shutil.copy(f"{nf.W}/gen/keys/val{i}.seed", f"{nf.node_dir(i)}/keys/")
        nf.sh("chown", "-R", f"{nf.USERS[i]}:{nf.USERS[i]}", nf.node_dir(i))
    nf.fw_setup()
    nf.sh("iptables", "-N", "QBENCH", check=False)
    nf.sh("iptables", "-F", "QBENCH")
    nf.sh("iptables", "-I", "OUTPUT", "-j", "QBENCH")
    global UIDS
    UIDS = [int(nf.sh("id", "-u", u).stdout) for u in nf.USERS]
    for u in nf.USERS:
        nf.sh("iptables", "-A", "QBENCH", "-m", "owner", "--uid-owner", u)  # count only
    res = {"machine": {"cpus": os.cpu_count(), "model": next((l.split(":", 1)[1].strip() for l in
                       open("/proc/cpuinfo") if l.startswith("model name")), "?"),
                       "mem_gb": round(os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES") / 2**30, 1)},
           "version": nf.sh(f"{nf.W}/qchain", "--version").stdout.strip()}
    try:
        for i in range(nf.N):
            nf.start(i)
        dt, _ = nf.wait_until(lambda s: all(s) and min(x[0] for x in s) >= 3, 60)
        assert dt is not None, "network did not start"

        print(f"== 1. idle {IDLE} s", flush=True)
        a = snap()
        time.sleep(IDLE)
        b = snap()
        res["idle"] = delta(a, b)
        print(json.dumps(res["idle"]), flush=True)

        print(f"== 2. finality latency, {LAT} transfers one after another", flush=True)
        lat = []
        for k in range(LAT):
            t = time.time()
            r = nf.sh(f"{nf.W}/qchain", "send", "--dir", f"{nf.W}/gen", "--node", f"{nf.IP[k % nf.N]}:{nf.PORT}",
                      "--from", "alice", "--to", "bob", "--amount", "1", check=False)
            if r.returncode == 0:
                lat.append(time.time() - t)
        lat.sort()
        res["latency_s"] = {"n": len(lat), "p50": round(statistics.median(lat), 2),
                            "p95": round(lat[max(0, int(len(lat) * 0.95) - 1)], 2),
                            "max": round(lat[-1], 2), "min": round(lat[0], 2)}
        print(json.dumps(res["latency_s"]), flush=True)

        print(f"== 3. load: {LOAD} transfers", flush=True)
        a = snap()
        peak = list(a["rss"])
        p = subprocess.Popen([f"{nf.W}/qchain", "loadtest", "--dir", f"{nf.W}/gen", "--node", f"{nf.IP[0]}:{nf.PORT}",
                              "--from", "alice", "--txs", str(LOAD)], stdout=subprocess.PIPE, text=True)
        while p.poll() is None:
            peak = [max(x, rss_mb(pid_of(i))) for i, x in enumerate(peak)]
            time.sleep(1)
        out = p.stdout.read()
        b = snap()
        res["load"] = delta(a, b)
        res["load"]["rss_mb_peak"] = [round(x, 1) for x in peak]
        m = re.search(r"FINALIZED (\d+)/(\d+) in ([\d.]+)s -> ([\d.]+) tx/s", out)
        res["load"]["finalized"] = m and f"{m.group(1)}/{m.group(2)}"
        res["load"]["tx_per_s_end_to_end"] = m and float(m.group(4))
        res["load"]["loadtest_tail"] = out.strip().splitlines()[-3:]
        print(json.dumps(res["load"]), flush=True)
        res["agree"] = nf.agree(nf.heights())
    finally:
        for i in list(nf.procs):
            nf.kill(i)
        nf.sh("iptables", "-D", "OUTPUT", "-j", "QBENCH", check=False)
        nf.sh("iptables", "-F", "QBENCH", check=False)
        nf.sh("iptables", "-X", "QBENCH", check=False)
        nf.fw_teardown()
    json.dump(res, open(OUT, "w"), indent=1)
    print("\nRESULT", json.dumps(res, indent=1))


if __name__ == "__main__":
    main()
