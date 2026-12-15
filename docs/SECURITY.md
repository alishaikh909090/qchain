# Security assumptions and known limitations (v0.19.1)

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
   code have not been audited.
4. **A validator never runs two instances with one key, and is never restored from an older copy of its data
   directory.** Either looks like double-signing and is slashed (100%).
5. The operator's machine and disk are not compromised: seeds are unencrypted files (mode 0600).
6. Genesis is obtained and checked out-of-band (hash compared through another channel).
7. Wall-clock time is only used for timeouts and header timestamps; the protocol does not require
   synchronized clocks for safety.

## What the tests demonstrate (and don't)

Demonstrated by tests that were executed (see `RELEASE_NOTES.md`): the consensus rules above hold in a
deterministic simulation with offline, equivocating and restarting validators and an unreliable network;
a live five-process network keeps finalizing with one validator killed, halts with two killed, resumes after
restart, syncs a brand-new node, and slashes a double-signer; the transport rejects wrong-chain, oversized,
garbage and tampered handshakes; invalid, replayed and cross-chain signatures and certificates are refused.

Not demonstrated: behaviour with more than a handful of validators, on a real wide-area network, under sustained
load, or against an adversary who adapts to the implementation. A simulation proves the properties of the
*model*; the adapter (`node.rs`) is covered by the live tests, not by a formal proof.

## Known limitations and vulnerabilities

Consensus
- Leader equivocation (two signed proposals in one round) is slashable since v0.13.1 (`ProposalEvidence`).
- **No "amnesia" evidence**: a validator that violates the locking rule (votes for a block conflicting with its
  lock without a proof of lock) is not provably punishable with the current evidence format. Safety against
  < 1/3 faulty does not depend on it, but accountability is incomplete.
- **Validator-set changes are only applied at block boundaries**; the active set is capped at 100 by stake, and
  votes are not aggregated (every vote is 3.3 KB, so a full certificate is up to ~330 KB).
- **Re-gossip costs bandwidth**: after 6 s without progress every vote of the recent rounds is re-sent.
- Header time must not go backwards. It is not a validity rule against a real clock, but honest nodes refuse to
  vote for a proposal more than 15 s ahead of their own clock (since v0.15).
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
- The faucet limits claims per IP only.
- Sync trusts nothing but verifies every block from genesis, so a very long chain takes proportional time.

## Reporting

This is a prototype. If you find a flaw, open an issue in the repository you received it from.

- A malicious leader can still propose up to 1,000 transactions per block (the consensus cap), more than the
  300 honest leaders use; measured on 2 cores, about 1,450 transactions cost three rounds.
