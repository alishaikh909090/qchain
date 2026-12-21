#!/usr/bin/env python3
"""Checks that powercut_fs keeps exactly what was made durable. Run as root: python3 selftest.py"""
import os, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
FS = os.path.join(HERE, "powercut_fs")
failed = 0


def ok(cond, what):
    global failed
    print(("  PASS: " if cond else "  FAIL: ") + what)
    failed += 0 if cond else 1


def mount():
    back, mnt = tempfile.mkdtemp(), tempfile.mkdtemp()
    p = subprocess.Popen([FS, back, mnt, "-s", "-f"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    for _ in range(100):
        if os.path.ismount(mnt):
            break
        time.sleep(0.05)
    return back, mnt, p


def cut(mnt, p, how="cut"):
    with open(f"{mnt}/.powercut-ctl", "w") as f:
        f.write(how)
    subprocess.run(["fusermount3", "-u", mnt], check=True)
    err = p.communicate(timeout=10)[1]
    return err.strip().splitlines()[-1] if err.strip() else ""


def wr(path, data, sync=False, mode="wb"):
    with open(path, mode) as f:
        f.write(data)
        f.flush()
        if sync:
            os.fsync(f.fileno())


def dsync(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    os.fsync(fd)
    os.close(fd)


def read(path):
    try:
        return open(path, "rb").read()
    except FileNotFoundError:
        return None


for how in ("cut", "cut-data"):
    print(f"== {how}")
    back, mnt, p = mount()
    # durable base state: files created and their directory synced
    wr(f"{mnt}/a", b"AAAA", sync=True)
    wr(f"{mnt}/c", b"old-c", sync=True)
    wr(f"{mnt}/gone", b"keep me", sync=True)
    wr(f"{mnt}/t", b"0123456789", sync=True)
    os.mkdir(f"{mnt}/sub")
    dsync(mnt)
    # after this point, only what is fsynced may survive
    wr(f"{mnt}/a", b"BBBB", mode="ab")                     # unsynced append
    wr(f"{mnt}/new", b"new file", sync=True)               # fsynced data, directory not synced
    wr(f"{mnt}/c.tmp", b"new-c", sync=True)
    os.rename(f"{mnt}/c.tmp", f"{mnt}/c")                  # replace by rename, directory not synced
    os.unlink(f"{mnt}/gone")                               # unlink, directory not synced
    os.truncate(f"{mnt}/t", 3)                             # unsynced truncate
    wr(f"{mnt}/sub/x", b"in sub", sync=True); dsync(f"{mnt}/sub")   # fully durable in sub
    with open(f"{mnt}/a", "r+b") as f:                     # overwrite inside, then fsync: durable
        f.seek(0); f.write(b"Z"); f.flush(); os.fsync(f.fileno())
    wr(f"{mnt}/a", b"CCCC", mode="ab")                     # unsynced again after the fsync
    print("  " + cut(mnt, p, how))
    strict = how == "cut"
    ok(read(f"{back}/a") == b"ZAAABBBB", f"a: fsynced overwrite and append kept, later unsynced append dropped ({read(back + '/a')})")
    ok(read(f"{back}/t") == b"0123456789", f"t: unsynced truncate undone ({read(back + '/t')})")
    ok(read(f"{back}/sub/x") == b"in sub", "sub/x: file and directory synced: kept")
    if strict:
        ok(read(f"{back}/new") is None, "new: data fsynced but directory not: gone (POSIX-strict)")
        ok(read(f"{back}/c") == b"old-c", f"c: rename without directory fsync undone: old contents ({read(back + '/c')})")
        ok(read(f"{back}/gone") == b"keep me", "gone: unlink without directory fsync undone")
    else:
        ok(read(f"{back}/new") == b"new file", "new: names kept: present with its fsynced data")
        ok(read(f"{back}/c") == b"new-c", f"c: names kept: new contents ({read(back + '/c')})")
        ok(read(f"{back}/gone") is None, "gone: names kept: stays unlinked")

print("POWERCUT FS SELFTEST: " + ("ALL PASS" if failed == 0 else f"{failed} FAILED"))
sys.exit(1 if failed else 0)
