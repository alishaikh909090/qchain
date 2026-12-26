# qchain technical whitepaper (v0.34.0)

Status: research prototype. Not audited, not production-ready, no real value should ever depend on it.
This document describes what the code in this repository does; anything not implemented is listed in
`SECURITY.md` under "Known limitations".

## 1. Goals

A small proof-of-stake layer 1 whose cryptography contains no elliptic-curve signatures, so that a
future quantum computer running Shor's algorithm cannot forge a signature or derive a private key from a
public key. Where a classical primitive is kept (X25519 in the transport handshake) it is combined with a
post-quantum one so that both must be broken.

## 2. Cryptography

| Use | Primitive | Notes |
|---|---|---|
| Account, validator, vote, proposal and handshake signatures | ML-DSA-65 (FIPS 204), crate `fips204` | pk 1952 B, sig 3309 B. A 32-byte seed deterministically derives the key pair. |
| Hashing, addresses, block / tx ids, state root | SHA3-256 | address = SHA3-256(0x01 scheme byte \|\| public key) |
| Transport key agreement | ML-KEM-768 (FIPS 203, crate `fips203`) + X25519 (`x25519-dalek`) | session key = SHA3-256(kem secret \|\| x25519 secret \|\| transcript); X25519 low-order points are rejected |
| Transport encryption | ChaCha20-Poly1305 | one key per direction, strictly increasing 64-bit counter nonce; any replayed, dropped, reordered or modified frame fails authentication and closes the connection |

No custom primitives are used. Everything above is a maintained library implementation of a standard.

### Domain separation

Every signature is made with a distinct FIPS 204 context string, so a signature produced for one purpose
is never valid for another:

| Context | Signs |
|---|---|
| `qchain/tx/v1` | transaction body (includes chain id and nonce) |
| `qchain/vote/v1` | `(chain_id, kind, height, round, block hash or nil)` — prevotes and precommits |
| `qchain/proposal/v1` | `(chain_id, height, round, pol_round, block hash)` |
| `qchain/p2p/v1/responder`, `/initiator` | handshake transcript, one context per role |

Votes bind the chain id, kind, height and round, so a vote cannot be replayed on another network, at another
height or round, or as the other vote type (tested in `vote_signatures_cannot_be_replayed_elsewhere`).

### Key storage

Seeds are files `keys/<name>.seed`, created with mode 0600 from the first byte (`create_new`, no
overwrite) and encrypted with a passphrase (Argon2id, ChaCha20-Poly1305) unless `--plaintext` is given for a throwaway network. A running
node holds its seed in memory. The browser wallet
stores its seed encrypted with PBKDF2-HMAC-SHA256 (600k iterations) + AES-GCM.

## 3. State and transactions

Account model. An account holds `balance`, `nonce` and, after its first spend, its public key (the key is
revealed once; later transactions omit it and save about 1.9 KB). A transaction signs
`(scheme, from, kind, fee, nonce, chain_id)`; the nonce must equal the account nonce (replay protection),
the chain id must match.

Transaction kinds: `Transfer`, `Stake`, `Unstake`, `Unjail`, `Delegate`, `Undelegate`, `SetCommission`,
`Evidence`, `ProposalEvidence`, `ClaimRewards` (protocol 2), and `Deploy`, `Call`, `Upgrade` and `SetAdmin` (protocol 3, §3.1).

Block rules beyond execution: at most `MAX_BLOCK_TXS` = 1,000 transactions (honest leaders propose at most
300), and header time may not be earlier than the parent's (a leader whose clock is behind repeats the parent's time).

State root (protocols 1 and 2): SHA3-256 over a domain tag, then every account as (address, balance,
nonce, has-key flag) in address order, then the full validator set, unbonding queue, delegations and
supply counters. Protocol 3 replaces the full hash by the roots of Merkle crit-bit trees, one per map
(accounts, validators, delegations, reward records, contracts, code, contract storage), kept up to date
as the maps change, so a block costs hashing for what it changed: at 1,000,000 accounts with 300
changed, 5 ms instead of 175 ms. The public key
itself is not hashed: a key is stored only after it was checked to hash to the account address, so the
address commits to it. This made the root 35x cheaper (2 ms instead of 72 ms at 10,000 accounts).

All arithmetic on amounts is checked (`checked_add`) or widened to `u128` before multiplying; the genesis
supply is capped at 2^60 so sums and the `3x`/`2x` quorum products cannot overflow; release builds also
enable `overflow-checks`.

### 3.1 Smart contracts (protocol 3)

Contracts are WebAssembly modules, written in Rust with the `qchain-sdk` crate (`contracts/`), deployed
with a `Deploy` transaction and run with `Call`. Every validator runs them in the wasmi interpreter with
fuel metering: the transaction buys gas (fee ≥ 1 coin per 1,000,000 gas, at most 20 M per transaction and
100 M per block) and the contract stops when it runs out. A contract has its own key-value storage and
coin balance, sees its caller, the coins sent and the block height, can pay out its own coins, return
bytes, record events, and call other contracts (the callee sees it as the caller; a failed callee is
undone on its own; a contract that is already running cannot be called again, which rules out
re-entrancy attacks; at most 8 contracts deep). It cannot read other contracts' storage directly.
Contracts are immutable unless deployed with an admin, who may replace the code (same address,
storage and coins; the new code's `migrate` runs once) and may hand the role on or give it up for
good, after which the code can never change.

What keeps validators in agreement: the interpreter is pinned to one version (its fuel costs are the
gas schedule), modules are compiled eagerly so cost never depends on history, floating point and other
non-deterministic features are refused at deploy, memory is capped at 1 MiB and call depth at 256, and
each transaction's receipt (success, gas used, return value, events, error) is part of the state root.
A failing call keeps its fee and undoes everything else. Contract addresses are
`SHA3("qchain/contract/v1" ‖ deployer ‖ nonce)`, so no key controls one. Full rules: PROTOCOL_SPEC §16.

Example contracts: a counter and an upgrade of it, a fixed-supply token, a piggy bank that holds real coins, and a token faucet that calls the token. On a local
4-validator network a token transfer used 158,618 gas and finalized in about one second; a call that
overspent its tokens was refused by the contract and cost the sender only the 2-coin fee
(`testnet-contracts.sh`).

## 4. Consensus

Tendermint-style BFT with stake-weighted voting. Safety is argued in `src/consensus.rs` and exercised by a
deterministic adversarial simulation (§4.5). No claim of security is made beyond what those tests and the
live multi-process test demonstrate.

### 4.1 Validator set and leader

The active validator set (bonded stake >= `MIN_STAKE`, self-stake >= `MIN_SELF_STAKE`, not jailed, not
tombstoned; of those, the `MAX_ACTIVE_VALIDATORS` = 100 with the most stake, ties to the lower address) is fixed for a height; it only changes when a block commits. The leader of round 0 is
chosen by stake-weighted draw from `SHA3(prev block hash || height)`; round r's leader is the validator r
places after it in the (address-ordered) active set, so every validator leads once in any n consecutive rounds
and f offline validators can waste at most f rounds in a row.

This draw has a weakness that was found late (AUDIT_PREP F62): the maker of a block can try block hashes until the draw falls on itself, so one validator can lead every block. The draft of
protocol 5 replaces the draw by a fixed order by stake (Tendermint's proposer priority; PROTOCOL_SPEC §17.8).

### 4.2 Rounds

At each height, round `r` runs:

1. **Propose.** The leader broadcasts a signed proposal (`block`, `round`, `pol_round`). A fresh block has
   `pol_round = None`. A leader that already holds a *valid* block (it saw > 2/3 prevotes for it in an
   earlier round) re-proposes that block with `pol_round` = that round.
2. **Prevote.** On a valid proposal a validator prevotes the block unless it is *locked* on a different one
   (see below); otherwise it prevotes nil. On propose-timeout it prevotes nil.
3. **Precommit.** On > 2/3 prevotes for a block in round `r` it **locks** on it (locked round = `r`) and
   precommits it. On > 2/3 nil prevotes, or prevote-timeout, it precommits nil.
4. **Decide.** > 2/3 of stake precommitting the same block in *any* round finalizes it.
5. If no decision, the precommit-timeout starts round `r+1`. Timeouts grow with the round
   (propose 3 s + 1 s/round, prevote and precommit 1 s + 0.5 s/round). Seeing messages of a higher round from
   > 1/3 of stake makes a lagging validator jump to that round.

**Locking / unlocking.** A locked validator prevotes only its locked block. It accepts another block in a
later round only with a *proof of lock* — a re-proposal whose `pol_round` is >= its locked round and for which
it has seen > 2/3 prevotes. This is the rule that makes two different blocks unable to be decided.

**Equivocation counting.** A validator that signs two different votes of one kind in one round counts once
for each value (as in the Tendermint paper). That preserves safety (two quorums still share an honest
validator) and is required for liveness: a Byzantine validator must not be able to hide its vote for the one
block everybody else saw. Its two signatures are evidence (§6.2).

### 4.3 What a block certificate is

Block `N` is final when it carries (in block `N+1`'s `last_commit`, so each vote is stored once) the
precommits of one round for its hash, from > 2/3 of the stake that was active at height `N`. The precommit
carries its round, which is part of what was signed. Verification is deterministic and independent of the
node that built the certificate: `Chain::check_votes` / `validate_proposal` re-verify every signature.

### 4.4 Safe restarts

Before any vote leaves a validator's machine, the consensus engine's state — current round and step, locked
and valid values, **every vote it has signed**, the rounds it already proposed in, and the bodies of the
locked/valid blocks — is written to `consensus.bin` with write-to-temp, `fsync`, rename, directory `fsync`.
On restart the state is restored, so a validator can neither sign a conflicting vote for a round it already
voted in, nor forget a lock, nor propose twice in a round. The engine additionally refuses to emit a vote that
contradicts an entry in its signed-vote table whatever the inputs.

**Operator rule:** never run two processes with the same validator key and never restore a validator from an
older copy of its data directory; either looks exactly like double-signing and is slashed. A validator whose disk is lost
comes back from a backup of the blocks (`qchain db restore`) and signs nothing until a block whose time is later than the restore is
final: it can only have signed for lower heights (docs/STORAGE.md, "Backup and restore").

### 4.5 Evidence it works

`cargo test` runs `src/consensus/tests.rs`: unit tests for every rule plus a simulation in which honest
engines exchange messages through an adversarial network (drops, long delays, duplicates before a global
stabilisation time), Byzantine validators send arbitrary conflicting votes and proposals, validators crash and
restart from their persisted snapshot, and the harness asserts after every run that no two honest nodes
decided different blocks and (after stabilisation, with < 1/3 of stake faulty) that every honest node
decided. See `RELEASE_NOTES.md` for what was executed. The harness found, and we fixed, four liveness defects during development: an equivocating validator's
second vote was dropped instead of counted for its own value (hiding a proof of lock); a restarted engine
forgot its own votes when counting quorums; a per-validator cap on stored values let a Byzantine validator
hide the one vote that completes a proof of lock; and votes lost in transit were never re-sent, leaving nodes
in an old round. The last is why the node periodically re-gossips (`ARCHITECTURE.md` §3).

## 5. Staking and economics

Constants are in `src/chain.rs`.

| Parameter | Value |
|---|---|
| `MIN_STAKE` | 10,000 |
| `MIN_SELF_STAKE` | 5,000 |
| `MAX_ACTIVE_VALIDATORS` | 100 |
| `MIN_DELEGATION` | 1,000 (new delegations) |
| `MIN_RELAY_FEE` (node.rs, mempool policy) | 1 (evidence, unjail exempt) |
| `BLOCK_REWARD` | **1,000** per block, minted, paid to the block's proposer's pool (see below) |
| `UNBOND_BLOCKS` | 20 |
| `DOWNTIME_MAX_MISSED` of `DOWNTIME_WINDOW` / `JAIL_BLOCKS` | jailed after more than 50 missed of the last 100 blocks / for 15 (protocol 1: `JAIL_AFTER_MISSED` = 10 in a row) |
| `DOWNTIME_SLASH_BPS` | 100 (1%) of own stake and of every delegation |
| Double-sign slash | 100% of bonded and still-unbonding stake; validator tombstoned forever |
| `REPORTER_REWARD_PCT` | 10% of the slashed amount to whoever submitted the evidence, rest burned |
| Commission | default 10%, max 50%; an increase applies `COMMISSION_DELAY` = 20 blocks after it is announced, a decrease is immediate |

Reward split: the proposer's block reward is shared pro rata between the validator's own stake and its
delegators; the validator takes its commission on the delegators' part; integer-division dust goes to the
validator. `supply = genesis + minted - burned` is asserted in the self-test.

**Rewards by index (protocol 2 and later).** The rule set is fixed in `genesis.bin`: protocol 1 is
every chain made up to v0.16, which keeps replaying under its old rules; 2 (v0.17) added this index and the downtime window; 3 (v0.18), which new
networks get, added contracts. Under protocol 2 and later a block no longer pays each delegator: it raises the proposer's *reward index*
(delegators' share, minus commission, per delegated coin, in 64-bit fixed point) and adds the coins to a
reward pool that is part of the supply. A delegation records the index when it last settled; it is paid
`amount x (index now - index then)` when it changes (delegate, undelegate, slash) or when its owner sends
`ClaimRewards`. Block cost no longer grows with the number of delegators.

In the draft of protocol 5 the reward counts time (30 coins a second) and not blocks, so that a busy chain does not make more
coins than a quiet one (PROTOCOL_SPEC §17.4). Waiting times there are times, too: seven days until coins taken out of stake come back, and as long evidence is accepted (§17.10).

The reward is a placeholder
for a testnet; there is no inflation schedule or fee market design.

## 6. Slashing evidence

### 6.1 Downtime
Tracked from `last_commit`: under protocol 1 a validator absent from the certificate for 10 consecutive
blocks is jailed and slashed 1%. Under protocol 2 and later it is jailed and slashed 1% once it has missed more than
50 of the last 100 blocks it was asked to sign (the set that signed the previous block, so a validator
that just joined is not charged for a block it could not sign). A proposer chooses which signatures beyond
2/3 go into `last_commit`, so the window means a few hostile proposers can no longer jail an honest
validator by leaving its signature out. Either way it can `Unjail` after 15 blocks (the node does this
automatically).

### 6.2 Double signing
`Evidence {offender, kind, height, round, hash_a, sig_a, hash_b, sig_b}`: two different values for the same
vote kind, height and round, both valid ML-DSA signatures over the canonical vote bytes of this chain.
Evidence is valid for `UNBOND_BLOCKS` blocks after the height, so a validator cannot unbond and escape.
Evidence for the same vote cannot be redeemed twice because the offender is tombstoned.

### 6.3 Leader equivocation
`ProposalEvidence {offender, height, round, pol_a, hash_a, sig_a, pol_b, hash_b, sig_b}`: two different
proposals (block hash and/or proof-of-lock round differ) for the same height and round, both valid ML-DSA
signatures over `proposal_bytes` with the proposal context. An honest leader signs one proposal per round
(the rounds it proposed in are persisted before it sends, so a restart cannot make it sign twice). Every node
that sees two such proposals submits the evidence; the penalty is the same as for double voting. Live test:
`testnet-leader.sh`.

What is *not* slashable today: signing votes for a locked-conflicting block (no "amnesia" evidence is
implemented).

## 7. Bitcoin anchoring

See `ARCHITECTURE.md` §6. Payload v2 = `"QCH2" || chain_id(u32 BE) || height(u64 BE) || block hash` (48 bytes) in
an OP_RETURN output. Implemented and tested offline: payload creation, strict raw-transaction parsing,
chain-id replay protection, a fail-closed `checkpoints.txt` loader, and refusal by a node of any block that
conflicts with a loaded checkpoint.

qchain also verifies that an anchor transaction is *confirmed* (SPV, `src/spv.rs`): the
transaction's txid (witness stripped; 64-byte transactions refused) must be in a BIP37 partial merkle tree
(the format of Bitcoin Core's `gettxoutproof`; duplicate-subtree ambiguity CVE-2012-2459 refused), the tree must
hash to the merkle root of the first header, and the headers must link and each meet its own proof-of-work
target, which may not be easier than the network's limit. The operator sets the confirmations required
(default 6) and a minimum total work (default 2^80 expected hashes on mainnet). Tested against real Bitcoin
mainnet data (genesis block and block 1) and against blocks built by an independent Python encoder.

Limits: SPV proves that work was spent, not that the headers are on Bitcoin's best chain; faking N
confirmations costs N blocks of mining at the stated difficulty, which the work floor makes expensive on
mainnet. On testnet (difficulty-1 blocks allowed) and signet (security is a block signature, not checked
here) a proof shows the format only.

**Published on a public network.** On 2026-12-14 the checkpoint for height 30 of a 4-validator qchain network
(chain id 20261214, block `dd2df45ddff56b9e699fc7551afdf5afb5524d54b85c99a6284eab0693b082d1`) was published on
Bitcoin testnet4 in transaction `fff94e32222ce79e5a11000527d91dc59c736aed320c4b8d1eb4775d82c0348c`
(block 166456; https://blockstream.info/testnet4/tx/fff94e32222ce79e5a11000527d91dc59c736aed320c4b8d1eb4775d82c0348c). An observer node that replayed the network from its genesis verified it with
`verify-anchor --proof --headers`: 12 confirmations, MATCH. `anchor-replay.sh` repeats the check. Testnet coins
are free, so this shows the workflow end to end, not economic security. **Not done yet:** mainnet, automatic
publication.

## 8. Networking

Authenticated encrypted TCP (see §2). Peer discovery from seeds, peers remembered across restarts, per-peer
token-bucket rate limits with temporary identity bans, inbound/outbound connection caps, bounded send queues,
bounded decoder for untrusted bytes, a 16 KB frame cap before authentication and 16 MB after. Nodes sync by
requesting batches of blocks (at most 2 MiB per reply) and re-verifying every block and
certificate from genesis. A block travels as a list of transaction ids, since its peers have most of the transactions already, and only what is
missing is asked for. Active validators and the operator's own seeds are listened to first, and what a stranger may have waiting is limited, so that a flood cannot keep the validators' votes away. A heartbeat pings a node peer that has been quiet for 5 s and drops one
silent for 15 s, so a link that drops packets is redialed instead of waiting for TCP's retransmission backoff.
Read-only contract calls are answered by worker threads on an O(1) snapshot of the state, never on the
consensus thread.

### 8.1 What a node keeps

Final blocks are in an append-only log of checksummed records; a small database holds their positions and the explorer's indexes and can be rebuilt from
the log. A restart resumes from a state snapshot that is checked against two stored headers. While the node runs it reads its old
blocks once a week and takes a damaged one from a peer again, after checking it against the hash, the keys and the length it knows. A backup
is one file with the genesis and every block; a restore executes all of them (docs/STORAGE.md).

## 9. Load and scale measurements

Unless a row says otherwise, the numbers were measured on a single 2-core cloud machine running all 4 validators, with the version named or, without one, v0.13. They
show behaviour, not production capacity. They are not an independent benchmark and say nothing about a network
of separate servers.

| Test | Result |
|---|---|
| 10 wallets, 30 transfers (CLI) | 30/30 finalized; every balance matched an independent calculation |
| 1,000 wallets in genesis, 200 random transfers (8 parallel) | 200/200 finalized; all 1,000 balances read from a second node matched; total = 1,000,000,000 minus 200 fees |
| 10,000 wallets in genesis (408 KB genesis, created in 5 s), 3,000 transfers (16 parallel CLI processes) | 3,000/3,000 finalized in 238 s (about 12.6 tx/s, limited by one CLI process per transaction); height 14 to 217 with no round change; a sample of 400 of the 4,834 touched wallets read from a second node matched exactly |
| Restart with the 10,000-wallet state | all 4 nodes recovered from disk at height 217 and kept finalizing (about 25 s to replay) |
| `qchain bench`, 2,000 pre-signed nonce-chained transfers, 8 connections | 2,000/2,000 finalized, 0 rejects, all blocks in round 0, about 41 tx/s end to end |
| **100,000 transfers** between 10,000 genesis wallets (v0.13.1) | **100,000/100,000 finalized in 543 s (about 184 tx/s; v0.13.0: 642 s)**; 415 blocks all in round 0; 0 rejected blocks; all 4 nodes on the same tip; all 10,000 balances exact; supply matched |
| Browser wallet, two wallets (create, faucet, send, receive, history, overspend, bad address, stake, wrong password, unlock) | 11/11 checks passed |
| v0.19.2 harness (`tests/net_bench.py`): each validator its own Unix user and address, 20,032 transfers | 20,032/20,032 finalized, **200.7 tx/s** end to end; CPU ~20 % per validator; peak memory 186 MB; 9.4–11.3 MB sent per validator per loaded block |
| v0.19.2 idle, 120 s | 0.97 blocks/s; CPU 0.9 % per validator; ~168 KB sent per validator per block; disk 13.3 KB per block; finality latency median 1.01 s, p95 1.22 s |
| v0.19.2 faults (`tests/net_faults.py`, real packet loss via iptables) | 2 vs 2 split: no finality and no fork for 60 s, resumes 5.2 s after heal; one validator isolated: the other three continue, it catches up in 0.1 s; crash and restart; rolling restart of all four; no slashing; stored chains byte-identical |
| Two laptops in two homes over the internet, two validators each, about 17 minutes, twice (v0.22.0, v0.24.0) | every check passed: no fork, the chain stops without one side and goes on by itself; 2,016 transfers final in 51 s and 147 s. The second was slowed by clocks 2.4 s apart (fixed since: 15 s instead of 139 s in a simulation of it) |

Performance fixes found by these runs are listed in `RELEASE_NOTES.md` (addenda 2 and 3, and v0.19.2).
Details and raw output: `docs/BENCHMARKS.md`.

**Limits these runs show.** A node keeps at most 64 MiB of blocks in memory. Over 10,000
blocks, memory levelled off at 24.5 MiB with an 8 MiB block cache; with the default 64 MiB it reached
88 MiB and was still rising slowly. A restart took 0.23 s, against 14.6 s re-executing from genesis. Idle chains make one empty block per 30 s instead of one per second
(`docs/STORAGE.md`, `docs/BENCHMARKS.md`). Each transaction crosses a connection about once, so four validators keep up over a
4 Mbit/s home line (measured in a simulation of two homes). Votes are full 3.3 KB signatures and every block carries one
of each validator; since v0.30.0 nodes send them only where they are missing, about 0.8 MB for each block with 30 validators instead of 11 MB. The
state is in memory by default and grows with accounts and contracts; keeping it on disk works but is experimental
(`docs/TESTNET_PLAN.md`).

Not measured: the chain's maximum throughput (the bench figure is limited by client pacing, because a node allows
each client 50 requests per second), a network of more than two places, and days instead of hours.
The earlier 3,000-transfer run checked only a sample (400 of the 4,834 touched wallets); the 100,000-transfer run
checked all 10,000 balances and total supply.

**Finding fixed.** A leader used to place the whole mempool in one block. A 1,456-transaction block took longer to
verify than the propose timeout and needed 3 rounds before it finalized: safety and liveness held, but the delay was
large. Leaders now propose at most 300 transactions (`MAX_PROPOSE_TXS`). This is local policy; on slow lines they propose fewer. There is also a
consensus rule: every node rejects a block with more than 1,000 transactions (`MAX_BLOCK_TXS`), so a malicious
leader cannot force slow verification with an oversized block.
