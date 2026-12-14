# qchain protocol specification (v0.17.0)

Status: describes what qchain v0.17.0 does, so that an auditor can check the code against it and another
team could write a compatible client. Not audited. Where this document and the code disagree, the code
is what runs today and the disagreement is a bug to report.

Conventions: `‖` is byte concatenation. `SHA3(x)` is SHA3-256. `LE`/`BE` are little/big endian.
Integer division rounds down. "Rejected" means the whole transaction or block is refused and nothing
changes. Rust names in `code` point to the implementation.

Contents: 1 Encoding · 2 Cryptography · 3 Transactions · 4 State · 5 Transaction rules · 6 Block-level
rules · 7 Blocks and validity · 8 Consensus · 9 Genesis and protocols · 10 Networking · 11 Storage and
sync · 12 Bitcoin anchoring · 13 Node policy (not consensus) · 14 Constants · 15 Test vectors

---

## 1. Encoding (`src/codec.rs`)

Every hashed, signed, stored or transmitted structure uses one binary encoding. It is byte-for-byte the
encoding of bincode 1 with fixed-width little-endian integers; qchain implements it itself.

| Type | Encoding |
|---|---|
| `bool` | 1 byte: `0` or `1` (anything else is rejected) |
| `u8, u16, u32, u64, u128`, signed ints | fixed width, LE (`usize` is encoded as `u64`) |
| `[u8; N]` (hashes, addresses) | the N bytes, no length |
| `Vec<T>`, `String`, byte strings | length as `u64` LE, then the elements. Strings must be valid UTF-8 |
| `Option<T>` | `0` (None) or `1` followed by `T` |
| struct, tuple | fields in declaration order, no separators |
| enum | variant index as `u32` LE (0-based, declaration order), then the variant's fields |
| map (`BTreeMap`) | entry count as `u64` LE, then key, value pairs in ascending key order |

Decoding is strict: trailing bytes, an unknown enum index, a bad `bool` or `Option` tag, invalid UTF-8,
or a length longer than the bytes that remain are all errors. Because of this, the encodings qchain
accepts for blocks, transactions and messages are canonical: a value that decodes re-encodes to the same
bytes (checked by the `codec_decode` fuzz target). Network and HTTP input is decoded from frames of
bounded size (§10, §13).

## 2. Cryptography

| Purpose | Primitive |
|---|---|
| Signatures (accounts, validators, votes, proposals, handshake identities) | ML-DSA-65 (FIPS 204), public key 1,952 bytes, signature 3,309 bytes. Crate `fips204`. A 32-byte seed derives the key pair (`KeyGen` from seed) |
| Hashing, addresses, ids, roots | SHA3-256 |
| Transport key agreement | ML-KEM-768 (FIPS 203, crate `fips203`) combined with X25519 |
| Transport encryption | ChaCha20-Poly1305 |

**Address** = `SHA3(0x01 ‖ public key)`; `0x01` is the scheme byte for ML-DSA-65 (`SCHEME_MLDSA65`).

**Signature contexts.** Every ML-DSA signature uses the FIPS 204 context string for its purpose, so a
signature made for one purpose never verifies for another:

| Context | Message signed |
|---|---|
| `qchain/tx/v1` | `encode(TxBody)` |
| `qchain/vote/v1` | `vote_bytes = encode((chain_id: u32, kind: u8, height: u64, round: u32, hash: Option<Hash>))` with `kind` = 1 (prevote) or 2 (precommit) |
| `qchain/proposal/v1` | `proposal_bytes = encode((chain_id: u32, height: u64, round: u32, pol_round: Option<u32>, block_hash: Hash))` |
| `qchain/p2p/v1/responder` | handshake transcript `t2` (§10) |
| `qchain/p2p/v1/initiator` | handshake transcript `t3` (§10) |

Verification fails (and the input is rejected) if the public key or signature has the wrong length.

## 3. Transactions

```
TxBody { scheme: u8, from: Address, kind: TxKind, fee: u64, nonce: u64, chain_id: u32 }
Tx     { body: TxBody, sig: Vec<u8>, pk: Option<Vec<u8>> }
```

`sig` is the sender's ML-DSA signature over `encode(body)` with context `qchain/tx/v1`. `pk` is the
sender's public key: required on the account's first transaction, optional afterwards (the chain
stores it). It is not signed; it is bound to the signed `from` because `address_of(pk)` must equal
`from`.

**Transaction id** = `SHA3("qchain/txid/v2" ‖ encode(body) ‖ sig)`. It does not cover `pk`, so a relay
cannot change a transaction's id by adding or removing the key.

`TxKind` (variant index in brackets):

| Kind | Fields | Meaning |
|---|---|---|
| [0] `Transfer` | `to: Address, amount: u64` | pay `amount` to `to` |
| [1] `Stake` | `amount: u64` | bond own coins; creates the validator if new |
| [2] `Unstake` | `amount: u64` | start unbonding own bonded coins |
| [3] `Unjail` | — | return from jail |
| [4] `Delegate` | `validator: Address, amount: u64` | bond coins behind a validator |
| [5] `Undelegate` | `validator: Address, amount: u64` | start unbonding a delegation |
| [6] `SetCommission` | `bps: u64` | validator's cut of its delegators' rewards |
| [7] `Evidence` | `Evidence` | two conflicting votes (§5) |
| [8] `ProposalEvidence` | `ProposalEvidence` | two conflicting proposals (§5) |
| [9] `ClaimRewards` | `validator: Address` | protocol 2 only: collect delegation rewards |

```
Evidence { offender: Address, kind: VoteKind, height: u64, round: u32,
           hash_a: Option<Hash>, sig_a: Vec<u8>, hash_b: Option<Hash>, sig_b: Vec<u8> }
ProposalEvidence { offender: Address, height: u64, round: u32,
                   pol_a: Option<u32>, hash_a: Hash, sig_a: Vec<u8>,
                   pol_b: Option<u32>, hash_b: Hash, sig_b: Vec<u8> }
```

`VoteKind` is an enum: index 0 = Prevote, 1 = Precommit when encoded inside a structure; inside
`vote_bytes` the kind is written as the byte 1 or 2 (§2).

## 4. State (`State` in `src/chain.rs`)

```
Account   { balance: u64, nonce: u64, pk: Option<Vec<u8>> }
ValInfo   { pk, stake: u64 /* own + delegated */, delegated: u64, commission_bps: u64,
            pending_commission: Option<(bps: u64, from_height: u64)>, missed: u32,
            jailed: bool, jail_release: u64, tombstoned: bool }
Unbond    { owner: Address, from: Address /* validator */, amount: u64, release: u64 }
State     { accounts: Map<Address, Account>, validators: Map<Address, ValInfo>,
            unbonding: Vec<Unbond>, delegations: Map<(validator, delegator), u64>,
            minted: u64, burned: u64, protocol: u32, v2: StateV2 }
StateV2   { reward_index: Map<Address, u128>, deleg_index: Map<(validator, delegator), u128>,
            reward_pool: u64, signing: Map<Address, SignWindow> }
SignWindow{ missed_bits: u128, blocks: u32 }
```

**Eligible validator**: not tombstoned, not jailed, `stake ≥ MIN_STAKE` and
`stake − delegated ≥ MIN_SELF_STAKE`.

**Active set** (`select_active`): the eligible validators; if there are more than
`MAX_ACTIVE_VALIDATORS`, the ones with the most stake (ties: lower address first). The set is listed in
ascending address order. **Voting power** of an active validator = its `stake`; total power = sum over
the active set. A **quorum** is power `p` with `3p > 2·total` (computed in `u128`).

**Supply** = Σ balances + Σ validator stakes + Σ unbonding amounts + `v2.reward_pool`. Invariant:
`supply + burned = genesis supply + minted` (asserted by the self-test, unit tests and the
`state_machine` fuzz target).

**State root**:

```
SHA3( "qchain-state-root-v2"
    ‖ u64 LE number of accounts
    ‖ for each account in address order: address ‖ balance (u64 LE) ‖ nonce (u64 LE) ‖ u8 (pk is set)
    ‖ encode((validators, unbonding, delegations, minted, burned))
    ‖ [protocol ≥ 2 only] encode((protocol, v2)) )
```

Under protocol 1 the root is exactly what v0.16 and earlier computed.

## 5. Transaction rules (`apply_tx`)

A transaction is applied all-or-nothing against the state, with the block's `proposer` and `height`.
Checks, in order (any failure rejects):

1. `chain_id` equals the chain's.
2. If the chain has no key for `from`, the transaction must carry `pk`.
3. The signature verifies: `scheme = 1`, the key (carried, else stored) hashes to `from`, and ML-DSA
   verification of `encode(body)` with context `qchain/tx/v1` succeeds.
4. `nonce` equals the account's nonce.
5. `cost` = `fee` + (`amount` for Transfer, Stake and Delegate; else 0), with overflow rejected, and the
   balance covers it.

Then: the balance drops by `cost`, the nonce rises by 1, the key is stored if it was not, and the
proposer is credited `fee`. Every credit rejects on `u64` overflow. Then, per kind:

- **Transfer**: credit `amount` to `to`.
- **Stake**: `amount > 0`; create the validator (`commission 10%`) if absent; refuse if tombstoned;
  `stake += amount`.
- **Unstake**: `amount > 0`; must be a validator; `amount ≤ stake − delegated` (own coins only);
  `stake −= amount`; add `Unbond { owner: from, from: from, release: height + UNBOND_BLOCKS }`.
- **Delegate**: `amount > 0`; `validator ≠ from`; validator exists and is not tombstoned;
  `amount ≥ MIN_DELEGATION`; [protocol 2: settle the delegation first]; `stake += amount`,
  `delegated += amount`, delegation `+= amount`; [protocol 2: settle again, which records the index].
- **Undelegate**: `amount > 0`; the delegation exists [protocol 2: settle first] and holds at least
  `amount`; delegation `−= amount` (removed at 0); validator `stake −= amount`, `delegated −= amount`;
  add `Unbond { owner: from, from: validator, release: height + UNBOND_BLOCKS }`; [protocol 2: settle,
  which forgets the record if the delegation is gone].
- **SetCommission**: `bps ≤ MAX_COMMISSION_BPS`; must be a validator. A decrease (or equal) applies at
  once and cancels a pending increase; an increase becomes `pending_commission = (bps, height +
  COMMISSION_DELAY)`.
- **Unjail**: must be a validator, not tombstoned, jailed, and `height ≥ jail_release`; clears `jailed`
  and `missed`.
- **Evidence**: `hash_a ≠ hash_b`; `e.height ≤ height` and `height − e.height < UNBOND_BLOCKS`;
  `offender ≠ from`; offender is a validator and not tombstoned; both signatures verify over
  `vote_bytes(chain_id, kind, e.height, e.round, hash_x)` with the offender's key. Then **tombstone** (below).
- **ProposalEvidence**: `(hash_a, pol_a) ≠ (hash_b, pol_b)`; the same window and offender checks; both
  signatures verify over `proposal_bytes(chain_id, e.height, e.round, pol_x, hash_x)`. Then tombstone.
- **ClaimRewards**: protocol 2 only (else rejected `NotSupported`); the delegation `(validator, from)`
  exists; settle it.

**Tombstone** (`slash_tombstone`): [protocol 2: settle every delegation to the offender and drop their
records]; take the offender's whole `stake` (own + delegated); set `delegated = 0`, `tombstoned = true`;
remove all delegations to it; remove every unbonding entry with `from = offender` and add its amount;
credit the reporter (`from` of the evidence transaction) `total · REPORTER_REWARD_PCT / 100`; burn the
rest. A tombstoned validator can never stake or be delegated to again.

**Settle** (protocol 2) for delegation `(v, d)` with amount `a`, record `start` and current index
`I = reward_index[v]`: owed = `min((a · (I − start)) >> 64, reward_pool)`; move owed from the pool to
`d`'s balance; set the record to `I` if the delegation still exists, else delete it. A delegation
without a record (new) is owed nothing.

## 6. Block-level rules (`begin_block`, before the block's transactions)

Inputs: the state, the block height `h`, the block's `last_commit` (precommits for block `h − 1`), the
**voters** (the active set before block `h − 1` was applied, i.e. the set that signed it) and the
proposer.

1. **Unbonding**: every entry with `release ≤ h` is removed and credited to its owner.
2. **Commission**: every `pending_commission` with `from_height ≤ h` takes effect.
3. **Downtime** (only if `h > 1`). Let `signed` = validators in `last_commit`.
   - Protocol 1: for each validator in the *current* active set: if signed, `missed = 0`; else
     `missed += 1`, and when `missed ≥ JAIL_AFTER_MISSED`, apply the downtime penalty.
   - Protocol 2: for each voter that exists and is neither jailed nor tombstoned, record one bit in its
     `SignWindow` (newest bit 0, 1 = missed, keep the last `DOWNTIME_WINDOW` bits). When the number of
     missed bits exceeds `DOWNTIME_MAX_MISSED`, delete the window, settle all its delegations, and apply
     the penalty.
   - **Penalty**: cut `DOWNTIME_SLASH_BPS / 10,000` of own stake (`stake − delegated`) and the same
     fraction of each delegation (each rounded down); reduce `delegated` and `stake` by the cuts; burn
     them; `jailed = true`, `jail_release = h + JAIL_BLOCKS`, `missed = 0`.
4. **Reward**: let `(S, D, c)` be the proposer's stake, delegated and commission (all 0 if the proposer
   is not a validator). If `D > 0` and `S > 0`: `pool = BLOCK_REWARD · D / S`,
   `net = pool − pool · c / 10,000`.
   - Protocol 1: each delegator of the proposer gets `net · amount / D`; `paid` = their sum.
   - Protocol 2: `reward_index[proposer] += (net << 64) / D`; `reward_pool += net`; `paid = net`.
   The proposer is credited `BLOCK_REWARD − paid`; `minted += BLOCK_REWARD`.

## 7. Blocks and validity

```
Header { chain_id: u32, height: u64, round: u32, prev: Hash, tx_root: Hash,
         last_commit_root: Hash, state_root: Hash, proposer: Address, time: u64 /* ms */ }
Vote   { validator: Address, round: u32, sig: Vec<u8> }        // a precommit, value implied
Block  { header: Header, txs: Vec<Tx>, last_commit: Vec<Vote>, votes: Vec<Vote> }
```

- **Block hash** = `SHA3(encode(header))`.
- `tx_root = SHA3(id_1 ‖ id_2 ‖ …)` over the transaction ids in block order (empty block:
  `SHA3("")`).
- `last_commit_root = SHA3(encode(last_commit))`.
- `last_commit` of block `h` carries precommits for block `h − 1`; `votes` of block `h` is its own
  finality certificate (precommits for its hash). Stored blocks drop `votes` because the next block's
  `last_commit` holds the same certificate.

**Proposal validity** (`validate_proposal`), against the chain whose tip is block `h − 1`:

1. `chain_id` matches; `height = h`.
2. If a trusted checkpoint exists for `h`, the block hash equals it.
3. `prev` = hash of the tip; `proposer = pick_proposer(active set, prev, h, round)`.
4. At most `MAX_BLOCK_TXS` transactions; `time ≥` the tip's `time`.
5. `tx_root` and `last_commit_root` match the contents; at height 1 `last_commit` is empty.
6. Every `last_commit` vote: same round as the first one, a distinct validator, a member of the voters,
   and a valid precommit signature over `vote_bytes(chain_id, Precommit, h − 1, round, tip hash)`. For
   `h > 1` the signers hold a quorum of the voters' power.
7. Apply `begin_block`, then every transaction in order (any rejected transaction rejects the block);
   the resulting state root equals `state_root`.

**Certificate validity** (`check_votes`), for block `h` against the state before it: every vote is from
an active validator, all in one round, no validator twice, each a valid precommit over
`vote_bytes(chain_id, Precommit, h, round, block hash)`, and together a quorum. A block is **final**
when it is valid and carries a valid certificate. There are no reorganisations: a final block is never
replaced.

**Leader selection** (`pick_proposer`): with the active set `A` in address order and total power `T`,
`r = u64_LE(SHA3(prev ‖ h as u64 LE)[0..8]) mod T`; walk `A` subtracting each power until `r` is below
one, giving index `s`; the leader of round `k` is `A[(s + k) mod |A|]`. Round 0 is stake-weighted;
later rounds rotate.

## 8. Consensus (`src/consensus.rs`)

Tendermint (Buchman, Kwon, Milosevic, "The latest gossip on BFT consensus", Algorithm 1), one instance
per height, over the active set of the state at that height.

Messages: a **proposal** `(block, round, pol_round, sig)` signed by the round's leader over
`proposal_bytes`; **votes** `SignedVote { kind, height, round, hash: Option<Hash>, validator, sig }`
signed over `vote_bytes` (`hash = None` is a nil vote). `pol_round`, if present, must be below `round`.

Rules (each "quorum" is of the active set's power):

- *Propose*: on entering round `r`, the leader proposes; if it holds a valid value `(vr, B)` it
  re-proposes `B` with `pol_round = vr`, else a new block. A node proposes at most once per round.
- *Prevote* (proposal with `pol_round = None`): prevote `B` if `B` is valid and the node is unlocked or
  locked on `B`; else nil. (With `pol_round = vr`): once a quorum of prevotes for `B` in round `vr` is
  seen, prevote `B` if valid and (unlocked, or locked in a round `≤ vr`, or locked on `B`); else nil.
- *Lock*: proposal `B` valid and a quorum of prevotes for `B` in round `r` while in the prevote step:
  lock `(r, B)`, precommit `B`. In any later step it records `valid = (r, B)`.
- A quorum of nil prevotes: precommit nil.
- A quorum of precommits for a valid block `B` in **any** round decides `B`.
- Power above 1/3 seen voting in a higher round: jump to that round.
- Timeouts (ms, local): propose `3000 + 1000·r`, prevote `1000 + 500·r`, precommit `1000 + 500·r`
  (`r` capped at 60). Propose timeout → prevote nil; prevote timeout (after any prevote quorum) →
  precommit nil; precommit timeout (after any precommit quorum) → next round.
- A node never signs two different votes of one kind in one round; it persists every vote it signs
  (`consensus.bin`) before sending it, and restores that record after a restart.

Two votes of one kind, height and round by the same validator with different values are slashable
evidence; so are two proposals for one height and round with different `(hash, pol_round)`. Lock
violations ("amnesia") are not slashable (see `AUDIT_PREP.md` O4).

## 9. Genesis and protocols

```
Genesis { chain_id: u32, validators: Vec<(public key, stake: u64)>, alloc: Vec<(Address, u64)> }
```

`genesis.bin`:
- **Protocol 1**: `encode(Genesis)` (the format of every version up to v0.16).
- **Protocol 2**: `encode((chain_id, validators, alloc, protocol: u32))` with `protocol = 2`.

A reader first tries the protocol-2 form, then the protocol-1 form; strict decoding makes the two
unambiguous. Unknown protocol numbers are rejected. The protocol is fixed for the life of the chain and
selects the bracketed rules in §5 and §6.

Initial state: the total of `alloc` and validator stakes must not exceed `MAX_GENESIS_SUPPLY` (2^60);
`alloc` addresses must be distinct; each alloc becomes an account with nonce 0 and no key; each
validator becomes `ValInfo { stake, commission 10%, … }` at `address_of(pk)`. The genesis block is
height 0, round 0, `prev` = 32 zero bytes, `tx_root = SHA3("")`, `last_commit_root =
SHA3(encode(empty vec))`, proposer = 32 zero bytes, time 0, no transactions or votes.

## 10. Networking (`src/p2p.rs`)

TCP. Every message is a **frame**: `u32 BE length ‖ payload`. Handshake frames are at most 16 KiB;
frames after the handshake at most 16 MiB.

Handshake (I = initiator, R = responder; transcripts are SHA3):

1. I → R: `hs1 = encode(Hs1 { chain_id: u32, kem_ek: Vec<u8> /* ML-KEM-768 encapsulation key */,
   x_pub: [u8; 32] /* X25519 ephemeral */, nonce: [u8; 32] })`. R refuses a different `chain_id`.
2. R encapsulates to `kem_ek` (shared secret `kem_ss`, ciphertext `ct`), picks an X25519 ephemeral, and
   sends `Hs2 { id_pk: Vec<u8> /* R's ML-DSA key */, kem_ct: ct, x_pub, sig }` where `sig` signs
   `t2 = SHA3(hs1 ‖ encode(Hs2 with sig = empty))` with context `qchain/p2p/v1/responder`.
3. I verifies `sig`, decapsulates `kem_ss`, computes `x_ss` (rejects a non-contributory, low-order
   result), and sends `Hs3 { id_pk /* I's ML-DSA key */, sig }` signing `t3 = SHA3(t2 ‖ I's id_pk)` with
   context `qchain/p2p/v1/initiator`. R verifies it and checks `x_ss` the same way.

Session keys: `k = SHA3("qchain/p2p/v1/keys" ‖ kem_ss ‖ x_ss ‖ t2)`; initiator→responder key
`SHA3(k ‖ "i2r")`, responder→initiator key `SHA3(k ‖ "r2i")`. Each direction encrypts its messages with
ChaCha20-Poly1305, nonce = 4 zero bytes ‖ message counter (u64 BE, from 0). A frame that fails
authentication closes the connection. A peer's identity is its ML-DSA key; it says nothing about
whether the peer is a validator.

Messages: `encode(Msg)`, variants in index order: [0] `Hello { height: u64, listen: Option<String> }`,
[1] `GetPeers`, [2] `Peers(Vec<String>)`, [3] `Tx(Tx)`, [4] `Proposal { block, round, pol_round, sig }`,
[5] `Vote(SignedVote)`, [6] `Commit(Block)`, [7] `GetBlocks { from: u64 }`, [8] `Blocks(Vec<Block>)`,
[9] `GetAccount(Address)`, [10] `Account { acct, height }`, [11] `GetStatus`, [12] `Status { height,
tip, round, mempool, peers, active, power }`, [13] `GetValidators`, [14] `Validators { height, tip,
list, unbonding, delegations, minted, burned }`, [15] `Ack(String)`. A peer that sends `Hello` is a node
(it receives gossip); others are clients.

## 11. Storage and sync

- `blocks.bin`: final blocks 1 … h−1 without `votes`, each as `u32 BE length ‖ encode(Block)`;
  `tip.bin`: block h with its certificate; `consensus.bin`: the consensus snapshot of the current
  height. At start a node re-validates every stored block from genesis (nothing on disk is trusted) and
  truncates anything that does not verify.
- Sync: `GetBlocks { from }` is answered with stored blocks `from … from + 200` (and one more, whose
  `last_commit` certifies the last); the receiver restores each block's certificate from the next
  block and commits them in order.

## 12. Bitcoin anchoring (`src/anchor.rs`, `src/spv.rs`)

Checkpoint payload (48 bytes, in an OP_RETURN output): `"QCH2" ‖ chain_id (u32 BE) ‖ height (u64 BE) ‖
block hash`. `verify-anchor` parses the raw transaction strictly, extracts payloads, refuses other chain
ids, and compares the hash with the node's block at that height. With `--proof` and `--headers` it also
checks Bitcoin inclusion: the txid (witness stripped; 64-byte transactions refused) is matched in a
BIP37 partial merkle tree (Bitcoin Core's `gettxoutproof` format, duplicate subtrees and nonzero padding
refused), the tree's root equals the first header's merkle root, the headers link, each meets its own
target and the network's proof-of-work limit, there are at least `--min-confirmations` (default 6) and,
on mainnet, at least 2^80 expected hashes of work. A checkpoints file (`height hash` per line) makes a
node refuse any block at those heights with another hash.

## 13. Node policy (not consensus)

These are local choices of the reference node; another client may differ without breaking consensus.
Mempool: minimum fee 1 (evidence and unjail exempt), 10,000 transactions, 64 per sender. A leader
proposes at most 300 transactions. A node does not vote for a proposal timed more than 15 s ahead of its
clock. Peers: 128 inbound connections (8 per IP), 16 outbound dials, handshakes 6 per IP then one per 2 s
and 32 in progress at most, message rate limits per peer. HTTP API: 20 requests per second per IP,
cross-site POSTs refused.

## 14. Constants (`src/chain.rs` unless noted)

| Name | Value |
|---|---|
| `MIN_STAKE` / `MIN_SELF_STAKE` | 10,000 / 5,000 |
| `MAX_ACTIVE_VALIDATORS` | 100 |
| `MIN_DELEGATION` | 1,000 |
| `UNBOND_BLOCKS` | 20 |
| `JAIL_AFTER_MISSED` (protocol 1) | 10 consecutive |
| `DOWNTIME_WINDOW` / `DOWNTIME_MAX_MISSED` (protocol 2) | 100 / 50 |
| `JAIL_BLOCKS` | 15 |
| `DOWNTIME_SLASH_BPS` | 100 (1%) |
| `REPORTER_REWARD_PCT` | 10 |
| `BLOCK_REWARD` | 1,000 |
| `MAX_BLOCK_TXS` | 1,000 |
| `DEFAULT_COMMISSION_BPS` / `MAX_COMMISSION_BPS` | 1,000 / 5,000 |
| `COMMISSION_DELAY` | 20 blocks |
| `MAX_GENESIS_SUPPLY` | 2^60 |
| `REWARD_SCALE_BITS` | 64 |
| `MAX_ROUND` (node.rs) | 100,000 |

## 15. Test vectors

- **`docs/test-vectors.json`**: keys and addresses from fixed seeds, a transaction (body encoding,
  signature, encoding, id, root), a precommit and a nil prevote (`vote_bytes`, signature, root),
  `proposal_bytes`, `genesis.bin` for both protocols with their state roots, genesis block hashes and
  first leaders, transport session keys, and a Bitcoin anchor payload. The Rust code reproduces it
  (`cargo test --lib vectors`), and `wallet-src/vectors_check.mjs` recomputes every value a second
  time from the rules in this document with independent JavaScript libraries (33 checks, all match).
- Encoding: golden byte strings recorded from bincode for every encoding shape and for qchain types
  (`src/codec/tests.rs`).
- A real chain: `tests/fixtures/chain-v0.15.1` (protocol 1; genesis, 31 stored blocks and the tip). It
  replays to block 30 = `dd2df45ddff56b9e699fc7551afdf5afb5524d54b85c99a6284eab0693b082d1`, the hash
  anchored in Bitcoin testnet4 transaction `fff94e32222ce79e5a11000527d91dc59c736aed320c4b8d1eb4775d82c0348c`
  (`docs/anchor-testnet4/` has the transaction, proof and headers; `anchor-replay.sh` checks them).
- Cryptography: NIST ACVP vectors for ML-DSA-65 and ML-KEM-768 (`docs/CRYPTO_PROOF.md`, `src/kat.rs`,
  `wallet-src/wallet_kat.mjs`).
- Browser wallet: builds transactions with an independent JavaScript encoder; `wallet-src/interop.mjs`
  checks that the node accepts them and computes the same ids.
