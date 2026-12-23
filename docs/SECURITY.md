# Security assumptions and known limitations (v0.24.0)

qchain is a research prototype. It has **not** been independently audited. Nothing here is a claim of
production readiness. This file lists what the design assumes and what is known to be missing.

## Assumptions

1. **Fewer than 1/3 of staked power is Byzantine** (for safety) and **more than 2/3 is online and connected**
   (for liveness). If more than 1/3 is Byzantine, conflicting blocks can be finalized; if less than 2/3 is
   reachable the chain halts rather than forks.
2. **Partial synchrony** for liveness: after some unknown time, messages arrive within a bound. Timeouts grow
   per round so some round eventually succeeds. During asynchrony the chain may stall but not fork.
3. ML-DSA-65, ML-KEM-768, SHA3-256 and ChaCha20-Poly1305 are secure, and the libraries (`fips204`,
   `fips203`, `sha3`, `chacha20poly1305`, `x25519-dalek`) implement them correctly. These libraries and this
   code have not been audited, and they do get advisories: `fips204` 0.5.0 had RUSTSEC-2026-0682 (fixed by
   0.5.1 in v0.19.2). Run `cargo audit` before every release.
4. **A validator never runs two instances with one key, and is never restored from an older copy of its data
   directory.** Either looks like double-signing and is slashed (100%). `qchain db restore` from a backup is the safe
   way back: the node signs nothing until a block made after the restore is final (STORAGE.md, "Backup and restore"). That
   rule assumes that the old node is off and that this machine's clock is not more than 15 s slow. The restored node notices most breaches of
   both while it waits, but not an old node that is cut off then or started later.
5. The operator's machine and disk are not compromised. Key files are encrypted at rest by default (Argon2id +
   ChaCha20-Poly1305) but plain files still load, and a running node holds its seed in memory.
6. Genesis is obtained and checked out-of-band: the hash is published through another channel and checked
   with `fetch-genesis --sha3` (refuses a mismatch, v0.19.2) or `deploy/setup-node.sh --genesis-sha3`.
7. Wall-clock time is only used for timeouts and header timestamps; the protocol does not require
   synchronized clocks for safety. One exception: when a validator restored from a backup signs again (point 4).

## What the tests demonstrate (and don't)

Demonstrated by tests that were executed (see `RELEASE_NOTES.md`): the consensus rules above hold in a
deterministic simulation with offline, equivocating and restarting validators and an unreliable network;
a live five-process network keeps finalizing with one validator killed, halts with two killed, resumes after
restart, syncs a brand-new node, and slashes a double-signer; the transport rejects wrong-chain, oversized,
garbage and tampered handshakes; invalid, replayed and cross-chain signatures and certificates are refused.

Since v0.19.2, `tests/net_faults.py` injects real packet loss between validators (iptables, one Unix user and
address per validator): a 2 vs 2 split finalizes nothing on either side and forks nothing, and resumes 5.2 s
after it heals; an isolated validator catches up; a crashed validator rejoins; all four restart one by one;
nobody is slashed and the stored chains are byte-identical. The free-read flood and the sync-size problem
found in the v0.19.2 review were reproduced live and re-run after their fixes (AUDIT_PREP.md F26–F32).

Not demonstrated: behaviour with more than a handful of validators, on a real wide-area network (every
test so far ran all validators on one machine), over days or weeks, or against an adversary who adapts to
the implementation. A passing test shows that one scenario behaved; it does not show the system is secure. A simulation proves the properties of the
*model*; the adapter (`node.rs`) is covered by the live tests, not by a formal proof.

## Known limitations and vulnerabilities

Consensus
- Leader equivocation (two signed proposals in one round) is slashable since v0.13.1 (`ProposalEvidence`).
- **No "amnesia" evidence**: a validator that violates the locking rule (votes for a block conflicting with its
  lock without a proof of lock) is not provably punishable with the current evidence format. Safety against
  < 1/3 faulty does not depend on it, but accountability is incomplete.
- **Validator-set changes are only applied at block boundaries**; the active set is capped at 100 by stake, and
  votes are not aggregated (every vote is 3.3 KB, so a full certificate is up to ~330 KB).
- **Bandwidth grows with the validator set squared.** Votes are not aggregated: each is a 3,309-byte
  signature relayed once to every peer (to peers of v0.22.0 and older, a node also re-sends its own votes every 1.5 s). Measured with 4 validators: ~168 KB sent per validator per idle
  block (docs/BENCHMARKS.md). Large validator sets need aggregation or announce-then-fetch gossip first.
- A malicious leader can still propose up to 1,000 transactions per block (the consensus cap), more than the
  300 honest leaders use; measured on 2 cores, about 1,450 transactions cost three rounds.
- Header time must not go backwards. It is not a validity rule against a real clock, but honest nodes refuse to
  vote for a proposal more than 15 s ahead of their own clock (since v0.15). A leader whose clock is behind the block before
  repeats that block's time. Up to v0.24.0 it wrote its own and lost its turn (AUDIT_PREP F58).
- Blocks are limited to 1,000 transactions (`MAX_BLOCK_TXS`); contract transactions also to 100 M gas and 1 MiB of
  code and input per block (protocol 3). Other transactions have no byte limit beyond the 16 MB frame cap.
  Transaction fees are a flat number chosen by the sender (the mempool requires at least 1; contracts at least
  1 coin per 1,000,000 gas); there is no fee market.
- Round 0's leader is a stake-weighted pick seeded by the previous block hash; later rounds rotate through the
  validator set (round-robin), so the order of fallback leaders is predictable.
- Leader choice uses the previous block hash as randomness. The previous leader and a coalition of validators can
  influence it (grinding is limited to the choice of which valid block to propose); it is not a VRF/beacon.

Cryptography
- Key files can be encrypted at rest (Argon2id 64 MiB/3 passes + ChaCha20-Poly1305; `--encrypt`, `encrypt-key`),
  but plain files are still accepted (the node prints a warning). The decrypted seed stays in process memory and
  is not zeroized. A weak passphrase can still be guessed offline from a stolen file; 12 characters is the minimum.
- Signatures are 3.3 KB; certificates of N validators are N x 3.3 KB (see `COMPRESSION.md`).
- X25519 is classical; the hybrid is only as strong as ML-KEM against a quantum attacker, by design.
- Handshake identities are not tied to the validator set: any key may connect; authorization is by signed
  consensus messages, not by connection.
- The transport has no protocol-version negotiation; v0.13 changed the handshake signing contexts and wire
  messages, so v0.13 nodes cannot talk to v0.12 nodes.
- The browser wallet is a JS implementation; its key is exposed to any code running in that page's origin.
  The page is served by the node it talks to, so that node's operator (or anyone on a plain-HTTP path) can
  serve JavaScript that steals keys: use HTTPS and a node you trust. The encrypted vault is stored per origin,
  so a new address (a new tunnel URL) shows an empty wallet; the 24 recovery words restore it.

Economics
- Rewards are a flat 1,000 per block to the proposer's pool; no inflation schedule, no fee burning design,
  no minimum unbonding period tuned to a real attack cost (20 blocks is a testnet value).
- Protocol 1 chains pay every delegator of the proposer each block (O(delegators)); protocol 2 and later use a
  reward index instead.
- Slashing percentages are testnet placeholders and have not been analysed game-theoretically.

Smart contracts (protocol 3, v0.18)
- Contract results are consensus: the interpreter (wasmi 2.0.6, pinned) and its fuel costs are part of the
  protocol, so changing them needs every validator to upgrade together.
- The gas table is benchmarked on one 2-core machine (worst case about 2 ns per gas); not on other
  hardware, and not reviewed from outside.
- The state root is incremental (Merkle trees, v0.18.1) and copies of the state share structure (v0.18.2),
  so block cost follows what changed. The persistent-map library (`imbl`) is part of the consensus code.
- Contracts can call contracts (no re-entrancy, depth 8). Contracts deployed with an admin can be
  upgraded by that admin (users must trust the admin; the explorer shows it); without one they never
  change. No storage rent. Unused gas is not refunded.
- The SDK and example contracts are unaudited; a bug in a contract is the contract author's, and the chain
  will execute it exactly as written.

Anchoring
- No automated publication. One checkpoint has been published on Bitcoin testnet4 (tx `fff94e32…348c`, see
  README); none on mainnet yet.
- Confirmation is checked by SPV proof (`verify-anchor --proof --headers`). It proves the work in the headers,
  not that they are Bitcoin's best chain: an attacker can fake N confirmations by mining N headers at the
  difficulty they claim. Mitigation: a minimum total work (default 2^80 on mainnet, about two blocks at
  late-2026 difficulty; raise `--min-work-log2` and `--min-confirmations` for more margin) and, ideally,
  comparing the block hash with a Bitcoin node you run. On testnet/signet/regtest the proof has no economic
  security. Without `--proof`, `verify-anchor` checks content only.
- Checkpoints constrain a node only for heights it has configured; a brand-new node with no checkpoint file can
  still be fed a long-range fork.

Networking
- Peer discovery is gossip-based and unauthenticated; an eclipse attack (all of a node's peers attacker-controlled)
  can delay a node and feed it a stale but valid chain until it meets an honest peer. Use several seeds.
- IP-based rate limits/bans are per identity; an attacker with many identities can still open up to the inbound cap.
  Limits count IPv4 per address and IPv6 per /64 (v0.19.2).
- Read-only contract calls run on two worker threads, not the consensus thread (v0.19.2); when both are busy
  the node answers "busy". Other API requests still run on the consensus thread, at most four at a time.
- A link that drops packets is detected by a heartbeat (ping after 5 s quiet, drop after 15 s silent) and
  redialed (v0.19.2); recovery after a partition therefore takes seconds, not TCP's retransmission backoff.
- The transport authenticates whoever answers, not a pinned key: an on-path attacker can read or delay gossip
  (all of it is public) but cannot forge consensus messages.
- The mempool keeps one transaction per (sender, nonce) but does not order or evict by fee, so many funded
  accounts can still fill it.

Storage and long runs
- Old blocks are served from disk, with at most `--block-cache-mb` (64 MiB) of blocks in memory (v0.20).
  The database has its own cache, `--db-cache-mb` (64 MiB), so steady-state memory is about both plus
  network queues (v0.21.1). A restart resumes from a state snapshot checked against two stored block
  headers (v0.20).
- Crash safety is tested by killing the process, at 5 injected points, and by power cuts *simulated* on a
  custom FUSE filesystem on Linux that drops every write and directory entry not made durable
  (docs/POWER_LOSS.md). That is not a hardware power-loss validation: no real power was cut, no real
  disk was tested (including disks that acknowledge a flush they have not done), and nothing ran on
  Windows/NTFS (O24).
- A damaged `state.redb` is refused at start with `qchain db rebuild` as the fix, rather than crashing
  the node (v0.21.1); the check reads the whole file at every start.
- Since v0.21 every stored block is a CRC32C-checked record, checked on every read. The explorer
  indexes are on disk in `state.redb`.
- The state (accounts, contracts) is still in memory, and grows with accounts and contracts, not with
  blocks (O16, Phase 2 in docs/STORAGE.md). The experimental `--low-memory` keeps accounts, contract
  storage and code on disk. A validator should not use it where strangers can deploy contracts (O26).
- Damage to an old record is found when it is read, or by `qchain db verify`, not at start. A start that
  would cut stored blocks other than the tip refuses and waits for the operator (`--repair-store`).
  Whatever is cut goes to `quarantine/`.
- One process per directory (`LOCK`), so a second node on the same key cannot share the files.
- A failed write stops the node (exit 74) instead of panicking. It warns when less than 2 GiB is free.
- Idle chains make one empty block per 30 s (node policy, `--idle-block-ms`): disk grows about 38 MB a day
  with 4 validators instead of 1.15 GB.
- The faucet limits claims per IP only.
- Sync trusts nothing but verifies every block from genesis, so a very long chain takes proportional time.
  Replies are capped at 8 MiB (v0.19.2; before, a node could not sync past heavily loaded blocks).

## Reporting

This is a prototype. If you find a flaw, open an issue in the repository you received it from.
