#!/usr/bin/env python3
"""SIGKILL a process at a moment when powercut_fs reports writes or name changes not yet durable.
Usage: kill_when_dirty.py <mount>/.powercut-ctl <pid> [max seconds, default 3]
Prints what was pending at the kill. Kills anyway when the time runs out."""
import os, re, signal, sys, time

ctl, pid = sys.argv[1], int(sys.argv[2])
end = time.time() + float(sys.argv[3] if len(sys.argv) > 3 else 3)
hit = False
while time.time() < end:
    m = re.search(r"pending: (\d+) name operations, (\d+) writes", open(ctl).read())
    if m and (int(m.group(1)) or int(m.group(2))):
        hit = True
        break
    time.sleep(0.002)
try:
    os.kill(pid, signal.SIGKILL)
except ProcessLookupError:
    pass
m = re.search(r"pending: (\d+) name operations, (\d+) writes \((\d+) bytes\)", open(ctl).read())
print(f"{'dirty' if hit else 'clean'}: {m.group(1)} names, {m.group(2)} writes, {m.group(3)} bytes" if m else "unknown")
