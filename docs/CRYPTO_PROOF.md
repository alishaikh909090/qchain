# Proof that qchain's cryptography and protocol work

This shows, with tests anyone can re-run, that qchain really uses ML-DSA-65, SHA3-256, the hybrid
ML-KEM-768 + X25519 key exchange and ChaCha20-Poly1305, that each produces exactly the outputs the standards
require, and that finality, slashing, delegation and Bitcoin checkpoints behave as documented, to the coin.
It is evidence of correct implementation and use. It is **not** an audit: it does not prove the absence of
side channels, protocol flaws or bugs elsewhere.

## 1. Known-answer tests against NIST's own vectors

Source: NIST's Automated Cryptographic Validation Protocol server, `github.com/usnistgov/ACVP-Server`,
`gen-val/json-files` (the vectors NIST uses for FIPS 203/204/202 algorithm certification). The subset qchain
uses is in `tests/vectors/nist-acvp-subset.json`; the source commit is recorded inside it
(`c719d09b…`, 1 December 2026). Test code: `src/kat.rs`.

Every check compares qchain's output byte-for-byte with NIST's expected output, through the same functions the
node uses (`crypto::Keypair::from_seed`, `crypto::verify`, `crypto::sha3`, `fips203::ml_kem_768`).

| Algorithm | NIST test | Result |
|---|---|---|
| ML-DSA-65 (FIPS 204) | Key generation from seed | 25 / 25 identical public and private keys |
| | Signing, pure interface with context, deterministic | 15 / 15 identical signatures |
| | Signing, hedged (with NIST's randomness) | 15 / 15 identical signatures |
| | Verification | 3 valid accepted, 12 invalid rejected (modified message, commitment, z, hint), 15 / 15 as NIST expects |
| ML-KEM-768 (FIPS 203) | Key generation from seed | 25 / 25 identical encapsulation and decapsulation keys |
| | Encapsulation | 25 / 25 identical ciphertexts and shared keys |
| | Decapsulation, including tampered ciphertexts (implicit rejection) | 10 / 10 |
| | Encapsulation-key check (values out of range) | 10 / 10 |
| | Decapsulation-key check (hash mismatch) | 10 / 10 |
| SHA3-256 (FIPS 202) | Byte-oriented messages | 151 / 151 (the other 1,043 NIST vectors use bit lengths; qchain only hashes whole bytes) |
| | Monte Carlo (100 x 1,000 chained hashes) | 100 / 100 |
| | Long messages 1, 2, 4 and 8 GiB | 4 / 4 |
| X25519 (RFC 7748) | Diffie-Hellman example and 1,000-iteration test | all match |

**Browser wallet.** The wallet signs in the browser with a different library (`@noble/post-quantum`
0.8.0 for ML-DSA-65, `@noble/hashes` 2.5.0 for SHA3-256, the versions installed from
`wallet-src/package.json`). The same NIST vectors were run through it with `wallet-src/wallet_kat.mjs`
(`cd wallet-src && npm install && node wallet_kat.mjs`), including the wallet's own `keysFromSeed`:
keyGen 25/25, sigGen 15 deterministic + 15 hedged, sigVer 15/15 (3 accepted, 12 rejected), SHA3-256 151
vectors + Monte Carlo: all match. Changing one byte of a key or a signature in the vector file makes it report
mismatches.

Not tested because qchain does not use them: ML-DSA-44/87, ML-KEM-512/1024, HashML-DSA (pre-hash), the
"internal" ML-DSA interface.

**The test really checks.** Changing one byte of the NIST data (an ML-DSA key, an ML-DSA signature, a
valid sigVer message, an ML-KEM shared key, a SHA3 digest) makes the matching test fail; restoring the file
makes all pass again.

    cargo test --release kat -- --nocapture
    cargo test --release kat_sha3_ldt -- --ignored --nocapture     # 15 GiB, about 40 s

## 2. Where the node uses each algorithm

| Algorithm | Code | Used for |
|---|---|---|
| ML-DSA-65 | `crypto.rs` `Keypair`, `verify` | every transaction, vote, block proposal, handshake identity; the node rejects any signature that fails `verify` |
| SHA3-256 | `crypto.rs` `sha3`, `address_of`; `chain.rs` `state_root`; `p2p.rs` `session` | addresses, transaction and block ids, state root, handshake transcript, session key derivation |
| ML-KEM-768 | `p2p.rs` `connect` / `accept` | every node-to-node and client connection |
| X25519 | `p2p.rs` `connect` / `accept` | the same connections, combined with ML-KEM |
| ChaCha20-Poly1305 | `p2p.rs` `Reader` / `Writer` | all traffic after the handshake |

## 3. Seen on the wire between two real nodes

`tests/wire-proof.sh` starts two validator nodes and puts a recorder (`tests/wire_proof.py`) between them. The
recorder decodes the raw TCP bytes in Python, independently of the Rust code.

Handshake, as recorded:

| Message | Field | Bytes | Standard size |
|---|---|---|---|
| initiator to responder | ML-KEM-768 encapsulation key | 1,184 | 1,184 (FIPS 203) |
| | X25519 public key | 32 | 32 (RFC 7748) |
| responder to initiator | ML-DSA-65 public key | 1,952 | 1,952 (FIPS 204) |
| | ML-KEM-768 ciphertext | 1,088 | 1,088 |
| | X25519 public key | 32 | 32 |
| | ML-DSA-65 signature | 3,309 | 3,309 |
| initiator to responder | ML-DSA-65 public key and signature | 1,952 + 3,309 | as above |

- **Identity is SHA3-256 of the ML-DSA key.** Python's `hashlib.sha3_256(0x01 || public key)` of each key
  seen on the wire equals the address that node reports for itself (both nodes, every run).
- **Traffic is encrypted.** All 71 frames of 3,000 bytes or more after the handshake have 7.93 to 7.99 bits of
  entropy per byte (random data: 8).
- **Tampering is detected.** Flipping one bit of one encrypted frame makes the receiver drop the connection
  at once. Flipping one bit of the ML-KEM ciphertext makes the initiator refuse the handshake: node log
  `handshake rejected (dialing 127.0.0.1:9701): responder signature invalid`, no connection is made, and the
  two-validator chain cannot finalize a single block over that link.

Unit tests for the same properties: `p2p::tests::tampered_kem_ciphertext_is_refused` (real TCP handshake with
a bit flipped in the ciphertext) and `p2p::tests::session_keys_need_both_kem_and_x25519_secrets`.

## 4. Why both ML-KEM and X25519 matter

Session keys are `SHA3-256("qchain/p2p/v1/keys" || ML-KEM secret || X25519 secret || transcript)`, then
one key per direction. Changing either secret changes both keys (tested). An attacker must therefore break
**both**: a quantum computer can break X25519 but not (as far as is known) ML-KEM, and a flaw found in the
newer ML-KEM would still leave X25519. This is the same hybrid approach used by TLS 1.3 post-quantum key
exchange (X25519MLKEM768).

## 5. ChaCha20-Poly1305 (all traffic after the handshake)

Source: Google's Project Wycheproof (`github.com/C2SP/wycheproof`, `testvectors_v1/chacha20_poly1305_test.json`,
commit `c0cfeee0`, 29 November 2026), which includes the RFC 8439 example and vectors built to catch known
implementation bugs. File: `tests/vectors/wycheproof-chacha20-poly1305.json`. Test:
`kat::kat_chacha20poly1305_wycheproof`, through the same `chacha20poly1305` crate and API the transport uses.

| Vectors | Result |
|---|---|
| 256 valid (including RFC 8439) | encryption gives exactly the published ciphertext and tag; decryption the plaintext |
| 60 invalid (modified tags, Poly1305 edge cases) | all rejected |
| 9 with nonces other than 96 bits | not applicable: qchain only builds 96-bit nonces (a fresh key per connection and direction, counter nonce) |

One changed byte in a valid vector makes the test fail.

## 6. Finality needs more than 2/3 of the stake

Test `demo::tests::finality_needs_more_than_two_thirds_of_stake` builds real blocks, signs real precommits and
asks the chain to commit them:

| Validators' stake | Who signed | Share of stake | Result |
|---|---|---|---|
| 100k, 100k, 100k | 2 of 3 | exactly 2/3 | refused |
| 100k, 100k, 100k | 3 of 3 | 3/3 | final |
| 4 x 100k | 2 of 4 | 1/2 | refused |
| 4 x 100k | 3 of 4 | 3/4 | final |
| 400k, 100k, 100k, 100k | the three small ones (3 of 4 validators) | 3/7 | refused |
| 400k, 100k, 100k, 100k | the large one and one small (2 of 4 validators) | 5/7 | final |
| 400k, 100k, 100k, 100k | the large one alone | 4/7 | refused |

Votes are weighted by stake, not counted by head; exactly 2/3 is not enough. After a block is final, a different
block for the same height is refused. Safety under attack (equivocating leaders, Byzantine voters, crashes,
lost and delayed messages) is checked by the consensus simulation over thousands of random runs, and live by
`testnet-byzantine.sh` (one of four validators down: chain continues; two down: no block is finalized).

## 7. Slashing, delegation and supply, to the coin (live)

`tests/proof_economics.py` runs four real validator nodes and reads every number from the node's API, then
recomputes it from the published rules:
(numbers from one recorded run; how many blocks val0 proposes varies run to run, and the script checks the
rule every run: in a second run val0 proposed 7 of 15 blocks and alice received exactly 7 x 450 = 3,150)

| What | Chain said | Rule | Match |
|---|---|---|---|
| alice delegated 100,000 to val0 (stake 200,000, commission 10%); val0 proposed 6 of 15 blocks | alice +2,700 | 6 x (1,000 x 100k/200k - 10%) = 6 x 450 | yes |
| val3 (own 100,000 + bob's 60,000) double-signs | val3 stake 160,000 -> 0, tombstoned | whole bonded stake | yes |
| | burned +144,000 | 90% of 160,000 | yes |
| | reporter's evidence in block 21 | reporter gets 10% = 16,000 | on chain |
| | bob's delegation gone | delegators share the slash | yes |
| val2 offline | jailed, stake 100,000 -> 99,000, burned +1,000 | 1% after more than 50 missed of the last 100 blocks (protocol 1: 10 in a row) | yes |
| supply after every step | e.g. 2,287,000 | genesis 2,400,000 + minted 32,000 - burned 145,000 | yes |
| chain with val3 slashed and val2 jailed | keeps finalizing | | yes |

A leader that signs two different proposals for one round is slashed the same way (`testnet-leader.sh`, live:
val3 stake 100,000 -> 0, 90,000 burned). Downtime and double voting are also in `testnet.sh`.

## 8. Bitcoin checkpoints

What is proven (`tests/proof_anchor.py`, with the independent `python-bitcoinlib` 0.12.2):

- A running network's checkpoint payload is `"QCH2" | chain id | height | block hash` (48 bytes); decoded in
  Python, its hash equals the block hash the explorer reports.
- python-bitcoinlib builds and signs a standard Bitcoin transaction carrying it in an `OP_RETURN` output and
  verifies the signature with its own script interpreter. The output is a provably unspendable data output of
  50 bytes (Bitcoin Core relays up to 83).
- `qchain verify-anchor` reads that transaction: MATCH (exit code 0). With one byte of the hash changed:
  MISMATCH with both full hashes (exit code 1). An anchor for a height the node has not reached: UNKNOWN
  (exit code 3). A transaction without qchain data or for another chain id: refused.
- A node holding a checkpoint refuses a forged history signed with the genuine (old) validator keys, which a node
  without the checkpoint accepts (`qchain selftest`, "Bitcoin anchoring + long-range attack").

The transaction in this script spends an input that does not exist on Bitcoin, so it is built and verified but not broadcast. A real one is on
Bitcoin testnet4 since 2026-12-14; `anchor-replay.sh` checks it with its merkle proof and headers. What is **not** done: a checkpoint on
Bitcoin mainnet. Publishing is an operator procedure (`DEPLOY.md`), not automated.

Bugs this exercise found and fixed: `verify-anchor` returned exit code 0 on a mismatch, printed hashes so short
that a change in the last byte was invisible, and hung for 10 s then crashed on an anchor beyond the node's height.

## 9. How the live scripts are checked

Before this review, five of the live scripts (`testnet.sh`, `testnet-delegate.sh`, `testnet-genesis.sh`,
`testnet-public.sh`, `testnet-recovery.sh`) printed what happened but did not check it, so "exit 0" only meant
the script ran to the end. They now check every expected outcome and exit 1 on any failure, like the others.

## 10. Limits of this evidence

- The ML-DSA and ML-KEM code is the open-source `fips204` and `fips203` crates (versions 0.5.2 and 0.5.0); SHA3 is the
  RustCrypto `sha3` crate. qchain does not implement these algorithms itself. Passing NIST vectors shows the
  outputs are correct; it is not a FIPS 140-3 module certification, and constant-time behaviour was not measured.
- The wallet test checks the library versions installed from `package.json`; the bundled `src/wallet.js` was
  built from that package file but its exact bundled bytes were not re-tested separately.
- No independent audit has been done.
