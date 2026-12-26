# Benchmarks (v0.19.2 – v0.33.0)

Every number here was measured and the raw output is kept next to this file. None of it is a claim about
a network of separate machines: **all four validators and the load client ran on one 2-vCPU machine**, so
network latency between validators was ~0 and the processes shared two cores. The exception is the test
between two laptops in two countries (2026-12-23, below). Measurements with more machines are part of the
public-testnet plan (TESTNET_PLAN.md, steps 2, 4 and 7) and have not been done yet.

## Cloud machine, 4 validators, Dec 2026

Machine: Intel Xeon @ 2.30 GHz, 2 vCPU, 7.8 GB RAM, Linux. Harness: `sudo python3 tests/net_bench.py`
(each validator is its own Unix user on its own loopback address; bandwidth from iptables owner counters;
CPU and memory from `/proc`). Raw results: `docs/bench-v0.19.2-cloud.json` (its `version` field says
0.19.1: the run used the v0.19.2 code before the version number was raised).

| Measure | Idle (120 s) | Load (20,032 transfers) |
|---------|--------------|-------------------------|
| Blocks per second | 0.97 | 0.73 |
| Throughput | – | **200.7 tx/s** end to end (20,032 / 20,032 finalized; every node agreed) |
| CPU per validator process | 0.9 % of one core | 19.4–20.1 % |
| Resident memory per validator | 13.6–16.3 MB → 15.3–18.2 MB | 15.8–18.7 MB → 174–186 MB (peak 186 MB) |
| Bytes sent per validator per block | 166–169 KB | 9.4–11.3 MB |
| Bytes sent per validator per second | 162–165 KB/s | 6.9–8.3 MB/s |
| Disk (`blocks.bin`) per block | 13.3 KB | 1.2 MB |

Finality latency at idle (`qchain send` waits for finality; 20 transfers one after another, round-robin
over the 4 nodes): min 0.81 s, **median 1.01 s, p95 1.22 s**, max 1.22 s.

### What the numbers mean

- **Memory grows with the chain.** Memory rose about 15 KB per idle block, matching the 13.3 KB each idle block
  adds to disk: every block is kept in memory (and replayed on start). At one block per second that is
  about 1.1 GB per day of memory and disk on an idle chain, more under load. This is the main thing that
  stops a validator from running for weeks (TESTNET_PLAN.md blocker 4).
- **Bandwidth is dominated by votes.** An idle block costs each validator ~168 KB of sending: every vote is
  a 3,309-byte ML-DSA-65 signature, each node relays every vote once to every peer, and own votes and the
  proposal are re-sent every 1.5 s. Per node this grows roughly with validators² (votes per block times
  peers). As an estimate only (not measured): 100 validators with 20 peers each would need on the order of
  10 MB per block per node, so a large validator set needs vote aggregation or announce-then-fetch gossip
  first.
- **Throughput ~200 tx/s** is the same as earlier versions on this machine (v0.18.2: 216.5 tx/s on 10k
  transfers; v0.13.1: 184 tx/s on 100k). It is bound by signature verification and block execution on
  two shared cores, not by consensus round trips.

## Same harness on v0.20.0

`sudo python3 tests/net_bench.py` on the v0.20.0 build, same machine, idle pacing set to one block per
second as in the v0.19.2 run (`--idle-block-ms 1000`). Raw: `docs/bench-v0.20.0-cloud.json`. Load: 20,032 /
20,032 finalized, **206.7 tx/s** end to end (v0.19.2: 200.7). Finality latency p50 1.01 s, p95 1.22 s. Idle:
0.97 blocks/s, CPU 0.8 % per validator, 168 KB sent per validator per block, disk 13.3 KB per block. Peak
memory under load 145.8–155.8 MB per validator (v0.19.2: up to 186 MB). One run each, so differences of a
few percent are within run-to-run variation.

## Node memory and restart over 10,000 blocks, v0.20.0 (same machine)

Harness: `BLOCKS=10000 bash tests/memory_flat.sh`. Four validators, idle, block time 100 ms (about 8 blocks
per second, so 10,000 blocks took 20 minutes), default `--block-cache-mb 64`. RSS of validator 0 was
sampled every 20 s. Raw data: `docs/memflat-v0.20.0.csv` and `docs/memflat-v0.20.0.txt`.

| Height | RSS of validator 0 | blocks.bin |
|-------:|-------------------:|-----------:|
| 993 | 27.7 MiB | 13.5 MB |
| 2,489 | 47.8 MiB | 33.9 MB |
| 4,958 | 76.1 MiB | 67.5 MB |
| 7,430 | 77.6 MiB | 101.2 MB |
| 10,077 | 77.9 MiB | 137.3 MB |

- Until the 64 MiB block cache filled (about 5,000 idle blocks), memory grew about 13 KB per block, the same
  rate as v0.19.2 (~15 KB per idle block, measured with `net_bench.py`). After that, growth was 358 bytes per
  block: 1.7 MiB over the last 4,955 blocks. That rest is expected from what is still kept in memory (the
  explorer indexes and block hashes; not measured per component). It is the part Phase 1 moves to disk.
- Restart at height 10,077: from the state snapshot taken at height 10,000, the node answered after
  **0.87 s** (77 blocks re-executed in 0.10 s). With `--verify-all`, which re-executes every block from
  genesis, it answered after **15.0 s** (10,077 blocks in 14.4 s).
- Disk: 13.6 KB per idle block (4 validators). With the default idle pacing (one empty block per 30 s,
  `testnet-idle.sh`: 2 blocks in 60 s), that is about 39 MB a day, against 1.15 GB a day at one block per
  second.

## v0.21.0: block log segments and on-disk indexes (same machine)

**Network benchmark** (`tests/net_bench.py`, raw `docs/bench-v0.21.0-cloud.json`, idle pacing one block per
second as before):

- Load: 20,032 / 20,032 finalized, **199.4 tx/s** end to end (v0.20.0: 206.7; one run each).
- Finality latency p50 1.01 s, p95 1.22 s.
- Idle: 0.97 blocks/s, CPU 0.9 % per validator, 168 KB sent per validator per block, disk 13.35 KB per
  block.
- Peak memory under load 149.6–165.2 MB per validator.

Each block now costs one more durable write (the database transaction). fsync on this virtual disk
takes about 0.1 ms, so these numbers say nothing about a slow disk.

**Memory over a long chain** (`tests/memory_flat.sh`, 4 validators idle at about 8 blocks per second):

| Run | Height | RSS of validator 0 | Growth over the second half |
|---|---:|---:|---|
| v0.20.0, block cache 64 MiB | 10,077 | 77.9 MiB | 358 bytes per block |
| v0.21.0, block cache 64 MiB | 10,114 | 88.3 MiB | 618 bytes per block (2.9 MiB over 4,932 blocks) |
| v0.21.0, block cache 8 MiB | 6,079 | 24.5 MiB | **58 bytes per block** (0.2 MiB over 2,965 blocks) |

Raw data: `docs/memflat-v0.21.0*.csv` and `.txt`.

The second v0.21.0 row is not a clean "flat" result.

- With the default 64 MiB cache, memory was still rising slowly at 10,000 blocks, faster than in
  v0.20.0, and the plateau was about 10 MiB higher.
- With an 8 MiB cache, which fills after a few hundred blocks, memory was flat. The remaining growth
  (58 B per block) is below the growth of `state.redb` itself (about 140–220 B per block), whose pages
  redb caches up to 64 MiB.
- So no memory grows without limit per block in these runs. The per-component measurement is in
  "Where the memory goes" below: the remaining growth is redb's own 64 MiB cache filling as
  `state.redb` grows, plus network messages in flight, not the block cache.

### Where the memory goes (v0.21.1 review, same machine)

| Measurement | Result | What it rules out |
|---|---|---|
| One malloc arena (`MALLOC_ARENA_MAX=1`), 5,014 blocks, 64 MiB cache | still +531 B/block, 86 MiB, no plateau yet | Fragmentation across malloc arenas |
| `examples/blockcache_mem.rs`: 10,122 real blocks through the block cache alone | estimate accurate (13.7 KB actual vs 13.95 KB estimated per block); heap flat once full; RSS +0.7 MiB over 5,000 blocks | Block cache accounting or eviction |
| Ignored test `chain_heap_after_the_block_cache_is_full` (`cargo test --release chain_heap -- --ignored --nocapture`): 4 validators, 6,000 blocks, consensus + state + block cache, no network, no database | **29 B/block** | Chain state and block cache |
| heaptrack of a live validator, 5,500 vs 8,000 blocks | growth in `p2p::Writer::send` frames (+6.35 MB, in flight at the moment of measurement) and redb (+0.6 MB) | — |

`state.redb` of a validator was 1.43 MB at 8,000 blocks (about 180 B/block), which matches the redb
heap. redb caches its pages up to `--db-cache-mb` (64 MiB by default), separately from the block
cache, so memory keeps rising slowly until the file passes that size.

Conclusion: no unbounded growth was found. Steady-state memory is about block cache + database
cache + network queues + about 20 MiB, roughly 150–170 MiB with the defaults. Not yet done: a run
long enough for `state.redb` to pass 64 MiB, which would show the plateau, and a direct count of
queued network messages.

**Restart from a snapshot.**

- Height 10,114: 0.23 s from the snapshot at 10,000. With `--verify-all` (every block from genesis):
  14.6 s.
- Height 6,079 with the 8 MiB cache: 0.24 s; 9.0 s with `--verify-all`.

**Migration of a copy of the laptop contracts chain** (`pubnet`, node val0: 6,707 blocks, 92 MB
`blocks.bin`):

- `db migrate` took 10.9 s and `db verify --deep` took 8.5 s, with 0 problems.
- Same tip hash and state root as v0.20.0 wrote.
- `db export-legacy` gives back a `blocks.bin` and `tip.bin` with the same SHA-256 as the originals.
- The older persistent testnet (`pubnet-protocol2`, 602 MB per node) could not be copied here (the
  copy tool's limit is 400 MB per file) and is not tested.

**Fault tests** (`tests/net_faults.py`):

- Three runs on v0.21.0: run 1 failed check B (the other three validators made +12 blocks in 30 s; the
  check wants 15). Run 2 failed check C (+4 blocks in 15 s; the check wants 5). Run 3, on the final
  build, passed 14/14 (B +19, C +7).
- One run on v0.20.0 in the same harness also failed check B (+11).
- These checks count blocks while one validator is gone, so a quarter of the rounds wait for a missing
  leader. Their thresholds are tight for that.
- Not yet resolved: the check is flaky in both versions. It is left unchanged; v0.21.1 adds
  deterministic timing checks next to it (below).

## v0.21.1 review: crashes, damage, a large legacy chain, fault timing (same machine)

**Crashes.**

- `cargo run --release --example redb_crash_check`: a redb writer killed at 200 random moments with
  quick-repair off and 200 with it on. 165,702 and 98,975 commits survived; 0 problems and 0 reported
  commits lost in both. Slowest reopen 166 ms off, 2.4 ms on. Quick-repair made small commits about 40%
  slower; qchain commits once per block.
- `tests/storage_kill_loop.sh`: 4 validators, transfers flowing, validator c SIGKILLed 40 times after a
  random 0.5–4 s. `db verify --deep` clean 40/40; 0 blocks reported final but not stored; 0 hashes
  different from validator a.
- Not covered: power loss. SIGKILL leaves the OS page cache to be written.

**Damage** (`tests/storage_corrupt.sh`, 33/33): flipped bytes, zeroed header, truncation or deletion of
`state.redb`; garbage or deleted `tip.bin`; deleted `STORAGE`; a flipped byte in the last segment
record. Each was refused with the fix named (`db rebuild` or `--repair-store`) or recovered on its own;
afterwards the node caught up, `db verify --deep` was clean, and the explorer API answered the same as an
untouched node for every transaction in the same block range.

**A large protocol-2 legacy chain** (`tests/legacy_bigchain.sh`), a stand-in for the laptop's 602 MB
`pubnet-protocol2`: built by v0.19.2 with 100,032 transfers (185 tx/s end to end), 438 blocks,
`blocks.bin` 549,067,521 bytes. All steps on a copy:

| Step | Result |
|---|---|
| `db migrate` | 36.9 s, peak 379 MB, 3 segments |
| `db verify --deep` | 0 problems, 28.7 s; peak 579 MB in v0.21.0, **149 MB in v0.21.1**, same state root |
| v0.21 node starts on it | replayed 438 blocks in 28.3 s, same height |
| `db export-legacy` | `blocks.bin` and `tip.bin` byte-identical to the originals |
| Original directory | unchanged |

**Fault timing** (`tests/net_faults_timing.py`): for every height in 120 s, round 0 within 2.5 s, round 1
within 5.5 s, never round 2 or later with one validator missing.

| Scenario | Heights | Round 0 | Round 1 | Round ≥ 2 | Slowest |
|---|---|---|---|---|---|
| Baseline | 56 | 56 | 0 | 0 | 1.05 s |
| One validator isolated | 94 | 87 | 7 | 0 | 4.16 s |
| One validator killed and restarted | 66 | 49 | 17 | 0 | 4.17 s |

## After v0.21.1: the laptop's real chains, migrated on copies (Windows laptop, Dec 2026)

`windows/migrate-test.bat` (runs `windows/migrate-test.ps1`) on Ali's laptop: a v0.21.1 binary built
next to the installed one, then for every node folder of `pubnet` (protocol 3) and `pubnet-protocol2`
(protocol 2, the folder too large to stage in the cloud) a copy without keys, `db migrate`,
`db verify --deep` and `db export-legacy` on the copy, with SHA-256 checks against the originals.
Result: **MIGRATE TEST: ALL PASS**, 101 checks, 0 failures.

| Chain | Nodes | Blocks | `blocks.bin` | `db migrate` | `db verify --deep` | `db export-legacy` |
|---|---|---|---|---|---|---|
| `pubnet` | 4 | 6,707 | 91,594,569 B | 24.5–28.1 s, peak 90 MB | 15.5–16.6 s, peak 76 MB | 1–3.9 s, peak 8 MB |
| `pubnet-protocol2` | 4 | 4,344 | 602,313,614 B | 82.7–90.3 s, peak 532–533 MB | 47.4–51 s, peak 151–152 MB | 15.3–21.3 s, peak 64–65 MB |

- On every copy: the moved-aside `legacy-v0.20\blocks.bin` and the exported `blocks.bin` have the
  original's SHA-256; `tip.bin` unchanged.
- The four nodes of each chain re-execute to the same state root (`pubnet` 421650…c96f at 6,707 blocks;
  `pubnet-protocol2` 268362…a76d at 4,344 blocks).
- Every original file (`genesis.bin`, and `blocks.bin`, `tip.bin`, `consensus.bin` of each node) has the
  same SHA-256 after the test as before, and no `STORAGE` file was written into any original folder.
- Memory: `db migrate` peaked at 532 MB on `pubnet-protocol2` (it holds the blocks of a 100,000-transfer
  load test). Fixed in v0.21.2 (F51, a commit every 64 blocks or 16 MiB): on the cloud's
  549 MB chain of 1.25 MB blocks the peak went from 379 MB to 153 MB.
- **Rerun with v0.21.2 on new copies (2026-12-22): MIGRATE TEST: ALL PASS, 101 checks.** `db migrate` on
  `pubnet-protocol2`: peak **176–177 MB** (was 532–533 MB), 100–109 s (was 83–90 s: more, smaller
  commits); `pubnet`: 90 MB, 30–41 s. Same state roots as before on all 8 nodes (`pubnet` 421650…c96f,
  `pubnet-protocol2` 268362…a76d); every original file unchanged.

## After v0.21.1: simulated power cuts (same cloud machine)

Simulation only, on a custom FUSE filesystem on Linux: not real hardware, not Windows, not a hardware
power-loss validation (docs/POWER_LOSS.md, "Scope").

`tests/storage_powercut.sh` with `tests/powercut/powercut_fs`: 90 cuts of a
validator's power, each at a moment when it had unsynced writes (88 of 90) or after 0.5–4 s, rotating
POSIX-strict, data-only and torn-write cuts; 59 name operations and 55 writes were undone in all.
Every disk left behind passed `db verify --deep` (11 with the one in-flight block noted); 0 blocks
reported final were lost; 0 hashes differed from another validator; no double-sign; c rejoined at the
same height. The released v0.21.1 `db verify` called those 11 in-flight states damage (F50, fixed in
v0.21.2); the node itself recovered from all of them without repair.

## After v0.21.1: memory under sustained load (same cloud machine, O25)

`tests/memory_plateau.sh`: four validators, transfers streamed to val0 in batches of 20,032 (`qchain
loadtest`, about 136 tx/s, blocks of about 0.8 MB), then idle. RSS sampled every 15 s. Three runs:

| Run | Node | Role, load | t = 600 s | t = 1,200 s | t = 1,600 s | End of load | After idle |
|---|---|---|---|---|---|---|---|
| Caches 64/64 MiB, 2,009 s load, 600 s idle | val0 | rpc, receives the load | 154.6 | 180.5 | 199.0 | 214.4 (2,001 s) | 223.1 |
| | val1 | validator | 112.2 | 113.7 | 118.6 | 119.6 | 129.0 |
| Caches 64/64 MiB, roles swapped, 1,636 s load | val0 | validator, receives the load | 135.6 | 147.2 | 153.1 | 153.1 | 152.4 |
| | val1 | rpc | 130.2 | 158.8 | 169.8 | 169.8 | 171.9 |
| Caches 8/8 MiB, 673 s load, 300 s idle | val0 | rpc, receives the load | 83.3 | — | — | 83.4 | 83.4 |
| | val1 | validator | 53.9 | — | — | 53.9 | 53.9 |

(MiB of RSS.) Plus a heap profile (heaptrack) of an rpc node with 8/8 MiB caches under the same load for
about 600 s: heap in use rose from 13.7 MiB to about 30 MiB in the first 550 s, then stayed at 30–31 MiB;
peak 51 MiB. At exit the largest live allocations were network frames being written (`p2p::Writer::send`,
about 20 MiB in all) and redb's page cache (`PagedCachedFile`, about 12 MiB).

What this shows:

- **Validator role:** flat once the block cache is full: 112–120 MiB with the default caches over 1,400 s
  of load (a further +9 MiB step in the idle phase, on both sampled nodes at the same moment), 54 MiB with
  8 MiB caches. A validator receiving all the transactions grows more (135.6 → 153 MiB), then holds.
- **RPC role:** grows while it indexes transactions, by about 300 bytes per transaction with the
  default caches, independently of which node receives the load. With 8 MiB caches the growth stopped
  at about 83 MiB, the heap leveled at about 30 MiB, and nothing grew while idle. With the default caches
  the rpc node reached 214 MiB after about 270,000 indexed transactions and 223 MiB at its peak; its
  `state.redb` held 68 MiB, so the 64 MiB database cache can still have been filling.
- The bound documented in STORAGE.md (block cache + database cache + network queues + about 20 MiB,
  so about 150–170 MiB by default) holds for validators. **An rpc node under sustained load needs more:
  at least about 225 MiB was observed** (a plateau at 220.7 MiB was then measured in the one-hour run
  below).

### One-hour run: the rpc node levels off (v0.21.2)

`ROLE0=validator ROLE1=rpc MAX_SECS=3600 IDLE_SECS=300 bash tests/memory_plateau.sh`, default caches:
3,675 s of load (about 130 tx/s, about 420,000 transactions in 21 batches, 2,914 blocks, 2.2 GB of block log per
node), then 300 s idle.

| Time | Height | val1 (rpc) RSS | val1 `state.redb` | val0 (validator, receives the load) RSS |
|---|---|---|---|---|
| 455 s | 363 | 125.5 MiB | 17 MiB | 125.6 MiB |
| 1,155 s | 922 | 154.8 MiB | 34 MiB | 135.4 MiB |
| 1,871 s | 1,496 | 180.8 MiB | 68 MiB | 148.7 MiB |
| 2,354 s | 1,878 | 201.5 MiB | 68 MiB | 153.3 MiB |
| 2,601 s | 2,067 | 220.7 MiB | 136 MiB | 167.0 MiB |
| 3,595 s | 2,852 | 220.7 MiB | 136 MiB | 167.9 MiB |
| 3,975 s (idle) | 3,205 | 229.6 MiB | 136 MiB | 177.4 MiB |

- **The rpc node leveled off at 220.7 MiB** from about 2,600 s to the end of the load (about 1,075 s and
  about 140,000 more indexed transactions, with its database still growing), after the 64 MiB database
  cache had filled. Peak (VmHWM) 229.6 MiB.
- Both nodes rose in steps of about 9–19 MiB near heights 1,000, 2,000 and 3,000. The node writes a
  state snapshot every 1,000 blocks (`--snapshot-every`), and the load test keeps adding accounts, so
  each snapshot is larger than the last; this matches the steps, but was not proven by a heap profile.
  This part grows with the number of accounts (state is in memory until Phase 2), not with blocks.
- Validators: 112–177 MiB in all runs.

Not measured: Windows; runs longer than an hour; a heap profile of the snapshot steps.

## After v0.21.1: `net_faults.py` check B, repeated (same cloud machine, quiet)

`RUNS=8 bash tests/net_faults_repeat.sh` (7 runs completed before the machine restarted): check B
isolates one of four validators and wants at least 15 blocks in 30 s. The rounds come from validator
0's FINAL log lines for the heights in the window.

| Run | Check B | Blocks in 30 s | Round 0 | Round 1 | Round ≥ 2 | Other checks |
|---|---|---|---|---|---|---|
| 1 | PASS | 16 | 11 | 5 | 0 | all pass |
| 2 | PASS | 21 | 18 | 3 | 0 | all pass |
| 3 | PASS | 18 | 13 | 5 | 0 | all pass |
| 4 | FAIL | 13 | 7 | 6 | 0 | all pass |
| 5 | FAIL | 12 | 8 | 4 | 0 | all pass |
| 6 | PASS | 17 | 13 | 4 | 0 | all pass |
| 7 | FAIL | 12 | 6 | 6 | 0 | all pass |

A simple model (round-0 height about 1.05 s, round-1 height about 4.2 s, the isolated validator leading a
quarter of the heights at random) fails the threshold in about 31% of runs. See AUDIT_PREP O23.

The heights in this table were located from the isolated node's height and are off by one or two in
some runs (this is where an "unexplained ~5 s" came from). The measurement below replaces it.

### Side by side: count check and time-based check (B-time), 30 runs, quiet machine

`tests/net_faults.py` now also records, from validator 0's log, when each height was finalized and in
which round, and checks every height in the window against the timeout schedule: round 0 within
2.5 s, round 1 within 5.5 s, never round 2 or later (`B-time`). The original count check is unchanged.

| | Runs | Pass | Fail |
|---|---|---|---|
| Count check (≥ 15 blocks in 30 s) | 30 | 19 | 11 (11 to 14 blocks) |
| B-time | 30 | 30 | 0 |

Over those 30 windows: 478 heights, 346 in round 0 (at most 1.11 s), 132 (28%) in round 1 (4.02 to
4.13 s), none in round 2. The per-height times add up to the whole 30 s window in every run. Every
count failure is a run where 5 or 6 of its 11 to 14 heights had the isolated validator as round-0
leader.

A first version of B-time polled `qchain status` 10 times a second (6 runs); one of those polls hung
long enough to miss 5 heights and B-time failed on the missing data. It now reads the node's log instead
and makes no network call. That run is not counted above.

### Check C (validator killed), same 30 runs

Check C (at least 5 blocks in 15 s after a validator is killed) failed 6 of 30. In the 10 runs with a
timeline, the height in progress at the kill finished in round 2 twice, about 10 s after the kill, and
both were C failures. In the one whose node logs were kept, the round-1 leader was the killed
validator, so round 1 could not succeed; why round 0 failed at the moment of the crash was not established then (consensus log lines
carried no timestamps). No fork, double-sign or slashing in any run.

### Check C traced (10 more runs, `QCHAIN_TRACE_CONSENSUS=1`)

The opt-in trace prints proposals, votes, timers and timeouts with millisecond timestamps. 10 runs:
check C failed 2, B-time passed 10, the B count failed 4. Two heights needed round 2 at the kill, and
both traces show the same sequence (one of them, in ms after validators 0 and 2 started the height):

| ms | Event |
|---|---|
| 0 | validators 0 and 2 start the height; round-0 leader is validator 3, round-1 leader is validator 1 (just killed) |
| about 1,700 | validator 3, still syncing after scenario B ("synced 15 blocks"), only now starts the height |
| 3,014 | validators 0 and 2: propose timeout, prevote nil |
| 4,723 | validator 3's proposal arrives; it prevotes for it: 1 block vote, 2 nil, no quorum |
| 5,730 | prevote timeout, precommit nil; 6,750 precommit timeout: round 1 |
| 10,764 | round 1's leader is the dead validator 1: propose timeout, nil |
| 12,290 | round 2, led by validator 2: finalized (votes from validators 0, 2, 3) |

The other case was the same, with validator 3 starting 3.8 s late ("synced 13 blocks"). So the slow
heights in check C come from two faults at once: the validator isolated in scenario B is still
catching up when scenario C kills another one. Timeouts then grow by round as designed.

### Check C with the live-following precondition (36 runs, 2026-12-22)

Scenario C now starts only after validator 3 has finalized 3 heights since its last sync (the wait was
1.5–6.0 s). The assertion is the same: at least 5 blocks in 15 s.

| | Before (40 runs) | With the precondition (36 runs) |
|---|---|---|
| Check C failed | 8 | 0 |
| B-time failed | 0 | 0 |
| B count failed (reported only) | 15 | 9 |

Blocks in the 15 s window: 5 to 12. Of 284 heights timed in C, 231 finished in round 0, 53 in round 1,
none in round 2. Three runs had exactly 5, the threshold: C still counts blocks, so a correct run in which
the killed validator is often round-0 leader can fail it. An earlier batch was stopped after 3 runs because
B-time failed once on a race in the test (its log reader stopped before reading the last height); that was
fixed and the 36 runs were started from zero.

### Harness: an unbounded `qchain status` call

After B-time was made the gating check, one run read the heights before the count window in 68.9 s
instead of 0.03 s: a `qchain status` call had hung, with no timeout. The count window was then about
99 s, not 30 s, and the count check passed with +76 blocks. Every status call now has a 5 s timeout,
and check B fails as "measurement not valid" if either read takes 2 s or more. Two runs after the fix:
ALL PASS, reads 0.03–0.04 s.

## redb at state scale (1M and 10M accounts), the condition before Phase 2

`cargo run --release --example redb_bench -- --accounts N ...` builds, on this machine, the tables Phase
2 would keep:

- per account: address → balance and nonce;
- for a share of accounts, a 1,952-byte public key;
- two Merkle tree nodes per account (35-byte key, 40-byte value).

It then measures block commits (600 account updates and 13,800 tree-node writes, fsynced), random reads,
and reopening after the writer is killed. The data is synthetic; the cache is 256 MiB. Raw output:
`docs/redb-bench-v0.21.0.txt`. Each run was alone on the machine.

| | 1M accounts, keys for 100% | 10M, keys for 20% | 10M, keys for 20%, quick-repair |
|---|---|---|---|
| Bulk load | 54 s | 691 s | 651 s |
| File after the load | 4.37 GB (4,368 B per account) | 10.75 GB (1,075 B per account) | 10.75 GB |
| File fully compacted | 2.31 GB (2,306 B per account) | not run | not run |
| Block commit p50 / p95 / max | 198 / 243 / 284 ms | 258 / 319 / 338 ms | 251 / 309 / 318 ms |
| Random account reads | 578,000 per s | 139,000 per s | 140,000 per s |
| Resident memory | 377 MiB | 300 MiB | 300 MiB |
| Reopen after the writer was killed | 4.1 s (repair) | **115.7 s (repair)** | **0.00 s** |

What this decides:

- **redb is kept for Phase 2, with quick-repair.** (Synthetic tables; for the real
  layout see the next sections.) At 10M accounts a block of 600 updates commits in a
  quarter of a second, with 1 block per second as the budget. Reads stay above 100,000 per second.
  Memory stays at the cache size.
- **Quick-repair (`set_quick_repair`) is required.** Without it, a node that crashes with a 10 GB
  database spends about 2 minutes repairing before it can vote. The commit cost was within noise here.
  The v0.21.0 store uses it for every write transaction.
- **Public keys must not be stored as B-tree values.** Random inserts of 1,952-byte values leave pages
  about half full, so the file is about 2.5x its packed size (5,704 vs 2,306 bytes per account at
  200,000 accounts). Extrapolated, not measured: 10M accounts with every key would need about 57 GB
  unpacked, which did not fit this machine's 33 GB of free disk. So the 10M runs used keys for 20% of
  accounts. Phase 2 will keep public keys write-once in an append-only file (they never change)
  referenced from the account, or measure a better layout first.
- What it proves, on this machine: redb 5.0.1 holds 10M accounts in one file; a block-sized commit
  stays near a quarter of a second at that size; memory follows the cache size, not the account count;
  quick-repair turns a two-minute reopen after a crash into an instant one.
- What it does not prove: a real chain's access pattern (these keys are uniformly random); disks
  slower than this VM's (fsync about 0.1 ms here) or the Windows laptop; durability across power loss;
  speed with RPC readers running at the same time; more than 10M accounts, or 10M that all hold keys;
  anything about RocksDB (not run); the real state layout (the bulk load is synthetic).

## `--state-db` with a large state (2026-12-22)

`cargo run --release --example state_db_bench`, one process, 2-core cloud machine, 64 MiB database cache.
Medians of 100 blocks (40 in the last column).

| | 1M accounts, 200,000 with a key | 1M storage entries of 32 B | 20,000 storage entries of 16 kB |
|---|---|---|---|
| Changed per block | 600 accounts | 4,000 storage writes | 4,000 storage writes |
| Compute the roots on disk and compare | 77 ms | 265 ms | 194 ms |
| Save | 60 ms | 311 ms | 81 ms |
| Write the whole state once | 10.8 s | 8.9 s | 2.5 s |
| Load and check it at a start | 15.4 s | 20.3 s | 9.1 s |

- 4,000 storage writes is near the most a block's gas can buy (5,000 at 20,000 gas each). At 1M entries they
  take about 0.6 s, before executing the block. This matters for step 5.
- Before two changes made here, the first column took 80.7 s to write and 43.8 s to load. The in-memory trees
  are now built at once when a map is new (one hash per node, not one per level for each entry; same
  roots), and accounts are written in tree order.
- The last column was measured before those two changes.

**Live:** 4 validators on the same machine, 380,085 accounts (380,000 added to genesis with
`examples/big_genesis.rs`; more do not fit the 16 MB limit of `genesis.bin`), two with `--state-db`, two
without. 5,056 transfers at 165 tx/s, all four on the same block and tip. Slowest block here 38 ms. Memory 330
MB with the option, 258–276 MB without. After SIGKILL (3 times) the node started from the state on disk and
re-executed no block: load and check 11–13 s, answering after 21–25 s. A node without it re-executed 70
blocks in 2.2 s and answered after 14 s, so on a chain this short the option makes a restart slower.

The table above was measured with the state written in the block's own transaction. "Save" is now on another
thread (next section).

## State on disk only, `--low-memory` (2026-12-22)

`state_db_bench --accounts 1000000 --keys 200000 --blocks 40 [--low-memory 1]`, 2-core cloud machine, 64 MiB database
cache, 600 random accounts changed per block.

| 1M accounts, 200,000 with a public key | In memory | `--low-memory` |
|---|---|---|
| Process memory once the state is there | 731 MiB | **78 MiB** |
| After 40 blocks (its database cache filling) | | 169 MiB |
| Change 600 accounts and compute the root, median / slowest | 21 / 47 ms | 69 / 123 ms |
| Load the state at a start | 11.0 s | under 0.01 s |


**Contract storage**, `--accounts 1000 --storage 1000000 --reads 47000 --writes 4000`, 1M entries of 32 bytes in one contract:

| 1M storage entries | In memory | `--low-memory`, 64 MiB state cache | 512 MiB state cache |
|---|---|---|---|
| Process memory once the state is there | 424 MiB | **78 MiB** | 78 MiB |
| 47,000 random reads (about the most in one block): first | 109 ms | 2.8 to 5.3 s | 2.6 s |
| The same reads again | 162 ms | 2.3 s | 0.8 s |
| 4,000 writes and the roots, median / slowest | 0.27 / 0.38 s, and 0.29 s for the copy on disk | 0.53 / 0.87 s, and 0.05 s | 0.38 / 0.46 s, and 0.24 s (before the last change) |

- 47,000 reads of 16 kB values (20,000 entries): 7 to 10 s with `--low-memory`. What this means: STORAGE.md, "Reads cost
  more than their gas".
- Memory while blocks full of writes come in: 366 to 387 MiB, mostly changes waiting to be written.

For the accounts:

- So it is about three times slower for the accounts part of a block, and that part stays well under the 1 s block
  time.
- Opening `trees.redb` comes on top at a start: under 0.01 s since step 5c, whatever its size (before, redb checked the
  whole file: 0.96 s for 1.1 GB in the page cache).
- **Live**, 4 validators, 380,000 accounts in genesis (none with a key), after 5,056 transfers at 171 tx/s, all on
  the same block: 264 MB in memory, 189 and 190 MB with `--low-memory` (peak 266 MB while the genesis state is built
  at a start). With so few keys most of what is left are caches.

## Two laptops, two countries (2026-12-23, v0.22.0)

`windows/duo-test.bat`: a laptop in Pakistan and one in India on home internet, two validators on each, joined through a
Cloudflare quick tunnel. One real run; all checks on the first laptop passed.

| | Result |
|---|---|
| Blocks / transactions | 498 / 2,051, in 15.7 minutes; 494 blocks in round 0; the friend's validators proposed 244 |
| Time per block | median 1.42 s |
| 2,016 transfers | all final in 51.1 s (39.4 per second) |
| One full block under load (300 transfers, 1.64 MB) | 2.2 to 2.7 s mostly, **once 10.0 s and once 25.1 s** |
| Contract deployed and called | yes |
| The friend's WiFi switched off | no block without him: the chain stopped at block 105, no fork |
| WiFi on again | it went on by itself; 99 s from asking him to switch it on |
| Then 10 minutes without load | 389 blocks, longest wait 5.5 s |
| `db verify --deep` after | no problem on both nodes of the first laptop, and none here on a copy |

- Both sides show block 498 as the last. The friend's side did not run its own check at the end, so his two copies were
  not compared by hash with the first laptop's.
- Not tested: more than two places, a mobile connection, days instead of minutes.

## Two laptops, second test (2026-12-24, v0.24.0)

The same script, another friend's laptop on home internet. All checks passed on both sides, and for the first time his two copies were checked as
well: `db verify --deep` without a problem on all four nodes, the same hash for block 488 and the same state root.

| | Result |
|---|---|
| Blocks | 488 in 17.8 minutes, **only 339 of them in round 0** |
| 2,016 transfers | all final, **in 147.3 s (13.7 per second; the first test took 51.1 s)** |
| Contract deployed and called | yes |
| The friend's WiFi switched off and on | stopped at block 153, no fork; went on by itself, 107 s from asking him to switch it on |
| Then 10 minutes without load | 331 blocks, longest wait 3.2 s |

**Why it was slow: the clocks, not the line.** Block times show that his clock was about 2.4 s ahead. A leader wrote its own clock into its
block, and after a block from the side that is ahead that is a step back, which makes the block invalid. 147 rounds were lost
that way, and leaders made smaller blocks (20 transfers) because lost rounds look like a slow line (AUDIT_PREP F58). Rebuilt with
`tests/slow_link.py`, 20 Mbit/s and 60 ms each way, 2,016 transfers, one run each:

| Far side's clock | v0.24.0 | with the fix (v0.24.1) |
|---|---|---|
| right | 13.4 s | 15.2 s |
| 2.4 s ahead | **139.0 s**, 36 blocks refused | 15.0 s, none |
| 2.4 s behind | not run | 13.3 s, none |
| 10 s ahead | not run | 15.3 s, none |
| 2.4 s ahead, only the near side has the fix | | 15.1 s, none |

The fix has not been tried between two homes yet.

## Slow lines (2026-12-23, cloud machine)

What happened to the two slow blocks above: `tests/slow_link.py` rebuilds the test with two network namespaces joined by one
TCP forwarder with limited bandwidth in each direction and 60 ms delay. Validators 0 and 1 are on one side, 2 and 3 on
the other. 2,016 transfers go to validator 0 (504 at 1 Mbit/s). "v0.23.0" was measured on its code before the version number was raised.
v0.23.0 at 10 and 4 Mbit/s: two runs, both values; otherwise one run.

| Line | | v0.22.0 | v0.23.0 |
|---|---|---|---|
| 10 Mbit/s | All transfers final | **never: the chain stands still for good** | 20.9 s, 25.2 s |
| | Longest wait for a block | – | 3.8 s, 7.2 s |
| | Sent over the line, out / back | 80 MB and more, without end | 21.5 / 2.4 MB, 21.2 / 2.7 MB |
| 4 Mbit/s | All transfers final | not measured to the end | 60.8 s, 60.8 s |
| | Longest wait for a block | | 6.4 s, 19.1 s |
| | Sent over the line, out / back | | 24.1 / 4.3 MB, 25.0 / 4.2 MB |
| 1 Mbit/s, 504 transfers | All final | not run | 89.7 s |
| | Longest wait for a block | | 34.1 s |

- **1 Mbit/s is too little** for a validator under load: blocks still come, but rounds time out, and in one of the runs
  with the same code family not all 504 transfers were final after 150 s.
- **Both sides must be updated.** With v0.22.0 on either side the 10 Mbit/s line stops the chain as before. At 100 Mbit/s
  such a mixed network works (2,016 transfers in 13.6 s with v0.22.0 on the far side).
- An idle block still costs about 168 KB of sending per validator: the votes, 3.3 KB each, are not aggregated.

On one machine without a slow line (`net_bench.py`, as in the first section, 20,032 transfers):

| | v0.22.0 | v0.23.0 |
|---|---|---|
| Throughput | 202.3 per second | 200.9 per second |
| Sent per full block by the validator that takes the transfers in | 10.7 MB | 3.9 MB |
| Sent per full block by each other validator | 9.4 to 9.5 MB | 0.24 to 0.25 MB |
| CPU per validator under load | 21 to 22% of a core | 16 to 20% |
| Highest memory per validator | 149 to 164 MB | 119 to 122 MB |
| Finality latency, idle, median | 1.11 s | 1.02 s |

One run each. The version field says 0.22.0 in both: the number was raised after the measurement. Raw:
`docs/bench-v0.22.0-cloud.json`, `docs/bench-compact-cloud.json`.

## Two hours of load with faults (2026-12-22)

`HOURS=2.05 EVERY=60 RATE=1200 SEED=21 tests/soak.py`, build `ae5fad6`, one 2-core machine that ran builds, other tests and a
fuzzer at the same time. Four validators: two with `--low-memory`, one with `--state-db`, one in memory.

| | |
|---|---|
| Blocks / transactions | 4,778 / 227,030 (182,400 counted transfers, 17,997 token transfers, the rest funding and interrupted rounds) |
| Faults | 83: 23 kills, 12 kills of all four at once, 12 freezes, 12 times down for a minute, 12 damaged state files, 12 normal restarts |
| Failures | **0**. 4,765 blocks compared between all four while it ran, none different |
| All nodes level again after a fault | median 5.4 s, slowest 91 s, without the time to write a damaged state again |
| Damaged state files | 6 found only when the record was read, minutes later: exit 3, started again |
| Writing the state again (a node without a snapshot executes its whole chain) | 58 s at block 1,466; 137 s at block 3,733 |
| Blocks that waited for the state writer | none |
| Largest process memory | 337, 324 (`--low-memory`), 288 (`--state-db`), 375 MiB (in memory). The state is small here, so this shows caches, not the saving |
| `db verify --deep` afterwards | all four clean, same state root; the state on disk equals the re-executed one |

- Rate about 30 transactions a second, limited by the test. It is not a speed test.
- An earlier run of one hour (137,824 transactions, 26 faults) was stopped because the test itself was wrong: it counted a
  node that found its damaged file after more than a minute as a failure. Its four chains verified clean.
- Not covered: Windows (see below), several machines, days instead of hours, a large state.

**On the Windows laptop** (2026-12-23, build `22b9842`, `windows/state-db-test.bat`): 24 of 24 checks passed. New chain of
three validators, one with `--state-db`, one with `--low-memory`, one in memory: transfers, a contract, 5 kills of the
`--low-memory` one, then 300 random bytes of its `trees.redb` changed while it was down. It found the damage at the
start, wrote the state again and was level with the others; `db verify --deep` clean for all three. The 32 storage
unit tests passed too, among them the files damaged in 400 ways.

| `state_db_bench` on the laptop | 200,000 accounts, 600 changed per block | 200,000 entries, 4,000 written per block |
|---|---|---|
| New state and root per block, `--low-memory` (median, slowest) | 45 ms, 97 ms | 248 ms, 469 ms |
| Passing it to the writer (median, slowest) | 58 ms, 112 ms | 45 ms, 72 ms |
| Blocks that waited for the writer | none | none |
| Slowest write by the other thread | 0.9 s | 4.3 s, of which one sync took 3.4 s |
| Opening `trees.redb` | 0.04 s (0.14 GB) | 0.07 s (0.29 GB) |
| 47,000 random reads | not run | 0.74 to 0.87 s, 16 to 19 µs each |

- The reads are of a small state whose records mostly fit the cache. They do not settle the price of reads (O26).
- The chain was small (41 blocks), and memory was not measured: the benchmark can only read it on Linux.

**Signatures of a block on several cores.** A block's transaction signatures are now checked in parallel before it is
executed; nothing about what is accepted changes. Same chains, build before and after, on 2 idle cores:

| `db verify --deep` | One after the other | In parallel |
|---|---|---|
| 4,778 blocks, about 48 transactions each | 108.3 and 103.5 s | 97.2 and 79.3 s |
| 147 blocks, about 150 transactions each | 10.7, 7.3 and 8.7 s | 6.2, 6.1 and 6.7 s |

The gain should be larger with more cores (at most 8 are used); that was not measured.

**Fuzzing at the same time**, one process each: `state_tree` 208,275 inputs in 50 min, `contract_exec` 9,675 in 60 min,
`state_machine` 30,264 in 60 min. No crash. These ran on builds before the parallel signature check; with it, `state_machine` 8,470 inputs in 13 min and
`contract_exec` 1,866 in 8 min, no crash.

**The last release and this build in one network:** 25 minutes, 32 faults, 964 blocks, val3 running the released v0.21.3
(`B3=`), the others build `22b9842`: no failure, no block differs, all four chains re-executed clean, each by its own build.

## Small servers: 512 MiB for each validator (2026-12-23)

`tests/small_memory.sh`: four validators on one 2-core machine, each held to 512 MiB by a cgroup (file cache included, no
swap), 380,003 accounts in genesis, 5,056 transfers, both `--low-memory` nodes killed and started again, 5,056 more.

| Process memory, MiB | Normal (two nodes) | `--low-memory` (two nodes) |
|---|---|---|
| After the first start | 216, 218 | 110, 110 (peak 266: the genesis state is built in memory once) |
| After the first load | 262, 253 | 201, 201 |
| After the kill and restart | not restarted | 43, 43 (peak 212 while loading) |
| After the second load | 293, 297 | 136, 138 (peak 212) |

None was stopped by the memory limit, all four ended level, `db verify` clean, about 125 transactions a second.
Not covered: a real server, 2 to 4 GB with a state that fills it, contracts with much storage under such a limit.

## Does a block wait for its state? (2026-12-22)

`state_db_bench --pace 1000`: a block a second for 60 seconds, 200,000 entries stored at the start. "Block's own
sync" is 8 KiB appended to a file and synced before the state, standing in for the block log.

| Windows laptop (NVMe SSD) | 600 account updates per block | 4,000 storage writes per block (two runs) |
|---|---|---|
| **Before** (state in the block's transaction, blocks as fast as they go): save, median | 93 to 109 ms (three runs) | 388 to 512 ms (five runs) |
| Before: slowest save | 273 to 3,108 ms | 682 to 5,545 ms |
| **Now:** compute and compare the roots, median / p95 / slowest | 38 / 74 / 81 ms | 212 / 368 / 667 and 237 / 374 / 534 ms |
| Now: waiting for the state to be written | 0 ms | 0 ms |
| Now: writing it, other thread, median / slowest | 335 / 410 ms | 1,333 / 2,173 and 1,799 / 7,348 ms |
| Now: slowest single sync of the state | 238 ms | 926 and 6,616 ms |
| Now: block's own sync, median / slowest | 2.6 / 9 ms | 3.3 / 10 and 4.2 / 147 ms |

- In the last run the disk took 6.6 s for one sync, and no block waited for it.
- With blocks as fast as they go (no pause), the same 4,000 writes: slowest block here 0.94 s, slowest sync of the
  block's own 8 KiB 1.16 s, both while the state was being written. A disk kept busy like that does delay blocks.
- Cloud machine, 600 updates, a block a second: roots 47 ms median, 66 ms slowest; no waiting.
- One write now covers up to 16 blocks, so records changed by several of them are written once: 60 blocks of 600
  updates wrote 102 MB in 4 writes.

## Phase 2 state storage, 16 accounts per record (2026-12-22, current)

The layout below this section stored every tree node and account as its own record. Profiling it at 1M
accounts showed where the time went: a block of 600 updates rewrote 6,684 nodes and sent 20–24 MB to disk,
with a 64 MiB or a 1,000 MiB cache alike. Now every subtree of at most 16 entries is one record and the
hashes inside it are recomputed when read. State roots are the same.

`statedb_bench --phase load`, then `--phase run` in a new process; 200 blocks of 600 updates, keys for 20%
of accounts, 256 MiB database cache, 2-core cloud machine.

| | 200,000 accounts | 1M | 10M | 10M, process limited to 1 GB of memory, cold cache |
|---|---|---|---|---|
| Database after the run | 0.08 GB | 0.57 GB | 2.85 GB | 2.85 GB |
| Read the accounts and compute the root, p50 / p95 / max | 62 / 86 / 99 ms | 58 / 102 / 113 ms | 166 / 265 / 403 ms | 184 / 262 / 473 ms |
| Save the block durably, p50 / p95 / max | 36 / 46 / 73 ms | 61 / 79 / 90 ms | **127 / 158 / 746 ms** | **132 / 156 / 309 ms** |
| Tree nodes / account records written per block | 3,025 / 589 | 4,404 / 597 | 6,424 / 599 | 6,423 / 599 |
| Sent to disk per block | 6.9 MB | 12.4 MB | 22.4 MB | 22.2 MB |
| Reads with every hash on the path checked | 20,253 per s | 20,168 per s | 7,640 per s | 5,448 per s |

- **10M accounts now fit the 1 s block time:** about 0.3 s in all at p50, also with less memory than the
  database is large. A third 10M run gave 140 ms and 119 ms.
- **The earlier 1,373 ms at 10M is not a fair "before".** That run loaded and measured in one process, which
  still held the load's 4,000 MiB cache, so the system had little memory left for the file. The old layout
  was not measured again at 10M the new way. At 1M, measured the same way apart from the cache size, saving
  a block went from 109–114 ms to 61–65 ms and the database from 1.14 GB to 0.57 GB.
- Cost: computing the root takes longer on small states (62 ms at 200,000 accounts, was 29 ms), since up to
  16 entries are hashed again for each one that changes.
- Records of 8 and 32 entries were tried at 1M: saving took 85 and 56 ms, computing the root 75 and 87 ms.
- With `--check` at 1M accounts the root equals the in-memory tree's after 200 blocks.
- Inner nodes are still most of what is written. Grouping them too would cut it further; not needed now.
- Not measured: accounts used unevenly, as real chains do; contract storage; slower disks; Windows; reopening
  after a kill.

## Phase 2 state storage, first layout (2026-12-22, replaced)

`cargo run --release --example statedb_bench`: the real tree, account records and key file of
`src/statedb.rs`, 200 blocks of 600 account updates each, 256 MiB database cache, on the 2-core cloud
machine. Synthetic accounts, uniformly random. The node does not use this code yet.

| | 200,000 accounts | 1M | 10M |
|---|---|---|---|
| Accounts with a public key | 100% | 100% | 20% |
| Database | 0.29 GB | 1.14 GB (1,141 B per account) | 6.45 GB (645 B per account) |
| Key file | 0.39 GB | 1.95 GB | 3.91 GB |
| Read the accounts and compute the root, p50 / p95 / max | 29 / 33 / 37 ms | 44 / 49 / 70 ms | 143 / 162 / 178 ms |
| Durable commit, p50 / p95 / max | 60 / 65 / 71 ms | 119 / 199 / 537 ms | **1,373 / 1,783 / 2,146 ms** |
| Tree nodes written per block | 5,286 | 6,684 | 8,681 |
| Reads with every hash on the path checked | 44,346 per s | 16,075 per s | 5,058 per s |
| Root equals the in-memory tree's | yes | yes | not checked (memory) |
| Bulk load | 6 s | 44 s | 5,789 s (4,000 MiB cache) |

- **At 10M accounts this layout is too slow:** the commit alone is over the 1 s block time. The synthetic
  tables in the section above gave 0.25 s for the same size, so they were not a good stand-in for the real
  tree. The likely cause is that the nodes on a changed path lie on many different pages, more than the
  cache holds; this was not profiled.
- The key file does what it was meant to: 1,952 bytes per key, no half-empty pages.
- Not measured: a node's memory with this storage (the figure of the 10M run includes the load's larger
  cache); reopening after a kill; other disks; Windows. A first 10M run with a 256 MiB load cache was
  stopped by its 90-minute limit before any block was timed.

## The draft of protocol 5 (v0.29.0)

Cloud workspace, 2 cores, unless it says otherwise.

**A block with nothing but reads of storage**, 100 M gas, state on disk as with `--low-memory`, file in the page cache (`full_block_of_reads`). Each reads as many random entries as its gas buys and asks to see one byte of each:

| Entries | Protocol 3: in memory / from disk / again | Protocol 5: in memory / from disk / again |
|---|---|---|
| 1,000,000 of 32 bytes | 0.29 s / **2.9 s** / 1.2 s | 0.16 s / **0.46 s** / 0.05 s |
| 20,000 of 16 kB | 0.10 s / **4.0 s** / 3.9 s | 0.01 s / **0.21 s** / 0.18 s |

A leader has 3 s for its proposal, so under protocol 3 such blocks can cost validators with their state on disk their rounds, and under protocol 5 not on this machine.

**Time for each unit of gas** (`gas_benchmark`, two runs):

| Slowest cases | Protocol 3 | Protocol 5 |
|---|---|---|
| a loop of `call_indirect` | 1.69 ns | 1.24 ns |
| a loop of `call` | 1.41 to 1.44 ns | 1.10 ns |
| `memory.copy` of 64 kB | 1.35 to 1.37 ns | 1.33 ns |
| a contract compiled for the first time | 1.22 ns | 0.62 ns |
| **the slowest full block** | 0.17 s | 0.13 s |

The same on the Windows laptop (2026-12-26, v0.30.1, `windows/gas-benchmark.bat`, one run, testnet stopped):

| Slowest cases | Protocol 3 | Protocol 5 |
|---|---|---|
| a loop of `call_indirect` | 3.76 ns | 2.72 ns |
| a loop of `call` | 3.45 ns | 2.66 ns |
| `i64.div`, the slowest other instruction | 2.80 ns | 2.04 ns |
| `memory.copy` of 64 kB | 2.27 ns | 1.99 ns |
| a contract compiled for the first time | 4.62 ns | 1.37 ns |
| **the slowest full block** (100 M gas), of loops / of compiling | 0.38 s / 0.46 s | 0.27 s / 0.14 s |

The slowest full block takes 0.27 s instead of 0.46. Calls are still the slowest case. Division costs the same gas under both, so 2.80 and 2.04 show how much single runs on this laptop differ.
The root of 1,000,000 accounts with 300 changes takes 8 ms, by the rules of protocol 2 it was 291 to 301 ms.

**More validators** (`tests/validators_bench.py`, a minute each, empty blocks, everybody connected to everybody; protocols 3 and 5 give the same within a few percent). All of them ran on these two cores, so the time for a block shows the machine, and
bytes and processor time are what each validator would need on its own:

| Validators | Sent by each, for each block | At a block a second | On a quiet chain (30 s) | Processor time of each, for each block | A block | Seconds for a block here |
|---|---|---|---|---|---|---|
| 4 | 0.17 MB | 1.4 Mbit/s | 0.5 GB a day | 8 ms | 27 kB | 1.0 |
| 10 | 1.4 MB | 11 Mbit/s | 4 GB a day | 28 ms | 67 kB | 1.1 |
| 20 | 5.8 MB | 46 Mbit/s | 17 GB a day | 81 ms | 134 kB | 1.6 to 1.7 |
| 30 | 11 MB | 88 Mbit/s | 32 GB a day | 138 ms | 201 kB | 2.7 |

What grows is the passing on: each node sent every vote, every proposal and every final block once to every peer, whether the peer had it or not.

**The same with v0.30.0**, which sends them only where they are missing (`src/routes.rs`; no rule, so also on running chains). Two cores, a minute each after a minute to settle:

| Validators | Sent by each, for each block | Before | At a block a second | On a quiet chain (30 s) | Processor time of each, for each block | A block | Seconds for a block here |
|---|---|---|---|---|---|---|---|
| 4 | 0.040 MB | 0.17 MB | 0.3 Mbit/s | 0.1 GB a day | 10 ms | 27 kB | 1.0 |
| 10 | 0.15 MB | 1.4 MB | 1.2 Mbit/s | 0.4 GB a day | 19 ms | 67 kB | 1.1 |
| 20 | 0.37 MB | 5.8 MB | 3.0 Mbit/s | 1.1 GB a day | 38 ms | 134 kB | 1.4 |
| 30 | 0.76 MB | 11 MB | 6.1 Mbit/s | 2.2 GB a day | 65 ms | 168 kB | 2.0 |

With 30 validators on two cores the blocks carried about 25 of the 30 votes (168 kB instead of 201): the machine did not get to all of them in the second before the next block. That is this machine; with 20 all were in.

`tests/routes.py`, six validators, each with an address of its own: 68 kB for each validator and block when all are connected (460 kB when everything goes to everybody). After all connections but those of a line 0-1-2-3-4-5
were cut without warning, three more blocks were final everywhere after 8 s (3 s the old way), and then blocks took 1.2 s, all in round 0. A validator that sent two votes to two different nodes was slashed after 1 s.

## Earlier measurements (other machines)

- Windows laptop (Ali's, v0.17, Dec 2026): 100,000 transfers at **96.6 tx/s** end to end, 4 validators on
  the laptop.
- Windows laptop (v0.19.0): gas benchmark, worst cases `call` 4.1 ns/gas, uncached compile 4.4,
  `call_indirect` 3.5, other instructions 1.4–2.3; a full 100 M-gas block about 0.4 s; state root at 1 M
  accounts 7.1 ms (protocol 3) vs 268 ms (protocol 2). See AUDIT_PREP.md O11.

These were also single-machine networks.

## Fault tests (same harness)

`sudo python3 tests/net_faults.py`, v0.19.2, 14/14 checks passed in each of two runs (the second on the
final build with `fips204` 0.5.1; where they differ both values are shown):

| Scenario | Result |
|----------|--------|
| 2 vs 2 split for 60 s | no finality on either side, no conflicting tips; after the split heals, all 4 finalize again in 5.2 s / 6.2 s (46–49 s before the v0.19.2 heartbeat) |
| one validator isolated for 30 s | the other three finalized +16 / +17 blocks; it caught up 0.1 s / 1.0 s after heal (10–11 s before) |
| `kill -9` of one validator, restart after 15 s | the other three +5 / +9 blocks in 15 s while it was down; it rejoined in 1.0 s / 1.1 s |
| rolling restart of all four | finalizing throughout; heights equal after |
| accountability | no double-sign, no slashing or jailing; stored chains byte-identical (696,732 / 730,898 bytes compared) |

Not covered by any test yet: real WAN latency and jitter, a week-long run, more than 5 validators,
disk-full or clock-skew faults on a real machine.
