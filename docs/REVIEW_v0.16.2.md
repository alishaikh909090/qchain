# Internal security review, v0.16.1 → v0.16.2

Not an audit. A read-only review of qchain v0.16.1 (commit e7ae441) on Dec 15, 2026, done by the same
team that wrote the code, following the *finecomb* code review and security audit checklist. Confirmed
issues were then fixed in v0.16.2. Its purpose is the same as `AUDIT_PREP.md`: remove the findings an
auditor would otherwise spend time on.

## Scope and what was checked

- **Target:** `src/` (consensus, state transition, block validation, node message handling, P2P
  handshake, HTTP API, codec, keystore, SPV, anchoring) and the browser wallet (`wallet-src/`,
  `src/wallet.html`). Excluded: `target/`, `fuzz/target/`, `net/`, test-only code except where it shows
  intended behaviour.
- **Threat model:** any internet host can open a P2P connection (the handshake authenticates a key,
  not membership) and call the HTTP API; up to 1/3 of active stake may be Byzantine; Bitcoin data is
  supplied by an untrusted source.
- **Checked against:** the checklist's five per-object question lists, its root-cause facets (validation
  and trust; representation; lengths and parsing; state and timing; consistency and completeness;
  resources and observability; process), specialty 4.45 (blockchain nodes and consensus) and the
  historical blockchain-protocol patterns (fast paths that skip checks, amount overflow, verification
  caches with ambiguous keys, non-canonical encodings).
- **Partially checked:** `consensus.rs` (the round engine) was read through its bounds and existing
  tests (1,175 lines), not line by line. The browser wallet was checked for key storage and HTML
  injection only.
- **Not checked:** timing side channels of the ML-DSA / ML-KEM libraries (needs dedicated tooling);
  dependencies beyond `cargo audit`; deployment and host configuration.

## Findings

| # | Severity | Status | Finding |
|---|---|---|---|
| R1 | **Critical** | **Fixed** (confirmed by a proof of concept before and after) | **Any peer could crash a node with one message.** `GetBlocks { from }` computed `from as usize + SYNC_BATCH + 1`; with `from = u64::MAX` this overflowed, and release builds keep overflow checks on, so the node process panicked and exited. Anyone can complete the handshake (it authenticates a key, not membership), so one connection could take down every reachable node, validators included. Fuzzing did not find it because the node's message handlers were not a fuzz target. Fix: `sync_range()` with checked conversion and saturating arithmetic; test `sync_range_is_safe_for_any_peer_value`; the proof of concept no longer crashes the node. |
| R2 | Medium | **Fixed** | **Dust delegations.** A delegation could be 1 coin, and every block pays the proposer's delegators one by one, so many tiny delegations made every block slower and the state bigger at almost no cost. Fix: consensus rule `MIN_DELEGATION = 1,000` (new delegations only; undelegating any amount still works). Test `delegation_minimum`. The real fix for payout cost is a reward-index design (AUDIT_PREP O5). |
| R3 | Medium | **Fixed** | **Outbound slots could be held forever by addresses a peer handed us.** A node dials at most 16 addresses, and a dialer never gave its slot back, so the first peer to send a `Peers` list of dead or attacker-controlled addresses could leave the node unable to dial anyone else (a step toward an eclipse attack). Fix: a learned address that fails 10 dial attempts in a row frees its slot; seeds and addresses from `peers.txt` at start-up are still dialed forever. |
| R4 | Low | **Fixed** | **Wallet page could be framed by other sites** (clickjacking against a page that holds keys). Fix: `X-Frame-Options: DENY`, `Content-Security-Policy: frame-ancestors 'none'`, `X-Content-Type-Options: nosniff` on every HTTP response. |
| R5 | Medium | Fixed in v0.17 (protocol 2) | **A proposer chooses which precommits beyond 2/3 go into `last_commit`**, and a validator is jailed and slashed 1% after 10 *consecutive* missed blocks. Proposers controlling 10 blocks in a row could therefore jail and slash an honest validator by leaving out its signatures. Fix needs a consensus change (a sliding window such as "missed more than half of the last N blocks", as Cosmos does, and/or rewarding inclusion of extra signatures); planned with the reward-index redesign. |
| R6 | Low | Fixed in v0.17 (protocol 2) | Downtime is counted against the *current* active set, but `last_commit` was signed by the set before the previous block: a validator that joins the active set is charged one miss it could not avoid. Harmless with the 10-block threshold; fixed by R5's redesign. |
| R7 | Low | Open | The round-0 leader is drawn from the previous block's hash, which that block's proposer can influence (for example by its timestamp), so it can bias who leads the next height. Standard weakness of hash-based leader selection; a VRF or a commit-reveal beacon would remove it. |
| R8 | Low | Open | Nodes dial any address a peer gossips, including loopback and private ranges, so a peer can make a node open TCP connections inside its own network (limited: the node only sends a handshake). Option: refuse private and loopback addresses unless the node itself advertises one. |
| R9 | Info | Open | The HTTP API reads at most 16 KB of request body, so evidence transactions (two 3.3 KB signatures plus a public key, hex encoded) cannot be submitted over HTTP. Nodes submit evidence themselves over P2P, so slashing still works. |
| R10 | Info | — | Transaction ids cover the signature, so they are only as non-malleable as ML-DSA signatures are strongly unforgeable (FIPS 204 is designed for this, and `sigDecode` rejects malformed hints). Stated so an auditor can check the library. |

Checked and found sound: the transfer fast path does every check the general path does before it
(chain id, key binding, nonce, cost, balance) and is all-or-nothing; the post-state cache used at
commit is keyed by the block hash *and* the tip it was executed on, and the commit path re-checks the
transaction and last-commit roots that the hash covers, so a cached result cannot be reused for a
different block; signatures in `last_commit` and in certificates are checked only after cheap
membership and duplicate checks (at most one verification per active validator); evidence is bound to
chain id, kind, height and round and refused outside the unbonding window or from the offender itself;
API numbers (`limit`, `before`, block height) are clamped or checked before use.

## Verification of the fixes

- Proof of concept (a peer that completes the handshake and sends `GetBlocks { from: u64::MAX }`):
  v0.16.1 node exited with `attempt to add with overflow` at `node.rs:1241`; v0.16.2 node keeps running
  and keeps producing blocks after `u64::MAX`, `2^63 - 1`, `0` and `1`.
- 102 unit tests, clippy (0 warnings), self-test, the 8 live network scripts and `anchor-replay.sh`:
  results in `RELEASE_NOTES.md`.
