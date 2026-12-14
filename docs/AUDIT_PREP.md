# Pre-audit review (v0.15.0 – v0.17.1)

An internal review done before engaging an external auditor. It is **not an audit**: it was done by the
same team that wrote the code, in one pass, and it will have missed things. Its purpose is to remove the
cheap findings so an auditor's time goes to the hard ones, and to list honestly what is still open.

Scope: all Rust in `src/` (consensus, state transition, transport, storage, HTTP API, anchoring, SPV), the
browser wallet (`wallet-src/`), and dependencies (`cargo audit`).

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

About 187 million executions in total. Still short of what an auditor would run (days), and
`state_machine` remains the slowest target (every step re-encodes the state to check that refused
transactions change nothing).

Check that the harness can find bugs: a supply bug planted in the transfer code (one extra coin credited
on transfers above 500,000) was caught by `state_machine` within seconds, then removed.

Limits: about 12 minutes per target on 2 CPU cores, which finds shallow bugs, not deep ones; an auditor would
run for days. `state_machine` skips ML-DSA signatures (it tests the accounting) and does not cover
multi-round consensus; consensus is covered by the unit tests and the live Byzantine network scripts.

## Open (known, not fixed)

| # | Severity (our estimate) | Area | Finding |
|---|---|---|---|
| O1 | — | Encoding | Addressed: `docs/PROTOCOL_SPEC.md` (v0.17) specifies the encoding, transactions, state transition, block validity, consensus, handshake and storage, with pointers to golden vectors; it still needs an outside reader to check it against the code. |
| O2 | Medium | Economics | A minimum relay fee exists now (F11), but there is no fee market: the fee is flat, blocks do not order by fee, and the fee is not consensus-enforced. Reporter reward (10%) and all slashing percentages are testnet placeholders, not analysed. |
| O3 | Low | Networking | (Mostly fixed, F17.) Handshakes are now rate-limited per IP and capped at 32 in progress, but an attacker with many IP addresses can still make a node do ML-KEM and ML-DSA work for each; a stateless cookie or client puzzle would close it. |
| O4 | Medium | Consensus | Lock violations ("amnesia") are not slashable; only double prevotes, double precommits and double proposals are. Deliberately deferred: an amnesia attack is a validator that precommitted a block in one round and later prevotes another without a proof-of-lock that frees it. Unlike double-signing, this cannot be shown by two signed messages, because the offence is the *absence* of a justification; proving it needs an interactive accountability protocol run after a fork (collect every validator's votes for the height, blame those who cannot justify). CometBFT, the most used Tendermint engine, also does not slash amnesia. Safety does not depend on it: with less than 1/3 of stake faulty, amnesia cannot cause a fork; it only matters for assigning blame after a >1/3 attack. |
| O5 | Low | Scale | Active set capped at 100 (F12) and, under protocol 2, rewards no longer loop over delegators (F20). Votes are still not aggregated (each ML-DSA-65 signature is 3.3 KB, so a full certificate is up to ~330 KB). |
| O6 | Low | HTTP API | (Mostly fixed, F18.) Requests are still answered on the node's consensus thread; run the public API on a non-validator node behind a reverse proxy. |
| O7 | — | Keys | Fixed (F19): key files are encrypted by default. |
| O8 | — | Cryptography | `fips203`, `fips204` and `@noble/post-quantum` match NIST's ACVP vectors (see CRYPTO_PROOF.md) but are not audited libraries, and their timing side channels have not been assessed. |
| O9 | Low | Privacy | The responder's long-term identity key is sent before the initiator authenticates. |
| O10 | — | Long-range | A new node without a checkpoint file can still be fed a long-range fork (weak subjectivity). Bitcoin anchoring narrows this only for nodes that load checkpoints. SPV proofs show work, not that headers are Bitcoin's best chain. |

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
