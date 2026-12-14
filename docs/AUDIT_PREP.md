# Pre-audit review (v0.15.1)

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

Also new since the last tagged review: Bitcoin confirmation proofs (`src/spv.rs`, v0.14), with tests against
real Bitcoin data and an independent Python encoder.

## Open (known, not fixed)

| # | Severity (our estimate) | Area | Finding |
|---|---|---|---|
| O1 | Medium | Dependencies | `bincode` 1 is unmaintained (RUSTSEC-2025-0141). It defines the consensus encoding of blocks, votes and transactions. Untrusted input is decoded with a size limit (`crypto::de`), and no vulnerability is known, but the encoding should move to a small, specified, hand-written format before mainnet. |
| O2 | Medium | Economics | No minimum fee or fee priority: zero-fee transactions are accepted. Spam is bounded only by mempool caps (10,000 total, 64 per sender) and the need for funded accounts. Reporter reward (10%) and all slashing percentages are testnet placeholders, not analysed. |
| O3 | Low | Networking | The handshake responder performs an ML-KEM encapsulation and an ML-DSA signature before the initiator has authenticated, so cheap connection attempts cost the node real CPU. Now bounded per IP (F8) and overall; many IPs can still make a node sign; a stateless cookie would close it. |
| O4 | Medium | Consensus | Lock violations ("amnesia") are not slashable; only double prevotes, double precommits and double proposals are. |
| O5 | Medium | Scale | No cap on the number of validators; block reward payout loops over a validator's delegators every block; votes are not aggregated (each ML-DSA-65 signature is 3.3 KB). Fine for a testnet, not for hundreds of validators. |
| O6 | Low | HTTP API | Single-threaded server, `Access-Control-Allow-Origin: *`, search endpoints scan the whole chain. Run the API on a non-validator node behind a reverse proxy. |
| O7 | Low | Keys | Validator and wallet seeds are written unencrypted unless `--encrypt` / `encrypt-key` is used (a warning is printed at start-up). |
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
