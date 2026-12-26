# Security assumptions and known limitations (v0.34.0)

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
   code have not been audited, and they do get advisories: `fips204` 0.5.0 had RUSTSEC-2026-0682 (fixed
   in v0.19.2; now 0.5.2). Run `cargo audit` before every release.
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

Two tests ran over the real internet, four validators on two laptops in two homes, 16 and 18 minutes long (docs/BENCHMARKS.md). Everything
stayed in agreement; each test found a weakness in speed that no test on one machine had shown (slow lines, clocks that differ).

Not demonstrated: behaviour with more than a handful of validators, on a network of many places, over days or weeks, or against an adversary who adapts to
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
- **Bandwidth grows with the validator set.** Votes are not aggregated: each is a 3,309-byte signature, and a block carries one of each validator. Since v0.30.0 votes, proposals and final blocks go only to peers
  that lack them; between a node and one of an older version everything still goes to the other once, as before. With 4 validators each sends 40 KB for an idle block, with 30 760 KB (docs/BENCHMARKS.md).
- A malicious leader can still propose up to 1,000 transactions per block (the consensus cap), more than the
  300 honest leaders use; measured on 2 cores, about 1,450 transactions cost three rounds.
- Header time must not go backwards. It is not a validity rule against a real clock, but honest nodes refuse to
  vote for a proposal more than 15 s ahead of their own clock (since v0.15). A leader whose clock is behind the block before
  repeats that block's time. Up to v0.24.0 it wrote its own and lost its turn (AUDIT_PREP F58).
- Blocks are limited to 1,000 transactions (`MAX_BLOCK_TXS`); contract transactions also to 100 M gas and 1 MiB of
  code and input per block (protocol 3). Other transactions have no byte limit beyond the 16 MB frame cap.
  The sender chooses the fee (nodes ask for at least 1 coin; contracts at least 1 coin per 1,000,000 gas). Since v0.32 those that pay more for what they ask come first. The block has no
  price of its own: all of the fee goes to the leader, who may also ignore the order, since it is no rule.
- Round 0's leader is a stake-weighted pick seeded by the previous block hash; later rounds rotate through the
  validator set (round-robin), so the order of fallback leaders is predictable.
- **Protocols 1 to 3: a leader can choose who leads next, itself included, whatever its stake** (AUDIT_PREP F62). The choice depends on the previous block's hash, and
  whoever makes that block can try hashes until it likes the result. Such a validator can lead every block, take all rewards and fees, and keep transactions out; it
  cannot make a wrong block or take coins. On such a chain the validators must trust each other in this. The draft of protocol 5 has a fixed order by stake instead, which everybody knows in
  advance, so the next leaders can be attacked by name (their addresses in the network are not published, but the peers know them).

Cryptography
- Key files are encrypted at rest unless `--plaintext` is given (Argon2id 64 MiB/3 passes + ChaCha20-Poly1305; `encrypt-key`
  converts an old one), but plain files are still accepted (the node prints a warning). The decrypted seed stays in process memory and
  is not zeroized; on Unix a crash writes no memory to a file (v0.34). A weak passphrase can still be guessed offline from a stolen file; 12 characters is the minimum.
- Signatures are 3.3 KB; certificates of N validators are N x 3.3 KB (see `COMPRESSION.md`).
- X25519 is classical; the hybrid is only as strong as ML-KEM against a quantum attacker, by design.
- Handshake identities are not tied to the validator set: any key may connect; authorization is by signed
  consensus messages, not by connection.
- The transport has no version negotiation. New messages go only to peers that announced them (v0.23), so nodes from v0.19 on
  work together; a change of the handshake itself would split the network.
- The browser wallet is a JS implementation; its key is exposed to any code running in that page's origin.
  The page is served by the node it talks to, so that node's operator (or anyone on a plain-HTTP path) can
  serve JavaScript that steals keys: use HTTPS and a node you trust. The encrypted vault is stored per origin,
  so a new address (a new tunnel URL) shows an empty wallet; the 24 recovery words restore it.
- **Swapping** (v0.34): the wallet uses a pool only if its code is the example `exchange` and nobody can replace it, works out itself what an order brings, and signs for the least the order may bring, so a node that lies about the pool can make you
  refuse a good price and not take more than that. It cannot tell a real token from one with the same name: compare the contract addresses. Nobody outside has checked the contract.
- Addresses are handed out with capitals that show a typing mistake (v0.34). Written in small letters they are taken without that check.
- The wallet as a file (`wallet/qchain-wallet.html`, v0.33) is not served by a node and cannot be changed by one. Its rules (a content security policy with the hashes of its scripts) let no other script run. It checks what the node says
  about the coins against the protocol's numbers, and the network against the one chosen first; that first time it has to believe the node. It has no proof of balances or of what happened to a transaction. Whoever can change files on your computer can change it,
  and in Chrome pages opened from the disk share one storage, so another file opened there can read the locked key and try passwords on it (PBKDF2-SHA256 and AES-256-GCM): take a long one.

Economics
- Rewards are a flat 1,000 per block to the proposer's pool; no inflation schedule, no fee burning design,
  no minimum unbonding period tuned to a real attack cost (20 blocks is a testnet value; the draft of protocol 5 has 7 days, a guess, too).
- Protocol 5: whoever calls a contract leaves a deposit for what it stores, up to ten times the fee. A contract that never removes anything keeps it for ever; the wallet's trial shows the deposit before the call, but the call
  can take another amount later, within that limit.
- Protocol 1 chains pay every delegator of the proposer each block (O(delegators)); protocol 2 and later use a
  reward index instead.
- Slashing percentages are testnet placeholders and have not been analysed game-theoretically.

Smart contracts (protocol 3)
- Contract results are consensus: the interpreter (wasmi 2.0.6, pinned) and its fuel costs are part of the
  protocol, so changing them needs every validator to upgrade together.
- The gas table is benchmarked on a 2-core cloud machine (worst case about 2 ns per gas) and one laptop (calls and compiling about 4: too cheap, O11; 2.7 at most in the draft of protocol 5); not on other
  hardware, and not reviewed from outside. Reads are far too cheap for a state on disk (O26).
- The state root is incremental (Merkle trees) and copies of the state share structure,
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
- Tested since v0.34 with attackers from up to 50,000 addresses, each in its own /16 group, on one machine (AUDIT_PREP F64 to F75 and "Thousands of addresses"): floods, endless and slow requests, silent guests, invented nodes, a stolen address, wrong evidence. Under sustained handshake churn from 50,000 distinct addresses the validators went on finalizing (about 0.87 blocks/s against 0.90 without, when the co-located attacker is not taking the node's two cores), memory stayed bounded (about 50 MB), a fresh node still joined, and invented addresses never reached its saved book. Not tested: hundreds of thousands of addresses, several machines at once, or a line filled
  from outside, against which no program on the machine helps. Put a public API behind a proxy (DEPLOY.md), and do not publish the validators' addresses: let them talk through nodes that are no validators.
- Peer discovery is gossip-based and unauthenticated; an eclipse attack (all of a node's peers attacker-controlled)
  can delay a node and feed it a stale but valid chain until it meets an honest peer. Use several seeds: they are never forgotten,
  and with them and the nodes that have answered before, invented addresses no longer cut a node off (F65).
- Rate limits and bans are per identity; three banned identities ban their address for ten minutes. When all 128 places are taken, one from the address with the most goes.
  Limits count IPv4 per address and IPv6 per /64.
- Read-only contract calls run on two worker threads, not the consensus thread; when both are busy
  the node answers "busy". Since v0.34 two more threads read stored blocks. Short questions about the current state are answered by the consensus thread, at
  most four at a time and after the validators' messages. Run a public API on a node that is no validator all the same.
- A link that drops packets is detected by a heartbeat (ping after 5 s quiet, drop after 15 s silent) and
  redialed; recovery after a partition therefore takes seconds, not TCP's retransmission backoff.
- The transport authenticates whoever answers, not a pinned key: an on-path attacker can read or delay gossip
  (all of it is public) but cannot forge consensus messages.
- The mempool can be filled, but since v0.32 whoever pays more than the least in it gets in, and that one goes. Keeping others out therefore costs the fees of full blocks, again and again: 300 payments a block, so with protocol 3
  about 300 coins a second at the lowest fee, and more than anybody else is willing to pay. Whoever has that many coins can still do it.

Storage and long runs
- Old blocks are served from disk, with at most `--block-cache-mb` (64 MiB) of blocks in memory.
  The database has its own cache, `--db-cache-mb` (64 MiB), so steady-state memory is about both plus
  network queues. A restart resumes from a state snapshot checked against two stored block
  headers.
- Crash safety is tested by killing the process, by crashes injected at every step of a commit, and by power cuts *simulated* on a
  custom FUSE filesystem on Linux that drops every write and directory entry not made durable
  (docs/POWER_LOSS.md). That is not a hardware power-loss validation: no real power was cut, no real
  disk was tested (including disks that acknowledge a flush they have not done), and on Windows/NTFS only
  kills were tested, not power cuts (O24).
- A damaged `state.redb` is refused at start with `qchain db rebuild` as the fix, rather than crashing
  the node; the check reads the whole file at every start.
- Every stored block is a CRC32C-checked record, checked on every read. The explorer
  indexes are on disk in `state.redb`.
- The state (accounts, contracts) is still in memory, and grows with accounts and contracts, not with
  blocks (O16). The experimental `--low-memory` keeps accounts, contract
  storage and code on disk. A validator should not use it where strangers can deploy contracts (O26).
- Damage to an old record is found when it is read, by the weekly check while the node runs (which takes the block from
  another node again), or by `qchain db verify`, not at start. Until then the node counts as healthy. A start that
  would cut stored blocks other than the tip refuses and waits for the operator (`--repair-store`).
  Whatever is cut goes to `quarantine/`.
- One process per directory (`LOCK`), so a second node on the same key cannot share the files.
- A failed write stops the node (exit 74) instead of panicking. It warns when less than 2 GiB is free.
- Idle chains make one empty block per 30 s (node policy, `--idle-block-ms`): disk grows about 38 MB a day
  with 4 validators instead of 1.15 GB.
- The faucet limits claims per IP only.
- Sync trusts nothing but verifies every block from genesis, so a very long chain takes proportional time.
  A restore from a backup takes the same time: it executes every block too.
- A backup is a copy of public data and is not signed. Its digest finds damage, not forgery; a restore finds a forged block, but the genesis
  must be compared with one from elsewhere. It holds no keys.

## Reporting

This is a prototype on a test network, so there is no reward and nobody's money at stake. How to report a flaw: SECURITY.md in the root folder of the repository.
