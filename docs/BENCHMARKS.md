# Benchmarks (v0.19.2 and v0.20.0)

Every number here was measured and the raw output is kept next to this file. None of it is a claim about
a network of separate machines: **all four validators and the load client ran on one 2-vCPU machine**, so
network latency between validators was ~0 and the processes shared two cores. The multi-machine
measurements are part of the public-testnet plan (TESTNET_PLAN.md, steps 2, 4 and 7) and have not been
done yet.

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
