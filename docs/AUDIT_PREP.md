# Pre-audit review (v0.15.0 – v0.29.0)

An internal review done before engaging an external auditor. It is **not an audit**: it was done by the
same team that wrote the code, in one pass, and it will have missed things. Its purpose is to remove the
cheap findings so an auditor's time goes to the hard ones, and to list honestly what is still open.

Scope: all Rust in `src/` (consensus, state transition, smart contracts, transport, storage, HTTP API,
anchoring, SPV), the contract SDK and examples (`contracts/`), the browser wallet (`wallet-src/`), and
dependencies (`cargo audit`).

## Fixed in v0.15.0

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F1 | Dependencies | `serde_json` 1.0.154: RUSTSEC-2026-0650 (stack overflow on untrusted input), -0649, -0659 | Updated to 1.0.157 | `cargo audit` |
| F2 | Dependencies | `curve25519-dalek` 4.1.3: RUSTSEC-2026-0620 (AVX-512 scalar multiplication bug) | `x25519-dalek` 3 / `curve25519-dalek` 5.1; X25519 is standard, so v0.14 and v0.15 nodes still agree on keys | handshake tests, live networks |
| F3 | Transactions | **Transaction id malleability.** The id hashed the whole transaction including the optional, unsigned public key, so any relay could add or strip the key and change a pending transaction's id (breaks tracking by id; two ids for one payment in the mempool) | id = SHA3(`"qchain/txid/v2"` ‖ signed body ‖ signature); wallet updated to match | `tx_id_ignores_the_unsigned_public_key`; wallet interop checks wallet id = node id |
| F4 | Slashing | **Evidence window off by one.** Evidence was accepted up to exactly `UNBOND_BLOCKS` after the offence, but by then `begin_block` had already released coins the offender started unbonding at the offence height, so they escaped the slash | Window is now strictly less than `UNBOND_BLOCKS` | `evidence_window_ends_before_unbonding_releases` |
| F5 | Slashing | **Self-report.** An equivocating validator could submit its own evidence and receive the 10% reporter reward | Evidence from the offender's own address is refused (a different address controlled by the offender still can: the reward is a design parameter, see O2) | `evidence_rules` |
| F6 | Consensus | **Header time unbounded into the future.** Times may not decrease, so one leader could set a far-future time and force every later block to carry it | Voting policy (not a validity rule, so history still syncs): a node does not vote for a proposal more than 15 s ahead of its clock | live 4-validator scripts |

| F7 | Networking | **Inbound slot race.** The inbound-connection cap was checked before spawning a thread but counted inside it, so a burst of connections could all pass the check | The slot is reserved before the thread starts (v0.15.1) | live scripts |
| F8 | Networking | **One host could take every inbound slot.** No per-IP limit, and each slot is held through a 10 s handshake timeout | At most 8 inbound connections per IP address, handshakes included; loopback exempt for local tools (v0.15.1) | 12 raw connections from one IP: 8 kept, 4 closed |
| F9 | HTTP API | Faucet memory of addresses and IPs grew forever | Entries are dropped once their cooldown has passed (v0.15.1) | |

## Fixed in v0.16.0

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F10 | Dependencies | (was O1) `bincode` 1 unmaintained (RUSTSEC-2025-0141) and it defined the consensus encoding | Replaced by `src/codec.rs`, ~400 lines of our own serde code that writes the same bytes bincode 1 wrote (fixed-width little-endian, u64 lengths, u32 enum tags). Decoding is strict: trailing bytes, bad tags, bad UTF-8 and lengths longer than the remaining input are refused, so a hostile length cannot force a large allocation. Same bytes means same hashes and signatures: existing chains, wallets and Bitcoin anchors stay valid. `cargo audit` is now clean | golden vectors recorded from bincode itself; a real chain written by v0.15.1 (`tests/fixtures/chain-v0.15.1`) decodes, re-encodes byte-for-byte and replays to the block hash anchored on Bitcoin testnet4; strictness and hostile-length tests |
| F11 | Economics | (part of O2) Zero-fee transactions were relayed, so spam cost nothing | Relay policy `MIN_RELAY_FEE = 1`: the mempool refuses transactions paying less. A policy, not a validity rule, so old blocks stay valid. Evidence and unjail are exempt (never price a reporter or a jailed validator out); the node's faucet pays the fee like anyone else. Wallet, CLI and load tools already used fee 1 | `relay_fee_policy`; live scripts |
| F12 | Scale | (part of O5) No cap on the number of validators: every staker with enough stake joined the set, so per-block work (vote checks, downtime accounting) and certificate size grew without bound | `MAX_ACTIVE_VALIDATORS = 100`. The active set is the 100 eligible validators with the most stake (ties to the lower address), kept in address order so leader selection is unchanged. Only active validators vote, count toward the 2/3, or are checked for downtime; a vote from an eligible-but-inactive validator makes a certificate invalid | `active_set_is_capped_by_stake` (103 validators, certificate with an outside vote refused, outsiders never jailed for downtime), `active_cap_ties_go_to_the_lower_address` |

Also new since the last tagged review: Bitcoin confirmation proofs (`src/spv.rs`, v0.14), with tests against
real Bitcoin data and an independent Python encoder.

## Fixed in v0.17.0 (protocol 2: new rules for new chains, old chains keep theirs)

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F20 | Scale | (O5) Every block paid each of the proposer's delegators one by one | Reward index: a block raises the validator's index; delegations are paid when they change or claim (`ClaimRewards`). Owed rewards sit in a reward pool counted in the supply | `protocol2_reward_index_matches_protocol1_payouts` (300 coins per block either way, up to rounding); `state_machine` fuzz target checks that owed ≤ pool and the supply identity under both protocols |
| F21 | Consensus | (R5) A run of 10 hostile proposers could jail and slash an honest validator by leaving its signature out | Jail after more than 50 missed of the last 100 blocks | `protocol2_downtime_window` (10 left out in a row: not jailed; offline: jailed) |
| F22 | Consensus | (R6) A validator that just joined was charged a miss for a block it could not sign | Downtime is counted against the set that signed the previous block | `protocol2_downtime_window`; live scripts |

The rule set is fixed in `genesis.bin` (protocol 1: the old format, so every existing chain and the
Bitcoin-anchored testnet4 checkpoint replay unchanged; protocol 2: the old fields plus the protocol
number). Protocol-1 state roots do not include the new fields. `qchain init` creates protocol-2 networks;
`--protocol 1` keeps the old rules.

## Fixed in v0.16.3

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F17 | P2P | (O3) One host could make a node sign handshakes as fast as it could connect | Per-IP token bucket (burst 6, then one every 2 s) checked before any work, and at most 32 inbound handshakes in progress; loopback exempt | `handshake_rate_limit_per_ip`; live scripts |
| F18 | HTTP | (O6) Account history scanned the whole chain on the node's consensus thread for every request; one-thread server; any web page could make visitors' browsers call the faucet (spending it from each visitor's IP) | Address index and a recent-transactions list kept as blocks commit; 4 server threads; 20 requests/s per IP (burst 60, loopback exempt); POSTs with an `Origin` of another host refused; CORS header on GET only | `api_rate_limit_per_ip`; checked with curl (cross-site faucet POST refused, same-host accepted) |
| F19 | Keys | (O7) `init` and `keygen` wrote unencrypted seeds unless `--encrypt` was given | Encrypted by default; without a passphrase they refuse to run; `--plaintext` only for throwaway test networks (all test scripts use it) | checked by hand |

## Fixed in v0.16.2 (internal review, see REVIEW_v0.16.2.md)

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F13 | P2P | **Critical: one `GetBlocks { from: u64::MAX }` from any peer crashed the node** (integer overflow with overflow checks on) | `sync_range()`: checked conversion, saturating arithmetic | `sync_range_is_safe_for_any_peer_value`; proof of concept before/after |
| F14 | Economics | 1-coin delegations made every block's payout loop longer at almost no cost | `MIN_DELEGATION = 1,000` (consensus rule, new delegations only) | `delegation_minimum` |
| F15 | P2P | Addresses gossiped by a peer could hold all 16 outbound slots forever | a learned address frees its slot after 10 failed dials in a row; seeds kept | live scripts |
| F16 | HTTP | Wallet page could be framed (clickjacking) | `X-Frame-Options`, CSP `frame-ancestors 'none'`, `nosniff` | checked with curl |

Open from the same review (details in REVIEW_v0.16.2.md): R5 proposer can omit precommits beyond 2/3
and jailing counts 10 consecutive misses (Medium; needs a consensus change), R6 one unavoidable miss for
a newly active validator, R7 leader selection seeded by the previous block hash, R8 nodes dial private
addresses gossiped by peers.

## Added in v0.18.0 (protocol 3: smart contracts)

New attack surface: WebAssembly contracts run by every validator (`src/vm.rs`, `apply_contract_tx` in
`src/chain.rs`, spec §16). A contract result that differs between two validators stops finality (they
compute different state roots); a contract that crashes the node process stops every validator at once.
Design choices made for that:

- **Interpreter as a consensus dependency.** wasmi 2.0.6, pinned with `=`. Fuel = gas, so its fuel
  table is part of the protocol; `gas_costs_are_pinned` fails if any cost moves. Upgrading wasmi is a
  protocol change.
- **Determinism.** Eager compilation (lazy compilation charges translation fuel to the first caller, so
  cost would depend on history); no floats (NaN bit patterns can differ between CPUs), no SIMD, threads,
  64-bit or multiple memories, tail calls or start functions; errors in receipts are our own fixed
  strings, not engine messages; receipts are in the state root.
- **Bounded work.** Gas per transaction (20 M) and per block (100 M, counted from gas limits before
  anything runs), code 64 KiB, input 16 KiB, contract bytes per block 1 MiB, memory 1 MiB, call depth
  256, events, payouts and return values capped. The mempool does not run contracts (validity does not
  depend on what the code does), so pending transactions cost no VM time; a failing contract still pays.
- **Isolation.** A contract sees only its own storage and balance. No calls between contracts, so no
  re-entrancy in this version.
- **All-or-nothing failure.** Storage writes are journaled and undone, payouts are applied only after
  success, coins sent with a failed call go back. Checked by unit tests and the `contract_exec` fuzz target.

| # | Area | Finding | Fix | Test |
|---|------|---------|-----|------|
| F23 | Contracts | **A contract could crash every node.** wasmi's default instruction dispatch chains handlers as tail calls and relies on the optimizer to turn them into jumps. In a debug build a contract running a plain loop overflowed the native stack and aborted the process (found by our own hostile-module test during development, before any release). Whether a release build is affected depends on what the optimizer does on that target; safety must not depend on it | wasmi built with `portable-dispatch` (an interpreter loop), in every build | `hostile_modules_fail_cleanly` (endless loop, deep recursion, memory abuse, bad pointers, …) passes in debug and release builds; `contract_exec` fuzz target |

| F24 | Contracts / DoS | (gas benchmark, v0.18.1) Calling a contract no node had compiled recently cost 20,000 gas but about 1.3 ms of compilation (64 ns per gas, 30x the slowest instruction loop), so a block of calls to many large contracts could take seconds | Every call pays 16 gas per byte of the callee's code (charged always, so the cost does not depend on a node's cache); calls and indirect calls cost 3 and 6 fuel; block gas 100 M | `gas_benchmark` (ignored test): worst case about 2 ns per gas |
| F25 | State root | (fuzzing, v0.18.1, before any release) A Merkle tree whose change list had been dropped (protocols 1 and 2 do not use the trees) stayed out of step if the trees were later used; only reachable by changing a state's protocol, which a chain never does | A tree whose changes were dropped is rebuilt from its map when its root is next needed | `state_machine` fuzz target (checks incremental root = root from scratch after every step); `tmap_root_tracks_every_kind_of_change` |

v0.18.1 also adds calls between contracts (a transaction-wide ledger of coin movements, storage undo
log and event list, undone to a checkpoint when a callee fails; no re-entrancy; depth 8) and the
Merkle state root (`src/smt.rs`; incremental, checked against a from-scratch rebuild after every
block in all scenario tests and fuzz targets, and against an independent JavaScript implementation in
the conformance vectors).

Not done for contracts (see also O11–O14): an outside review of the gas table against worst-case host
function and instruction costs, a benchmark of the slowest valid block, and a long fuzzing run.

## Fuzzing (v0.16.1)

Coverage-guided fuzzing with libFuzzer (`cargo fuzz`, AddressSanitizer, overflow checks on) of every place
the node reads data it does not control. Targets are in `fuzz/fuzz_targets/`; `fuzz/run-all.sh` runs them all
(`SECS` per target). Seed inputs are real data: blocks and genesis of the v0.15.1 chain fixture, and the
Bitcoin testnet4 anchor transaction with its proof and headers.

| Target | What it attacks | Property checked | Executions (Dec 14–15, 2026) | Result |
|---|---|---|---|---|
| `codec_decode` | every type decoded from peers, disk or HTTP (`Msg`, `Block`, `Tx`, `TxBody`, `Header`, `Vote`, `Evidence`, `Genesis`, `State`) | no panic or large allocation; anything that decodes re-encodes to the same bytes (one value, one encoding) | 4,748,400 | 0 crashes |
| `spv_verify` | Bitcoin SPV proof checking: transaction, merkle block, headers, header text file | no panic; a merkle block that parses re-serializes to the same bytes | 18,272,159 | 0 crashes |
| `anchor_parse` | Bitcoin transaction / OP_RETURN parsing, anchor payloads, checkpoint files | no panic; a parsed payload round-trips | 32,489,285 | 0 crashes |
| `state_machine` | random sequences of up to 64 transactions (all kinds, wrong nonces and fees, huge amounts) and block boundaries (rewards, unbonding release, downtime) over 8 accounts, 4 validators; signatures skipped | a refused transaction or block leaves the state byte-for-byte unchanged; supply = genesis + minted − burned; each validator's `delegated` = sum of its delegations ≤ its stake; no zero-amount entries | 219,593 | 0 crashes |
| `p2p_handshake` | the encrypted handshake over real loopback TCP: hostile initiator (raw and framed messages) and hostile responder | no panic, no hang, no session completed without a valid signature | about 1.07 million (one run cut by a machine restart, then resumed from its corpus) | 0 crashes |

`backup_read` (v0.24.0) reads any bytes as a backup file: no panic; blocks linked; what is accepted is written again to the
same bytes. Its first run found one flaw before any release: a genesis with an impossible supply made the reader panic instead of
giving an error (`an_impossible_genesis_is_refused`; the input is in `fuzz/seeds/backup_read/`). After the fix 601,722 executions in
three minutes, 0 crashes.

**Longer run (v0.17.0, Dec 15, 2026):** each target about 25 minutes on both cores (`-fork=2`), seeded
with the earlier corpora; `state_machine` now covers both protocols, including the reward index and the
downtime window. 0 crashes, 0 timeouts, 0 out-of-memory:

| Target | Executions | Code paths (cov) |
|---|---|---|
| `state_machine` | 185,232 | 2,481 |
| `codec_decode` | 4,753,766 | 2,392 |
| `p2p_handshake` | 3,423,453 | 1,825 |
| `spv_verify` | 80,956,135 | 698 |
| `anchor_parse` | about 97.6 million (stopped after 18 of its 25 minutes by the session's time limit) | 652 |

**Contracts (v0.18.0):** `contract_exec` deploys arbitrary WebAssembly (seeded with the three example
contracts) and runs random call sequences against the examples; it checks no panic, refused
transactions change nothing, the supply identity, that a failed contract changes only the sender's fee
and nonce, and that running a transaction twice from the same state gives the same state root. First
run: 9,169 executions in 5 minutes (each runs contracts with up to 12.8 M gas, twice), 0 crashes.
v0.18.1 adds a dripper that calls the token to its fixture, and both `contract_exec` and
`state_machine` (now all three protocols) check after every step that the incremental state root
equals one rebuilt from scratch. That check found F25 within 42 executions; after the fix,
`state_machine` 6,864 and `contract_exec` 2,565 executions (5 minutes each), 0 crashes.
Since v0.25.0 it also has three people using a QTS-1 token; the balances must add up to the supply (2,295 executions in 90 s, 0 crashes; a planted
error was found after 649). Since v0.26.0 also a multisig with a thief and a time lock (2,559 executions in 4 minutes, 0 crashes; planted errors in
each were found by the seeds). Since v0.27.0 also an escrow, a collection and an exchange (1,444 executions in 8 minutes with
other tests running, 0 crashes). These check the accounts, not who may do what: of 29 bugs planted in the three contracts the seeds alone found 9, the unit tests all.

About 187 million executions in total before v0.18. Still short of what an auditor would run (days), and
`state_machine` remains the slowest target (every step re-encodes the state to check that refused
transactions change nothing).

Check that the harness can find bugs: a supply bug planted in the transfer code (one extra coin credited
on transfers above 500,000) was caught by `state_machine` within seconds, then removed.

Limits: about 12 minutes per target on 2 CPU cores, which finds shallow bugs, not deep ones; an auditor would
run for days. `state_machine` skips ML-DSA signatures (it tests the accounting) and does not cover
multi-round consensus; consensus is covered by the unit tests and the live Byzantine network scripts.

## Internal review v0.19.2: whole repository, live-network attacks and fault tests

Each finding below was reproduced on a live 4-validator network before it was fixed, and the same
scenario was re-run after the fix (numbers in `docs/BENCHMARKS.md` and `RELEASE_NOTES.md`). None of the
fixes changes a consensus rule or the wire format: v0.19.1 and v0.19.2 nodes run the same chains together.

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F26 | **Critical** (joining and recovery) | Sync | A sync reply was capped at 200 blocks, not by size. After a 20,032-transfer load (blocks ~1 MB), the reply was over the 16 MiB frame limit: a fresh node synced 400 blocks and then looped disconnect/reconnect (~120 times in 45 s) without progress. No new validator could join a chain that had carried load; a validator that fell behind under load could not catch up. | `sync_reply`: at most 8 MiB per reply (always at least two blocks, the second carries the first's certificate; two of the largest possible blocks still fit a frame); the receiver asks again while it makes progress. | `sync_replies_fit_one_frame_and_reach_the_tip`; live: reply of 28 blocks / 8.0 MB, observer synced to the tip with 0 disconnects |
| F27 | **High** (was O14, rated Low) | Contracts / P2P / HTTP | Read-only calls ran on the consensus thread with 5 M gas each (~8 ms). Clients that stayed under the per-connection rate limit (no ban) stopped finality: 40 blocks per 40 s before, 1 block per 40 s during, from 6 connections to each of 3 validators. | Views run on two worker threads on an O(1) state snapshot (`ViewSnapshot`), bounded queue (else "busy"); rate-limit cost of a `View` is 10 tokens, `GetBlocks` 20, `GetValidators` 5. | live: the same attack left finality at the baseline (29 blocks / 30 s) and got all 18 connections banned; 18 connections under the new limit had all views answered at the baseline rate |
| F28 | **High** (onboarding) | Genesis | `fetch-genesis` printed the genesis hash but did not check it; over plain HTTP whoever answered could hand a joiner another chain. | `--sha3 <hash>` refuses a mismatch and saves nothing; without it a warning is printed. (`deploy/setup-node.sh --genesis-sha3` already checked.) | `testnet-public.sh`: wrong hash refused, right hash accepted |
| F29 | **Medium-High** (liveness) | Networking | A connection that dropped packets (partition, broken link) was never detected (no read timeout, no keepalive); it stayed "connected" until TCP retransmission recovered. After a 60 s 2 vs 2 split, finality took 46–49 s to resume; a validator crash right after a heal halted progress (1 block in 15 s) because the healed validator's links were still stalled. | Heartbeat: a node peer quiet for 5 s is sent `GetStatus` (every version answers it), one silent for 15 s is dropped and redialed; socket write timeout 20 s. | `tests/net_faults.py` (new, 14 checks): heal 5.2 s, catch-up 0.1 s, crash scenario +5 blocks in 15 s; all pass |
| F30 | Medium | Networking / HTTP | Per-IP limits (HTTP rate limit, faucet, inbound connections, handshakes) counted each IPv6 address separately; one /64 is 2^64 addresses. | Limits count IPv6 per /64 (`api::limit_key`); IPv4-mapped counts as IPv4. | `ipv6_limits_count_per_64` |
| F31 | Medium | Networking | A frame header announcing 16 MiB made the node allocate 16 MiB before any of it arrived (128 connections: 2 GiB). | Buffers grow as bytes arrive. | handshake and transport tests |
| F33 | Medium | Dependencies | `fips204` 0.5.0 (ML-DSA): RUSTSEC-2026-0682 (2026-12-13), unreduced values passed to the inverse NTT could in principle overflow a 32-bit sum when verifying an attacker-chosen public key and signature; no triggering input is known. qchain builds keep overflow checks on, so a trigger would panic the node (a transaction's first spend carries an attacker-chosen public key): a remote crash, not a known forgery. | Updated to 0.5.1, which reduces the inputs. Results differ only where 0.5.0 would overflow, so chains verified by 0.5.0 still verify. | `cargo audit` clean; NIST ML-DSA keyGen 25/25, sigGen 30/30; `anchor-replay` re-verifies the v0.15.1 fixture chain; all tests and live scripts |
| F32 | Medium | Mempool | One sender could put 64 different transactions with the same nonce in every node's mempool (and have them relayed); at most one can ever be included, so the rest were free. | A second pending transaction with the same (sender, nonce) is refused. | live: second and third tx refused with "already pending" |

## Storage, v0.20.0 (Phase 0 of the storage design, docs/STORAGE.md)

Node-only: no consensus rule, encoding or wire change. v0.19.2 and v0.20.0 nodes run in one network,
and a v0.19.2 binary starts on a directory a v0.20.0 node wrote (`testnet-idle.sh`).

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F34 | High (was O16, part) | Storage / memory | Every block stayed in memory for the life of the process, and every start re-executed the chain from genesis. | `BlockLog`: blocks beyond `--block-cache-mb` (64 MiB, estimated heap bytes, recounted when a block's votes are dropped) are read back from `blocks.bin`. A state snapshot every 1,000 blocks lets a start re-execute only the blocks after it. | `memory_is_bounded_and_every_height_reads_back`, `the_limit_is_bytes_not_blocks`; `tests/memory_flat.sh` (10,000 blocks, numbers in BENCHMARKS.md); `testnet-recovery.sh` |
| F35 | High (design review) | Storage / snapshots | The first snapshot draft (never released) took the validator set that certified the snapshot block (`prev_active`) from the file unchecked. Execution of the next block depends on it. | The snapshot holds the state after H−1 as well. Both roots must equal the stored headers' state roots, blocks H−1 and H must link, and the validator set is computed from the verified parent state. Version, chain id, genesis hash and checkpoints must match. A block that fails on top of the snapshot sets it aside, and the node replays from genesis. | `snapshots_are_checked_against_stored_headers` (protocols 1–3: resume reproduces every later root; 12 forgeries refused, among them balance +1, nonce +1, parent stake +1 and another chain); `testnet-recovery.sh` (corrupt snapshot, `--verify-all`) |
| F36 | Medium | Storage / history | A start cut `blocks.bin` back at the first block that did not verify and deleted the rest, whatever its size. A bug or one damaged byte early in the file would discard the finalized history after it. | Only a torn final write (or a zero-filled tail) is cut automatically. Damage inside the file, more than 16 MiB unreadable, or a failing block other than the tip makes the node refuse to start (exit 3) unless `--repair-store`. Everything cut (blocks, tip, receipts, snapshots) is copied or moved to `quarantine/` first. | `testnet-recovery.sh`: byte flipped in a middle block → refused, `blocks.bin` untouched; `--repair-store` → recovered to the tip, cut blocks in `quarantine/` |
| F37 | Medium | Storage / operations | Storage write errors (disk full, I/O) panicked. The cause was buried in a backtrace, and a panic in a helper thread could leave the node half-running. | Every write in the commit path is checked; on failure the node prints `FATAL: storage write failed`, and exits (74) before sending anything that depends on the write. | Code review: no `unwrap()`/`expect()` left on node file writes. Since tested on a disk that is really full, `tests/disk_full.sh` (F53) |
| F38 | Low | Storage / durability | `tip.bin` was renamed into place without a directory fsync, so a power cut could lose the rename. | Directory fsync after the rename (no-op on Windows, where NTFS journals renames). Snapshots too. | Code review |
| F39 | Low (disk, bandwidth) | Node policy | An idle chain made an empty block every second: 1.15 GB of disk a day with 4 validators, and constant vote traffic. | With an empty mempool the leader waits `--idle-block-ms` (30 s), and the others stretch their round-0 propose timeout to match. A transaction ends the wait. | `testnet-idle.sh`: 2 blocks in 60 s idle, no round timeouts, transfer final in 0.2 s; mixed networks with 1 and 2 v0.19.2 validators keep finalizing |

## Storage, v0.21.0 (Phase 1 of the storage design, docs/STORAGE.md)

Node-only, like Phase 0: no consensus, encoding or wire change. A v0.20 directory is converted once with
`qchain db migrate` and can be converted back with `qchain db export-legacy`.

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F40 | Medium (was O16, part) | Storage / integrity | `blocks.bin` records had no checksum. A bit flip in a transaction amount still decoded, and was caught only when the block was re-executed. Below the snapshot it was not caught at all. | Block log in segments of CRC32C-checked records carrying height and block hash. Every read checks them, as does `qchain db verify`. | `records_round_trip_and_every_flipped_byte_is_caught` (every byte of a record flipped: none accepted; every prefix reads as torn); fuzz target `store_record` (a record is accepted only if it is exactly its block's own encoding); `testnet-recovery.sh` damaged-block case found by `db verify` |
| F41 | Medium (was O16, part) | Storage / memory | Explorer indexes (transactions by id, account histories, block hashes, receipts) were in-memory maps that grew with every transaction, and receipts were capped at 200,000. | `state.redb` (redb 5.0.1, pinned): block locations, hash index, transaction locations, account histories and every receipt, written in the same durable transaction as the committed height. `--role validator` keeps none of the indexes. | `log_database_and_indexes`; `tests/wallet_contracts_e2e.py` and the explorer checks in the live scripts; memory over 10,000 blocks in BENCHMARKS.md |
| F42 | Medium | Storage / operations | Two processes could run on one node directory: for a validator key that double-signs and gets slashed, and both processes would write the same files. | `LOCK`: an OS file lock held for the life of the process; a second start is refused. | `log_database_and_indexes`; `tests/storage_crash.sh` |
| F43 | Low | Storage / operations | There was no way to check a stopped node's files, rebuild derived data, or move between layouts without a full re-sync. | `qchain db verify [--deep]`, `db rebuild`, `db migrate`, `db export-legacy`. `migrate` writes `STORAGE` last, keeps the old files, and is re-runnable after an interruption. A v0.20 directory is refused, never converted silently. | `tests/storage_migrate.sh` (rolling migration of a live v0.20 network, an interrupted migration, a rollback to v0.20); laptop contracts chain copy migrated (6,707 blocks) and exported back byte-identical |
| F44 | Low | Storage / crash safety | Crash points between the log append, `tip.bin` and the database commit were reasoned about, not tested. | Crash injection (`failpoints` build feature) at 5 points, including half a record written. | `tests/storage_crash.sh`: every point recovers, `db verify` clean, no duplicate transaction id or (sender, nonce) after 5 injected crashes and 8 `kill -9` under load |

## Storage, v0.21.1 (Phase 1 engineering review)

Found by the Phase 1 review (crash, kill, corruption, migration and memory tests). Node and tool only:
no consensus, encoding or wire change; v0.21.0 and v0.21.1 nodes run together.

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F45 | Medium | Storage / availability | redb panicked opening a `state.redb` with flipped bytes (index out of bounds in its allocator). The node exited with 101 on every restart, a crash loop with no hint of the fix. | redb checks every page at open (`set_check_integrity_on_open`), and the open is wrapped in `catch_unwind`; an error or a caught panic refuses the start and names `qchain db rebuild`. | `tests/storage_corrupt.sh` (20 random bytes flipped, header zeroed, truncated, deleted: all refused, rebuilt, deep verify clean, API answers equal an untouched node's) |
| F46 | Medium | HTTP API / integrity | `/tx/<id>` took the block position from the index and indexed the block's transactions directly: a stale or damaged index could panic the handler or answer with another transaction. Receipts were looked up the same way. | The transaction at the indexed position must exist and have the requested id; otherwise the node logs it and answers HTTP 500 "transaction index is inconsistent". Receipt lookups check the receipt's transaction id. | Unit tests; API comparisons in `tests/storage_corrupt.sh` and `tests/storage_roles.sh` |
| F47 | Medium | Storage / operations | A directory whose `STORAGE` file was deleted was taken for a v0.20 directory (it has `tip.bin`), and the node pointed to `db migrate`, which would move the block log aside. | `Store::open` checks first: no `STORAGE` but `state.redb` or `blocks/` present is refused with `db rebuild`, which writes `STORAGE` again after checking chain id and genesis. | `tests/storage_corrupt.sh` (STORAGE deleted) |
| F48 | Medium | Storage / preservation | After a rollback (`db export-legacy`), a second `db migrate` replaced `legacy-v0.20/blocks.bin`, the untouched copy of the original file. | `db migrate` writes to `legacy-v0.20-<time>/` when `legacy-v0.20/` exists; nothing earlier is replaced. | `tests/storage_migrate.sh` (second migration keeps the first copy byte for byte; deep verify clean; node rejoins) |
| F49 | Low | Tools / memory | `db verify --deep` kept every re-executed block in memory: 579 MB for a 549 MB chain. | The block log is attached with the block-cache budget and read 32 blocks at a time: 149 MB on the same chain, same state root. | `tests/legacy_bigchain.sh` |

Also in v0.21.1: redb's page cache is an explicit option, `--db-cache-mb` (`QCHAIN_DB_CACHE_MB`, also on
`qchain db …`), default 64 MiB as before. Memory documentation now states the real bound: block cache +
database cache + network queues (STORAGE.md, BENCHMARKS.md "Where the memory goes"). Not covered by any
test: power loss (SIGKILL keeps the OS page cache).

## Storage tools, v0.21.2 (follow-up to the Phase 1 review)

Found by the follow-up tests (power cuts, laptop migration, memory under load). Tools only: no node,
consensus, encoding or wire change.

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F50 | Low | Tools / operations | `qchain db verify` reported two normal crash states as damage ("tip.bin does not follow the log"): a stop between appending a block to the log and committing the database leaves that block in the log only, with either the new or the old `tip.bin`. The node itself adopts the block at its next start (every such case recovered with no repair), but an operator would have been told the directory was damaged, and `--deep` then failed to re-execute or counted the block's transactions twice. Found by `tests/storage_powercut.sh`. | Those two states are accepted and noted; deep re-execution includes the block (taking `tip.bin`'s copy when it is the same block). Any other mismatch is still reported. | `tests/storage_crash.sh` now verifies each directory exactly as the injected crash leaves it (v0.21.1: 2 FAIL at `after_append`, `after_tip`; fixed: 14/14); `tests/storage_powercut.sh` 90 cuts; removing the in-flight record or two records by hand is still reported |
| F51 | Low | Tools / memory | `db migrate` kept up to 64 decoded blocks per database commit and read the result back 256 blocks at a time, so its memory grew with block size: 379 MB for a 549 MB chain of 1.25 MB blocks; 532 MB on the laptop's 602 MB `pubnet-protocol2`, which holds the blocks of a 100,000-transfer load test. | A commit is made every 64 blocks or 16 MiB of blocks, whichever comes first, and the read-back takes 32 blocks at a time: 153 MB on the same 549 MB chain, same tip, same state root, legacy copy and export byte-identical. A chain of small blocks was already bounded (76 MB for 138 MB of blocks). | `tests/legacy_bigchain.sh` copy, measured by peak RSS; laptop `windows/migrate-test.ps1` (measured with the v0.21.1 binary, not yet rerun with the fix) |

## Consensus restart, v0.21.3

| # | Severity (our estimate) | Area | Finding | Fix | Test |
|---|---|---|---|---|---|
| F52 | High | Consensus / liveness | A validator that stopped after recording a precommit as signed (`consensus.bin`) and before any peer had it could halt the chain, if its vote was needed for a quorum. After the restart the engine counted that vote again, but the node no longer held the signed vote: it never sent it again, and when the other precommits arrived it built a certificate without its own, which its own check refused (`NoQuorum`). It then waited at that height for ever, and so did the others; restarting it again did not help. Safety was not affected: nothing was finalized without a quorum and nothing signed twice. Present since the first version in this repository, v0.21.2 included. It needs every validator's vote to be needed (three equal validators, or four with one already down). | At a restart the node signs again each vote it had recorded, with the same kind, height, round and hash, so it is the same vote; it is sent and used as before the stop. No rule, encoding or message changes: nodes with and without the fix run together. A chain that is halted this way goes on once that validator runs the fix. | `tests/storage_crash.sh`, point `before_precommit_sent`: without the fix the chain stays at that block, with it it goes on; the script now checks after every crash that the chain goes on. Also by hand: three v0.21.2 validators stayed at block 9 for 50 s and through another restart; with the fix on that one validator alone the same chain went on to block 24 in 15 s. |
| F53 | Low | Storage / operations | When a start could not copy a cut-off tail of the block log to `quarantine/` because the disk was full, the unfinished copy stayed there. Every further start left another, so a service that restarts the node took the space the operator had just freed. Nothing stored was damaged: the original stays in place until the copy is complete. In every version with `quarantine/`. | The unfinished copy is removed. Also new: the node warns when less than 2 GiB is free, and `/api/status` has `disk_free_mb`. | `tests/disk_full.sh`: fails on the build before, passes now |
| F54 | Medium | Network / liveness | A node remembered a proposed block as invalid by its header's hash, also when only the copy it got was changed on the way: right header and leader signature, one transaction altered. It then voted nil on the real block and ignored later good copies of it. Any peer could do that, without a validator key, to the nodes it reached before the real block did; where their votes were needed, blocks were final only when such a node led the round itself. In every earlier version. | The body is compared with the header first (`tx_root`, `last_commit_root`, public keys present and matching). One that does not fit is ignored and says nothing about the block; the next copy is looked at. | `tests/evil_relay.py body`: on v0.22.0 validator 3 refuses 10 good blocks, now none. `compact::tests` |
| F55 | Medium | Storage / network | A transaction's id, and so the header, does not cover the public key it carries. A node that had executed a proposal took the body that came with the final block's certificate and stored it without executing it again. A peer that held back the votes and sent the final block with a key left out made the node store a block it could not execute later: `db verify --deep` failed, and a rebuild from its blocks was impossible. Its state in memory stayed right. In every earlier version. | The node stores the body it executed. A body from a peer is stored only after it was executed as it is. | `tests/evil_relay.py pk`: on v0.22.0 `db verify --deep` and `db rebuild` fail, now both pass |
| F56 | Low | API / pages | `tiny_http` 0.12.0 gives a new connection to an idle thread also when that thread already has one waiting. On a node that had just started, two of six connections opened at the same moment got no answer until another one closed, so a browser's first visit could hang. Consensus and the p2p layer do not use it. | Fixed: a copy in `vendor/` with one changed condition (`vendor/README.md`) | `burst_of_connections_is_answered` in `src/api.rs` fails without it. |
| F57 | Low | Storage | The block log was written in append mode. If the file lost its end under a running node (a file system error, someone's mistake), the next record landed earlier than the place the database recorded for it, and every block after it could not be read from disk again until a repair. Memory, consensus and peers were not affected, and a start or `db verify` reported it. | Fixed in v0.24.0: each record is written at the place the database has for it; the hole is found by the check of old blocks and filled from a peer | `tests/scrub.py` part C |
| F58 | Medium | Liveness | A leader wrote its own clock into the block even when the block before carried a later time. Such a block is invalid (header time must not go backwards), so every validator refused it and the round was lost. With clocks 2.4 s apart in the second test between two homes, each leader behind the other side's clock lost its turn after each of that side's blocks: 147 of 488 heights, and the leaders then made blocks smaller, because lost rounds look like a slow line. A validator could cause it on purpose with a clock up to 15 s ahead. No wrong block, no fork, no coins at risk. In every version up to v0.24.0. | Fixed in v0.24.1: a leader never writes less than the time of the block before (node policy, no protocol change); the version with the slower clock needs it | `tests/slow_link.py` with `CLOCK=2.4` (139 s before, 15 s after); unit test `block_size_cap_and_monotonic_time` |
| F59 | Low | Contracts (examples) | Coins sent along with a method of a QTS-1 token (`transfer`, `approve`, `mint` …) stayed in the token's contract, and no method could take them out. Only somebody who wrote the call by hand could do that: the wallet's token payments send no coins. The standard did not say what such a call must do. Found while the same question came up for the collections. | Fixed in v0.27.0 in the crate `qchain-token` and the example: the call fails and the coins go back; the standard asks for it. A token deployed before keeps its code. | `coins_sent_by_mistake_come_back`; the fuzz target sends coins by mistake, too. |
| F60 | Low (experimental options `--state-db`, `--low-memory` only) | Storage | A start that found the state file `trees.redb` damaged could end in a panic instead of setting the file aside and writing it again from the blocks. The damage was noticed; the panic came from redb itself, which writes once more when it closes a database, outside of the place where such panics are caught. redb can also panic a second time while the first is cleaned up, which ends the program and cannot be caught. The next start met the same file, so the node could stay down until somebody moved the file. No state was wrong and nothing was lost: the file holds only what is in the blocks. Found because `tests/state_db.sh`, which writes random bytes into the file, failed once in v0.27.0 after passing every time before. | Fixed in v0.28.0: a file known to be broken is not closed by redb. Its memory is given up and the file is closed under it, then set aside. A file that does not match the chain is set aside, too, instead of being emptied. | `closing_a_damaged_file_does_not_end_the_program`: 3,000 files damaged at random; it fails at the 16th without the fix. `tests/state_db.sh` damages the file four times instead of once. |
| F61 | Medium | Liveness | On a quiet chain a payment could take 28 s instead of 0.1 s, in two ways. (a) **The leader is off.** While there is nothing to do, the others give the leader the 30 s of the idle wait plus 3 s. When a payment came they went on waiting for the end of it, so whenever the validator whose turn it was did not run, the payment took that long. Measured with one of four off: up to 28.7 s. (b) **The leader was restarted during the wait.** The round was marked as proposed, on disk, when the wait began, so the leader never took its turn after the restart: 28.1 s with one and with four validators. Since the idle wait came in with v0.20.0. No block was wrong, and nobody signed twice. | Fixed in v0.28.1, no rule changed. (a) A payment ends the long wait for everybody: from then on the leader has the usual 3 s (measured: at most 4.2 s with one of four off). (b) A leader that has nothing to propose says so on disk, and marks the round again, on disk, before it signs a proposal; a restart gives the turn back only if the mark is missing (measured: 0.12 s). Nodes of older versions work with it in one network, and an older version can read the file. | `sim_leaders_restarted_while_they_wait`: 3,000 simulated chains whose nodes are killed while leaders wait and just before and after signatures; five of six planted mistakes are caught, the sixth changes nothing. `restarted_leader_that_only_waited_still_proposes`; `tests/restart_idle.sh` with 40 kills; the crash point `before_proposal_signed`. |
| F62 | **High** once coins have value (testnet: Medium) | Consensus / economics | **A leader can choose the next leader: itself.** Under protocols 1 to 3 the hash of a block, with the stakes, chooses who leads the next one. Whoever makes the block chooses its hash: another millisecond in the header's time is another hash, and any time up to 15 s ahead of the others' clocks gets their votes. A try costs one SHA3, so a validator with 1% of the stake needs about a hundred of them. From the first turn that is its own on it can lead every block, as long as its blocks become final in round 0: it collects all rewards and fees, decides the order in every block and can keep transactions out. No wrong block, no fork, no coins made up or taken; the others can still refuse nothing, since every one of these blocks is valid. docs/SECURITY.md had said since v0.15 that a leader "can influence" the choice, and not that it can decide it. Found while the reward for time was designed (v0.29.0). | **Not fixed on chains of protocols 1 to 3**, because who leads is a consensus rule. Their validators must trust each other in this. In the draft of protocol 4 nothing in a block has an influence: the leaders follow from the stakes alone (Tendermint's proposer priority, PROTOCOL_SPEC §17.8). The price is that everybody knows the order in advance. | `a_leader_cannot_choose_the_next_one`: with a tenth of the stake it leads 60 of 60 blocks under protocol 3, and 5 to 7 of 60 under protocol 4. `turns::tests`: turns by stake at every moment, and none more for leaving, coming back or moving the stake. `tests/protocol4_live.py` recomputes every leader of a running network in Python, `wallet-src/vectors_check.mjs` in JavaScript. |

## Open (known, not fixed)

| # | Severity (our estimate) | Area | Finding |
|---|---|---|---|
| O1 | — | Encoding | Addressed: `docs/PROTOCOL_SPEC.md` (v0.17) specifies the encoding, transactions, state transition, block validity, consensus, handshake and storage, with pointers to golden vectors; it still needs an outside reader to check it against the code. |
| O2 | Medium | Economics | A minimum relay fee exists now (F11), but there is no fee market: the fee is flat, blocks do not order by fee, and the fee is not consensus-enforced. Reporter reward (10%) and all slashing percentages are testnet placeholders, not analysed. In the draft of protocol 4 the lowest fee is a rule. |
| O3 | Low | Networking | (Mostly fixed, F17.) Handshakes are now rate-limited per IP and capped at 32 in progress, but an attacker with many IP addresses can still make a node do ML-KEM and ML-DSA work for each; a stateless cookie or client puzzle would close it. |
| O4 | Medium | Consensus | Lock violations ("amnesia") are not slashable; only double prevotes, double precommits and double proposals are. Deliberately deferred: an amnesia attack is a validator that precommitted a block in one round and later prevotes another without a proof-of-lock that frees it. Unlike double-signing, this cannot be shown by two signed messages, because the offence is the *absence* of a justification; proving it needs an interactive accountability protocol run after a fork (collect every validator's votes for the height, blame those who cannot justify). CometBFT, the most used Tendermint engine, also does not slash amnesia. Safety does not depend on it: with less than 1/3 of stake faulty, amnesia cannot cause a fork; it only matters for assigning blame after a >1/3 attack. |
| O5 | Low | Scale | Active set capped at 100 (F12) and, under protocol 2, rewards no longer loop over delegators (F20). Votes are still not aggregated (each ML-DSA-65 signature is 3.3 KB, so a full certificate is up to ~330 KB). |
| O6 | Low | HTTP API | (Mostly fixed, F18; views moved off it in F27.) Other requests are still answered on the node's consensus thread, at most 4 at a time (API threads); run the public API on a non-validator node behind a reverse proxy. |
| O7 | — | Keys | Fixed (F19): key files are encrypted by default. |
| O8 | — | Cryptography | `fips203`, `fips204` and `@noble/post-quantum` match NIST's ACVP vectors (see CRYPTO_PROOF.md) but are not audited libraries, and their timing side channels have not been assessed. |
| O9 | Low | Privacy | The responder's long-term identity key is sent before the initiator authenticates. |
| O10 | — | Long-range | A new node without a checkpoint file can still be fed a long-range fork (weak subjectivity). Bitcoin anchoring narrows this only for nodes that load checkpoints. SPV proofs show work, not that headers are Bitcoin's best chain. |
| O11 | Low | Contracts | (Mostly addressed in v0.18.1.) `gas_benchmark` measures the slowest instruction loops, host calls, instantiation and uncached compilation; the worst case is about 2 ns per gas on a 2-core cloud machine (indirect calls), so a full 100 M-gas block costs a validator about 0.2 s. On a Windows laptop (v0.19.0, Dec 2026) the worst cases were `call` 4.1, uncached compile 4.4 and `call_indirect` 3.5 ns per gas, against 1.4–2.3 for other instructions: a full block about 0.4 s. Calls are relatively underpriced there; raising `FUEL_CALL`, `FUEL_CALL_INDIRECT` and `GAS_CALL_CODE_BYTE` about 2x would even this out (a protocol change). The same build gave the same gas on Windows as on Linux (`gas_costs_are_pinned` passed). Not covered: ARM, adversarial modules searched for slow paths in the interpreter, and an outside review of the table. In the draft of protocol 4 the three are doubled; the slowest case is then 1.3 ns per gas in the cloud (before: 1.7). The laptop has not measured it yet. |
| O12 | — | Scale | Addressed: protocol 3 state roots are incremental Merkle roots (v0.18.1), and the state's maps and contract storage are persistent maps whose copies are O(1) (v0.18.2; 1,000,000 accounts: copy under 1 µs instead of 38 ms). Protocol 1 and 2 chains still hash the whole state for every root. New dependency: `imbl` 7.1 (holds consensus state, so a bug in it would be a consensus bug; its encoding is pinned by the codec golden tests). |
| O13 | Low | Contracts | `OutOfSystemMemory` is the one engine trap that depends on the machine, not the code. With memory capped at 1 MiB per call it should not occur, but a node that ran out of host memory mid-call would compute a different result. |
| O14 | — | Contracts / HTTP API | Fixed in v0.19.2 (F27): views run on worker threads. It had been rated Low; the live test showed it could stop finality. |
| O15 | — | Contracts | By design for now: no self-destruct, no storage rent, unused gas is not refunded, a callee's error text is not passed to its caller (only a status). Upgrades (v0.19.0) are opt-in at deploy: an admin can replace the code, so an upgradeable contract is only as trustworthy as its admin; the admin can give the role up for good. In the draft of protocol 4 the caller gets the text. |
| O16 | Low (was High; F34–F36 in v0.20.0, F40–F44 in v0.21.0, F45–F49 in v0.21.1) | Storage / long runs | By default the state (accounts, contracts, validators) is still in memory and grows with accounts and contracts. With `--low-memory` (Phase 2 step 5, off by default, experimental, v0.22.0) accounts, contract storage and code stay on disk and every read is checked up to the state root; that code is new and has had no outside review. Damage to an old block record is found when it is read, by the weekly check of a running node (v0.24.0), or by `db verify`, not at start. The node warns below 2 GiB of free disk space (F53). After its state on disk is damaged, a `--low-memory` node has no snapshot and executes its whole chain again (STORAGE.md). Without `--low-memory` a snapshot holds two full states. Plan: docs/STORAGE.md. |
| O17 | **High** | Scale / bandwidth | Votes are full ML-DSA-65 signatures (3,309 B), each relayed once to every peer, own votes re-sent every 1.5 s to v0.22.0 and older peers: 166–169 KB sent per validator per idle block with 4 validators, growing roughly with validators². A large validator set needs vote aggregation or announce-then-fetch gossip. Measured in v0.29.0 with 10, 20 and 30 validators: 1.4, 5.8 and 11 MB sent by each for each block (BENCHMARKS.md), nearly all of it votes the receiver has already. |
| O18 | Medium | Mempool | (Partly fixed, F32.) Transactions are proposed by nonce, not fee, and a full mempool evicts nothing, so it can still be filled by many funded accounts. A fee-ordered, evicting mempool is node policy (no consensus change) and is not done. |
| O19 | Medium | Wallet | The wallet is served by the node it talks to: its operator (or anyone on a plain-HTTP path) can serve JavaScript that steals keys. The vault lives in the browser storage of that one origin, so a new tunnel URL looks like an empty wallet (the 24 words restore it). Serve it over HTTPS from a node you trust, or run your own. |
| O20 | Medium | Centralization | The running laptop testnet is not independent: its four validator keys were made by `init` on one machine, and its P2P port is closed, so nobody else can validate on it. `init --pubkeys` and `testnet-genesis.sh` show the independent way; see `docs/TESTNET_PLAN.md`. |
| O21 | Low | Logs | Every rejected message is logged, so a client can grow a node's log file at up to its rate limit. Rotate logs. |
| O22 | Low | Transport | The transport authenticates whoever answers, not a pinned key: an on-path attacker can terminate a connection as itself and read or delay gossip (all public), but cannot forge consensus messages, which are signed separately. |
| O23 | Low | Tests / liveness | **Check B** (one of four validators isolated; at least 15 blocks in 30 s) is timing-dependent, not a fault. With per-height timing from validator 0's log (`B-time`, next to the count check in `tests/net_faults.py`), 40 runs: the count check failed 15 times (11–26 blocks), B-time passed 40 times. Of 478 heights in the first 30 windows, 346 finished in round 0 (at most 1.11 s) and 132 (28%) in round 1 (4.02–4.13 s), none in round 2; the per-height times account for the whole window. A run fails the count when 5–6 of its 11–14 heights had the isolated validator as round-0 leader. The earlier "about 5 s unexplained" came from that analysis locating the window's heights from the isolated node's height (off by one or two). Since v0.21.3 B-time decides check B and the count is still printed with PASS/FAIL and listed at the end (`NF_COUNT_GATING=1` restores it). Two harness faults were found and fixed: `qchain status` calls had no timeout, and one read took 68.9 s, which silently stretched the count window to about 99 s (now 5 s per call, and check B fails as "measurement not valid" if a read takes 2 s or more); the first B-time polled `qchain status` and missed heights when a poll hung (now reads the log). **Check C** (validator killed; at least 5 blocks in 15 s) failed 8 of 40. With an opt-in consensus trace (`QCHAIN_TRACE_CONSENSUS=1`, timestamped proposals, votes and timeouts), both round-2 heights caught in 10 traced runs had the same cause: the round-0 leader was validator 3, still syncing after scenario B's isolation ("synced 13/15 blocks" at that height), so it started the height 1.7–3.8 s after the others and its proposal reached them after their 3 s propose timeout (they prevoted nil); the round-1 leader was the killed validator; round 2 succeeded. That is the protocol's timeouts working as designed after two simultaneous faults (a lagging leader and a dead one), not a safety issue: no fork, double-sign or slashing in any run. Both count checks still exist. Scenario C now waits until validator 3 has finalized 3 heights since its last sync before validator 1 is killed (fails after 60 s); C's assertion is unchanged. 36 runs with this: C passed 36, B-time 36, the B count failed 9; of the 284 heights timed in C, 231 finished in round 0, 53 in round 1, none in round 2. Still open: C is a block count, so it depends on how often the killed validator is round-0 leader; the smallest result was +5, exactly the threshold, in 3 of 36 runs, and a correct run can still fail it. A third harness fault was fixed: the B-time log reader could stop before reading the last height (1 failure, "unseen", in the 3 runs before the fix). |
| O24 | Medium | Storage / durability | Power loss is now simulated (on a custom FUSE filesystem on Linux; not real hardware, not Windows, not a hardware power-loss validation): `tests/storage_powercut.sh` cuts a validator's power on `tests/powercut/powercut_fs`, which drops every write and directory entry not made durable (POSIX-strict, data-only and torn-write modes). 90 cuts: every disk verified or was adopted by the node, nothing final lost, no double-sign (docs/POWER_LOSS.md). Still open: real hardware that acknowledges flushes it has not done, Windows/NTFS (the laptop ran the migration test but not the storage suites), and cut points not reached (segment roll-over). On the Windows laptop kills, migration, backup, restore and repair were tested since, not power cuts. |
| O25 | Low | Storage / memory | Measured under sustained load (BENCHMARKS.md): validators level off at 112–177 MiB with the default caches. An rpc node grows about 300 bytes per indexed transaction while its 64 MiB database cache fills, then levels off: 220.7 MiB for over 1,000 s of further load in a one-hour run (peak 229.6 MiB), above the 150–170 MiB first documented, now corrected in STORAGE.md (plan 256 MiB). Small steps at each state snapshot (every 1,000 blocks) grow with the number of accounts; attributed to the snapshot by timing only. Not yet done: Windows; runs longer than an hour; timing the full integrity check at open on a large file. |
| O26 | Medium with `--low-memory`, else Low | Contracts / liveness | Storage reads cost 2,100 gas whatever the value's size, a price for state in memory. A block can hold about 47,000. With the state on disk (`--low-memory`, off by default) that takes 2 to 5 s with 1M small entries and 7 to 10 s with 16 kB values, against a propose timeout of 3 s, so hostile contracts could make such validators miss rounds. With the state in memory it is 0.1 to 0.2 s. Not fixed: gas is a consensus rule. A new protocol version should price reads higher and by the byte (proposal, not implemented: PROPOSAL_READ_GAS.md). A read with `cap = 0` also pays nothing for the bytes the node reads. Until then the node warns a validator that uses the option. In the draft of protocol 4 a read costs 12,000 and 2 for each stored byte; such blocks then take 0.5 s (small values) and 0.2 s (16 kB), against 2.9 and 4.0 s in the same test (BENCHMARKS.md). |
| O27 | — | Liveness | Fixed in v0.28.1 (F61). |
| O28 | Medium (testnet coins have no value) | Economics | `BLOCK_REWARD` is paid for each block, and a busy chain makes up to 30 times as many blocks as a quiet one (1 s against 30 s). Whoever sends one cheap transaction a second raises the number of new coins from about 2.9 million to up to 86 million a day, to the validators' benefit. Before v0.20 every chain made a block a second, so the idle wait brought this in. A reward is a consensus rule: PROPOSAL_PROTOCOL4.md, point 4. In the draft of protocol 4 the reward counts time. |

## What was checked and found sound (to the reviewer's reading)

- Every decode of network or HTTP bytes goes through the size-limited `crypto::de`; handshake frames are
  capped at 16 KB before authentication, frames at 16 MB after.
- Signatures are domain-separated by context (transaction, vote, proposal, two handshake roles) and bind the
  chain id; vote and proposal bytes bind height, round and value.
- Hybrid key exchange: session keys depend on both the ML-KEM and the X25519 secret and on the transcript;
  low-order X25519 points are refused; one AEAD key per direction with counter nonces.
- State transition: balance checks precede every subtraction; additions that could exceed supply use
  `checked_add`; delegated stake never exceeds a validator's stake (invariant kept by delegate, undelegate,
  downtime slash and tombstone); reward payouts never exceed the block reward; release builds keep overflow
  checks on, so an unexpected overflow halts rather than wraps. Total supply is capped at genesis (2^60).
- Finality certificates: one round, distinct active validators, valid signatures, more than 2/3 of stake
  (computed in u128).
- No `unsafe` code in the project.
