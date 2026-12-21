# Power-loss testing (v0.21.2, O24)

Not audited. This describes how qchain's storage is tested against power cuts, what was run, and what
the results do and do not show.

> **Scope.** Every result here comes from a *simulation*: a custom FUSE filesystem
> (`tests/powercut/powercut_fs`, written for this project) running on Linux in a cloud VM, on top of ext4.
> No real power was cut, no real disk or controller was tested, and nothing was run on Windows. These
> results are **not** a hardware power-loss validation and must not be described as one. They show only
> that qchain does not depend on writes it never made durable, under the failure models the
> filesystem simulates.

## Why killing the process is not enough

Every earlier crash test (`tests/storage_crash.sh`, `tests/storage_kill_loop.sh`) killed the node
process. The operating system then still writes everything the process had written, because those
writes are in the page cache. A power cut, a kernel crash or a disk that drops its cache loses every
write that was not made durable with `fsync`, and on Linux even a file whose data was synced can lose
its directory entry (its name) unless the directory itself was synced. Only a test that drops unsynced
writes can show whether the storage depends on writes that were never made durable.

## The tool: `tests/powercut/powercut_fs`

A FUSE pass-through filesystem written for this test (C, `tests/powercut/powercut_fs.c`, about 350
lines, libfuse3; nothing downloaded). The node runs on it as on any directory. Every operation goes
straight to a backing directory, but the filesystem remembers how to undo whatever is not durable yet:

- **file data:** each write or truncate saves the bytes it replaces; `fsync`/`fdatasync` of that file
  makes them durable (its undo log is dropped);
- **names:** create, mkdir, unlink, rmdir and rename become durable only when every directory they
  touched is fsynced. Unlinked or replaced files go to a hidden stash so they can come back.

Writing a command to the control file `/.powercut-ctl` inside the mount cuts the power: the undo logs
are applied (names newest first, then data), so the backing directory holds only what was durable.
Three ways to cut:

| Command | Data not synced | Names whose directory was not synced | Models |
|---|---|---|---|
| `cut` | all lost | all lost | POSIX-strict: the worst any POSIX filesystem may do |
| `cut-data` | all lost | kept | closer to ext4's usual behaviour |
| `cut-random` | a random half kept, the rest lost | all lost | torn writes: later writes reached the disk, earlier ones did not |

The page cache of the mount itself is off (`direct_io`), so every write reaches the filesystem in the
order the node issued it. `tests/powercut/selftest.py` checks the tool itself: 12/12 PASS (fsynced data
kept, unsynced append and truncate undone, an fsynced file without a directory sync gone under `cut` and
kept under `cut-data`, a rename and an unlink without a directory sync undone under `cut`).

## The test: `tests/storage_powercut.sh`

Four validators with transfers flowing; validator c runs on `powercut_fs`. Each round:

1. Every third round, c stays down for 8 s first, so it restarts behind and has blocks to sync.
2. c starts and runs a random 0.5–4 s.
3. `tests/powercut/kill_when_dirty.py` waits (up to 3 s) for a moment when the filesystem reports
   unsynced writes or names, then SIGKILLs c; the power is cut right after, with nothing in between
   that could fsync. The rounds rotate through `cut`, `cut-data` and `cut-random`.
4. On the disk that is left: `qchain db verify --deep` must pass. If it does not, the node is started
   on that disk and must either recover by itself or refuse and name its fix (`--repair-store` or
   `db rebuild`); after that, `db verify --deep` must pass.
5. c must still hold every block it reported final before the cut (stored height ≥ reported height −
   1, the one block the commit order allows in flight), and every block it holds must have validator
   a's hash.

At the end c rejoins and must catch up, and no validator may log a double-sign by c or slash it: that
would mean the vote lock (`consensus.bin`) did not survive a cut and c voted twice at one height.

## Results (simulated on powercut_fs: 2-core Linux cloud VM, ext4 under the FUSE layer, 2026-12-16)

Final run, 90 cuts, with the `db verify` fix below (`B=target/review3/release/qchain`):

| | `cut` | `cut-data` | `cut-random` | All |
|---|---|---|---|---|
| Cuts | 30 | 30 | 30 | 90 |
| `db verify --deep` clean | 26 | 25 | 28 | 79 |
| Clean, with the one in-flight block noted | 4 | 5 | 2 | 11 |
| Needed a repair, rebuild, or could not recover | 0 | 0 | 0 | **0** |

- 88 of the 90 cuts happened while c had unsynced writes or names (59 name operations and 55 writes
  were undone in all).
- Blocks reported final but not stored (beyond the one in flight): **0**. Block hashes different from
  validator a: **0**. c rejoined at the same height as a (395).
- Double-sign evidence or slashing on any validator: **0**. Panics: **0**.

Earlier runs gave the same result for the node (no lost blocks, no differing hashes, no double-sign,
every disk usable by the node itself) and found the defect below: on the released v0.21.1 binary, 60
cuts at random times (only 4 of them while writes were pending) and 60 cuts at dirty moments (10 disks
reported as damaged by `db verify`, all of which the node started on without any repair); then about 90 more
cuts with two incomplete versions of the fix (6 such reports, which led to the final fix).

### Defect found: `db verify` called two normal crash states damage (F50)

A block is committed in three writes: the block is appended to the log, `tip.bin` is replaced with the
next block, then the database transaction is committed. A cut between the first and the last of these
leaves one block in the log that the database does not reference yet: either `tip.bin` already holds the
next block, or the old `tip.bin` still holds the block just appended. The node handles both: its next
start adopts the block from the log (every such case in the runs above recovered by itself, with no
repair). But `qchain db verify` in v0.21.1 reported both as `PROBLEM: tip.bin (height N) does not follow
the log`, and its deep re-execution then stumbled on the missing block (`BadVote`, `NoQuorum`) or counted
its transactions twice.

`tests/storage_crash.sh` now also runs `db verify --deep` on the directory exactly as each injected crash
leaves it, before any restart. With the v0.21.1 binary that check fails at `after_append` and `after_tip`
(the two states); with the fix all 14 checks pass. The fix (`src/dbtool.rs`): those two states are
accepted and noted (`note: block N is in the log but not yet in the database …`), and deep
re-execution includes that block (taking `tip.bin`'s copy, which carries the votes, when they are the
same block). Anything else is still reported: removing the in-flight record, or the last two records,
from a kept disk still gives `PROBLEM` lines.

Severity: low. An operator running `db verify` after a crash could have been told the node was damaged
when it was not; nothing on disk was wrong and the node never needed a repair.

## What this shows, and what it does not

It shows, for the cases simulated: the node does not rely on any write it has not fsynced, including
directory entries (tip.bin, consensus.bin and snapshot renames are followed by a directory fsync; new
segment files and the database file are synced); the vote lock survives; nothing reported final is lost.

It does not show:

- **Real hardware.** A disk or controller that acknowledges a flush it has not done can lose writes that
  fsync reported durable. No software test covers that; use disks with power-loss protection or a
  battery-backed cache for validators.
- **Windows (NTFS).** The laptop has not run this test. On Windows qchain cannot fsync a directory
  handle and relies on NTFS journaling renames; that is not simulated here.
- **redb's internal write order under every cut point.** The test cuts at moments when the filesystem
  reports pending writes; it does not enumerate every prefix of every write sequence.
- **Reordering inside one file beyond `cut-random`.** `cut-random` keeps a random subset of a file's
  unsynced writes, which covers reordering, but only for the writes pending at that moment.
- **Long runs, segment roll-over.** 90 cuts on a chain of about 400 blocks; the block log never reached
  the 256 MiB at which a new segment file starts (the code syncs the `blocks` directory when it creates
  one, but no cut landed there).

## How to run

```
gcc -O2 -Wall -o tests/powercut/powercut_fs tests/powercut/powercut_fs.c $(pkg-config --cflags --libs fuse3)
sudo python3 tests/powercut/selftest.py
sudo CUTS=90 bash tests/storage_powercut.sh
```

Needs Linux, root (or `fusermount3`), `/dev/fuse` and libfuse3.
