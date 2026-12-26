# qchain protocol specification (v0.34.0)

Status: describes what qchain v0.34.0 does, so that an auditor can check the code against it and another
team could write a compatible client. Not audited. Where this document and the code disagree, the code
is what runs today and the disagreement is a bug to report.

Conventions: `‖` is byte concatenation. `SHA3(x)` is SHA3-256. `LE`/`BE` are little/big endian.
Integer division rounds down. "Rejected" means the whole transaction or block is refused and nothing
changes. Rust names in `code` point to the implementation.

Contents: 1 Encoding · 2 Cryptography · 3 Transactions · 4 State · 5 Transaction rules · 6 Block-level
rules · 7 Blocks and validity · 8 Consensus · 9 Genesis and protocols · 10 Networking · 11 Storage and
sync · 12 Bitcoin anchoring · 13 Node policy (not consensus) · 14 Constants · 15 Test vectors ·
16 Smart contracts (protocol 3) · 17 Protocol 5 (draft)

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
| [9] `ClaimRewards` | `validator: Address` | protocol 2 and later: collect delegation rewards |
| [10] `Deploy` | `code: Vec<u8>, input: Vec<u8>, gas: u64, admin: Option<Address>` | protocol 3: create a contract (§16) |
| [11] `Call` | `contract: Address, method: String, input: Vec<u8>, amount: u64, gas: u64` | protocol 3: run a contract method, sending it `amount` (§16) |
| [12] `Upgrade` | `contract: Address, code: Vec<u8>, input: Vec<u8>, gas: u64` | protocol 3, admin only: replace a contract's code (§16) |
| [13] `SetAdmin` | `contract: Address, admin: Option<Address>` | protocol 3, admin only: hand over or give up the admin role (§16) |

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
            minted: u64, burned: u64, protocol: u32, v2: StateV2, v3: StateV3 }
StateV2   { reward_index: Map<Address, u128>, deleg_index: Map<(validator, delegator), u128>,
            reward_pool: u64, signing: Map<Address, SignWindow> }
SignWindow{ missed_bits: u128, blocks: u32 }
StateV3   { contracts: Map<Address, ContractInfo>, code: Map<Hash, Vec<u8>>,
            storage: Map<Address, Map<Vec<u8>, Vec<u8>>>, receipts: Vec<Receipt> }   // §16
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
    ‖ [protocol 2 only] encode((protocol, v2)) )
```

Under protocol 1 the root is exactly what v0.16 and earlier computed.

**Protocol 3 state root** (`state_root_v3`) commits every map that can grow by Merkle roots, so a
block costs hashing in proportion to what it changed:

```
SHA3( "qchain-state-root-v3"
    ‖ R(1, accounts) ‖ R(2, validators) ‖ R(3, delegations)
    ‖ R(4, v2.reward_index) ‖ R(5, v2.deleg_index) ‖ R(6, v2.signing)
    ‖ R(7, v3.contracts) ‖ R(8, v3.code) ‖ R(9, v3.storage)
    ‖ encode((unbonding, minted, burned, v2.reward_pool, protocol, v3.receipts)) )
```

`R(tag, map)` is the root of a Merkle crit-bit tree (`src/smt.rs`) holding, for each entry, tree key
`SHA3("qchain/smt/v1" ‖ tag as one byte ‖ encode(map key))` and value hash `SHA3(leaf bytes)`. Leaf
bytes: accounts `encode((balance, nonce, pk is set))`; code: empty (the key is the code's hash);
storage: the stored bytes, with map key `(contract, storage key)`; everything else `encode(value)`.
The tree: a leaf hashes to `SHA3(0x00 ‖ tree key ‖ value hash)`; an inner node to
`SHA3(0x01 ‖ b as u16 BE ‖ left ‖ right)`, where `b` is the first bit (most significant bit of byte 0
is bit 0) at which the keys below it differ and `left` holds the keys with bit `b` = 0. The root of an
empty tree is 32 zero bytes. For a given set of entries the tree is unique, so the root depends only on
the contents. Contract balances are ordinary accounts and are part of the supply.

## 5. Transaction rules (`apply_tx`)

A transaction is applied all-or-nothing against the state, with the block's `proposer` and `height`.
Checks, in order (any failure rejects):

1. `chain_id` equals the chain's.
2. If the chain has no key for `from`, the transaction must carry `pk`.
3. The signature verifies: `scheme = 1`, the key (carried, else stored) hashes to `from`, and ML-DSA
   verification of `encode(body)` with context `qchain/tx/v1` succeeds.
4. `nonce` equals the account's nonce.
5. `cost` = `fee` + (`amount` for Transfer, Stake, Delegate and Call; else 0), with overflow rejected,
   and the balance covers it.

Deploy, Call, Upgrade and SetAdmin follow §16 from here on.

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

0. **Receipts**: `v3.receipts` is emptied (receipts are per block).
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
4. At most `MAX_BLOCK_TXS` transactions; `time ≥` the tip's `time`. The contract transactions' `gas`
   fields sum to at most `MAX_BLOCK_GAS` (else `GasLimit`), and their code, input and method name
   bytes to at most `MAX_BLOCK_CONTRACT_BYTES` (else `TooLarge`). Both are checked before anything runs.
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
- **Protocol 2 and 3**: `encode((chain_id, validators, alloc, protocol: u32))` with `protocol` = 2 or 3.
  `qchain init` makes protocol-3 networks; `--protocol 1|2` makes the older ones, `--protocol 5` the draft of §17 (the same encoding with 4).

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
list, unbonding, delegations, minted, burned }`, [15] `Ack(String)`, [16] `GetReceipt(Hash)`,
[17] `Receipt(Option<(u64, Receipt)>)`, [18] `View { contract, method, input, caller }`, [19] `ViewResult { ok, ret,
gas_used, error, height }`. A peer that sends `Hello` is a node (it receives gossip); others are clients.

**Messages added in v0.23.0.** A node that knows them sends `Peers(["+compact1"])` after its `Hello`. That is no
address, so older nodes ignore it. The messages below go only to peers that sent it; an older node could not
decode them and would close the connection. All others get [3] to [6] as before.

- [20] `CompactProposal { c: Compact, round, pol_round, sig }` and [21] `CompactCommit(Compact)`: as [4] and [6], with
  `Compact { block: Block /* txs empty */, txs: Vec<(Hash, bool)> }` in place of the block: each
  transaction's id, and whether it carries its sender's public key. The receiver checks `tx_root` and
  `last_commit_root` against the list, takes the transactions it has, and asks for the rest with
  [22] `GetBlockTxs { block: Hash, want: Vec<u32> }`, answered by [23] `BlockTxs { block, txs: Vec<(u32, Tx)> }`. It must check
  that the block it put together carries each public key the chain does not have yet, since the header does not cover
  keys, and must never treat a block as invalid because of a copy that fails these checks.
- [24] `HaveTxs(Vec<Hash>)`: pending transactions the sender has (at most 1,000 are read). [25] `GetTxs(Vec<Hash>)` asks for
  some, [26] `Txs(Vec<Tx>, Vec<Hash>)` brings them, with the ids of those the sender no longer has.
- [27] `Here(Here { height, round, votes: Vec<Held { kind, round, hash: Option<Hash>, who: Vec<u8> }>, proposals: Vec<u32> })`,
  about every 1.5 s: the height a node works on and what it has of it. Bit `i` of `who` is the `i`-th validator
  of the active set (§8 order). The receiver sends the votes and proposals that are missing, or the final block if the
  sender is behind; the same thing again to the same peer only after 2 s, then 4 s, up to 32 s.

**Who is sent what (since v0.30, node policy).** A node that names `+routes1` in a `Peers` message, as it names `+compact1`, asks at once for what it lacks. Such peers need not send each other everything:
- its own votes and proposals a node sends to every peer at once. What others signed it sends, in round 0, only to peers that it does not know to get that validator's messages elsewhere. It knows so when the peer sends it a
  vote of that validator, or names one in `Here` that this node had not sent. Who is sent a vote that it had already sends it back, once for each peer and validator;
- while a height is being decided, such peers are sent `Here` every 0.3 s. Who has had for 0.15 s what the sender lacks sends it with a probability of 2 in the number of its such peers. After three times in a row it sends that
  validator's messages to this peer at once again for 64 blocks, then 128, and so on;
- instead of a final block, such peers are sent `Here` with the next height. Who is not done with the height itself 0.1 s later asks one of them with a `Here` that names nothing, and gets the block;
- everything goes to everybody at once, as before, in rounds after 0, for votes for no block, for invalid proposals, and in a round in which somebody signed for another block than the one the node knows of it: so two votes or two proposals
  by one validator still meet somewhere.

## 11. Storage and sync

Node files are local, not consensus. Another client may store blocks any way it likes. The layout since
v0.21 (`docs/STORAGE.md`):

- **Block log.** `blocks/seg-NNNNNN.qlog` holds final blocks 1 … h−1 without `votes`, one record each:
  `"QBLK" ‖ 0x01 ‖ height (u64 BE) ‖ header hash (32) ‖ length (u32 BE) ‖ encode(Block) ‖ CRC32C of
  everything before it (u32 BE)`. A new segment starts after 256 MiB.
- **Other files.**
  - `tip.bin`: block h with its certificate.
  - `consensus.bin`: the consensus snapshot of the current height.
  - `state.redb`: block locations and hashes, the committed height, and (role `rpc`) the transaction,
    account-history and receipt indexes. It is rebuilt from the log by `qchain db rebuild`.
  - `STORAGE`: layout format (1; 2 while a restored validator must not sign), chain id, genesis hash, role.
  - `RESTORED`: in a directory made by `qchain db restore`, until the validator may sign (`docs/STORAGE.md`, "Backup and restore").
  - `LOCK`: one process per directory.
  - `snapshot.bin`: `encode(version 2, chain_id, genesis block hash, height H, hash of block H, state
    after H−1, state after H)`, every `--snapshot-every` (1,000) blocks.
  - `quarantine/`: whatever a start cut off or would not use. Never deleted by the node.

  The v0.15–v0.20 layout (`blocks.bin` = `u32 BE length ‖ encode(Block)` records) is converted by
  `qchain db migrate` and written back by `qchain db export-legacy`; the record payloads are the same
  bytes.
- **Commit order per block h:** append block h−1 to the log and sync it; replace `tip.bin`; then one
  durable database transaction (location of h−1, committed height h, indexes).
- **Start.** The node:
  - reads the newest referenced record and every record after it (CRC, height, prev link). A torn final
    record is cut, after it is copied to `quarantine/`. A complete record that is not the next block
    makes the node refuse to start unless `--repair-store`;
  - uses `snapshot.bin` only if the version, chain id and genesis hash match, H is a stored, certified
    height, stored block H has the snapshot's hash and links to stored block H−1, and the two states'
    roots equal those blocks' header state roots. The validator set that certified block H is computed
    from the state after H−1;
  - re-executes and fully re-validates every stored block after H (after genesis without a snapshot,
    with `--verify-all`, or when the role's indexes need building). Blocks at or below H are not
    re-executed at start: they were validated when stored, every later read checks their CRC, and the
    snapshot is tied to them by the header roots.

  If a block fails on top of the snapshot, the snapshot is set aside and the node replays from genesis.
  If a stored block other than the tip fails or cannot be read, the node refuses to start unless
  `--repair-store`; what is cut is copied to `quarantine/` first.
- **Memory.** A node keeps the newest blocks within `--block-cache-mb` (default 64 MiB, estimated heap
  bytes) in memory and reads older ones from the log.
- Sync: `GetBlocks { from }` is answered with stored blocks `from … from + 200` (and one more, whose
  `last_commit` certifies the last), cut to at most 2 MiB of encoded blocks (8 MiB up to v0.33) but never fewer than two
  (node policy: a reply must fit one 16 MiB frame, and a node may have to keep one for many peers at once); the receiver restores each block's
  certificate from the next block, commits them in order, and asks again from its new height while it
  makes progress. A reply may therefore hold fewer than 201 blocks without being the end.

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
proposes at most 300 transactions. Since v0.23.0 it proposes fewer when blocks take long (at least 20), and first those
that all validators it is connected to have; after 5 s those that validators with 2/3 of their stake have. A leader
writes its clock into the header, or the time of the block before if that is later. A node does not vote for a proposal timed more than 15 s ahead of its
clock. Peers: 128 inbound connections (8 per IP), 16 outbound dials, handshakes 6 per IP then one per 2 s
and 32 in progress at most, message rate limits per peer (a `View` costs 10 messages, `GetBlocks` 20,
`GetValidators` 5); per-IP limits count IPv6 per /64. A node peer quiet for 5 s is sent `GetStatus`;
one silent for 15 s is disconnected and redialed. What comes in is worked off in this order (v0.34, `src/inbox.rs`): active validators and the seeds the operator named, then the API and everybody else in turns;
a stranger has at most 64 messages or 512 KB waiting. Of the limit a message takes one unit for each 16 KB, a wrong signature 25 and a wrong block 100; three identities banned within ten minutes ban their address for ten.
Addresses of nodes are kept in two lists, those that have answered and those only heard of; only the first is told to others and written to `peers.txt` (`src/peers.rs`). HTTP API (`src/http.rs`): 256 connections, 32 per address, 4 requests answered at a time, 20 requests per second per IP,
cross-site POSTs refused except to `/api/tx`, `/api/view` and `/api/try` (v0.33, for wallet files), request bodies up to 256 KiB. Mempool checks of contract transactions do not
run the contract (`apply_tx_envelope`): validity does not depend on what the contract does. A leader
leaves a contract transaction that does not fit the block's gas or byte budget, and that sender's later
transactions, for the next block. Read-only calls (`view_call`, `POST /api/view`, P2P `View`) run with
`VIEW_GAS` on worker threads against a snapshot of the state at the current height, and are not part of
consensus; when the workers are busy the node answers "busy". `POST /api/try` runs a call that may change things, for a given caller and amount, on a copy of the state
with `TRIAL_GAS` (10,000,000), and says whether it works, why not, and how much gas it used; nothing is kept, and it promises nothing about later. The mempool holds one transaction per
(sender, nonce); what it does beyond that is below ("Which transactions wait"). A node with the `rpc` storage role keeps every receipt, every transaction location and every account history since genesis in `state.redb` for its API; a `validator` keeps none (v0.21).
Tokens are contracts, not a part of the protocol: contracts/TOKEN_STANDARD.md. An `rpc` node also indexes their `Transfer` events; questions to tokens for the
API run on the same worker threads with 2,000,000 gas each, at most 25 tokens and 1.5 s for one answer.
**Which transactions wait, and which come next** (v0.32, `src/pool.rs`; each node decides for itself, no rule). What a transaction pays is compared as its *price*: the fee divided by the
lowest fee nodes take for it, so a payment and a call that both pay just enough are equal, whatever gas the call buys. A leader takes the highest price first; of equal ones each sender's first before
anybody's second, then those that came first; a sender's always in the order of their nonces. A node keeps `--mempool` transactions (10,000). When there are more, a new one gets in only if it is *worth* more than the one worth least, which goes.
A transaction is worth no more than any of the same sender before it, and nothing if one before it is missing or the sender's coins do not reach for all of them. One that waits is replaced by another with the same nonce whose
price is a tenth higher. One behind a missing one goes after 10 minutes, and does not end the wait of a quiet chain. `price` in `/api/status` and `/api/account` says what it takes to be in the next block, in thousandths of the lowest fee:
1,000 while everything that waits fits, else a tenth more than the last one that fits. The refusal says the fee that is needed.
Block pacing (v0.20): a leader proposes at least `--block-time-ms` (1 s) after the previous commit; in
round 0 with nothing pending that could go in it waits `--idle-block-ms` (30 s) unless a transaction arrives, and while
its own mempool is empty a node stretches its round-0 propose timeout by the same wait (later rounds and
re-proposals never wait). Nodes with other settings, including v0.19.2 nodes, stay in consensus with
it; a mixed network only finalizes empty blocks at the pace of its least patient validators.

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
| `DEFAULT_PROTOCOL` / `LATEST_PROTOCOL` | 3 / 5 (a draft, §17) |

Contracts (`src/vm.rs`):

| Name | Value |
|---|---|
| `MAX_CODE_BYTES` / `MAX_INPUT_BYTES` / `MAX_METHOD_BYTES` | 65,536 / 16,384 / 64 |
| `MAX_TX_GAS` / `MAX_BLOCK_GAS` | 20,000,000 / 100,000,000 |
| `MAX_BLOCK_CONTRACT_BYTES` | 1,048,576 |
| `GAS_PER_COIN` | 1,000,000 |
| `GAS_CALL_BASE` / `GAS_CALL_CODE_BYTE` | 20,000 / 16 |
| `GAS_DEPLOY_BASE` / `GAS_DEPLOY_BYTE` | 100,000 / 100 |
| `FUEL_CALL` / `FUEL_CALL_INDIRECT` (instruction costs; all others are wasmi's defaults: 1, or 0 for `nop`, `drop`, `block`, `loop`, `unreachable`, `return`, `else`, `end`) | 3 / 6 |
| `GAS_HOST_CALL` / `GAS_BYTE` | 100 / 1 |
| `GAS_STORAGE_READ` / `GAS_STORAGE_WRITE` / `GAS_STORAGE_BYTE` | 2,000 / 20,000 / 100 |
| `GAS_EVENT` / `GAS_EVENT_BYTE` / `GAS_TRANSFER` | 5,000 / 10 / 20,000 |
| `GAS_SHA3` / `GAS_SHA3_BYTE` | 1,000 / 3 |
| `MAX_KEY_BYTES` / `MAX_VALUE_BYTES` / `MAX_RETURN_BYTES` | 128 / 16,384 / 16,384 |
| `MAX_EVENTS` (per transaction) / `MAX_TOPIC_BYTES` / `MAX_EVENT_DATA_BYTES` | 32 / 64 / 1,024 |
| `MAX_TRANSFERS` / `MAX_ABORT_BYTES` (per transaction / per message) | 64 / 256 |
| `MAX_CALL_DEPTH` / `GAS_CALL_CONTRACT` | 8 / 5,000 |
| `MAX_MEMORY_BYTES` / `MAX_RECURSION_DEPTH` | 1,048,576 / 256 |
| `VIEW_GAS` (node policy) | 5,000,000 |

## 15. Test vectors

- **`docs/test-vectors.json`**: keys and addresses from fixed seeds, a transaction (body encoding,
  signature, encoding, id, root), a precommit and a nil prevote (`vote_bytes`, signature, root),
  `proposal_bytes`, `genesis.bin` for protocols 1 to 3 with their state roots and genesis block hashes,
  first leaders, transport session keys, a Bitcoin anchor payload, a Merkle tree root of five entries
  and an account's tree key, and for contracts the encodings of
  `Deploy`, `Call`, `Upgrade` and `SetAdmin`, a contract address and gas fees. The Rust code reproduces it
  (`cargo test --lib vectors`), and `wallet-src/vectors_check.mjs` recomputes every value a second
  time from the rules in this document with independent JavaScript libraries (all match). For the draft of protocol 5 also twelve blocks with their leaders, new coins and state root.
- Contracts: `src/contract_tests.rs` (end to end through blocks, hostile modules, limits, and the gas
  used by the example counter, pinned so a change in the interpreter's costs cannot go unnoticed).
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

## 16. Smart contracts (protocol 3, `src/vm.rs`)

A contract is a WebAssembly module executed by the wasmi interpreter, version **2.0.6 exactly**, with
fuel metering on, eager compilation, and the instruction costs `FUEL_CALL` and `FUEL_CALL_INDIRECT`
(§14) in place of wasmi's default of 1 for `call` and `call_indirect`. Its fuel is the transaction's
gas; wasmi's per-instruction fuel costs are therefore consensus rules, and changing the interpreter
version is a protocol change.

```
ContractInfo { code_hash: Hash, deployer: Address, height: u64,
               admin: Option<Address>, upgraded_at: u64 }
Event        { contract: Address, topic: Vec<u8>, data: Vec<u8> }
Receipt      { tx: Hash, ok: bool, gas_used: u64, ret: Vec<u8>, events: Vec<Event>,
               error: String, contract: Option<Address> }
```

**Contract address** = `SHA3("qchain/contract/v1" ‖ deployer ‖ deployer's nonce as u64 LE)`, using the
nonce of the deploy transaction. Account addresses are `SHA3(0x01 ‖ public key)`, so no key can control
a contract address.

**Validity** (checked after §5 checks 1 to 5; any failure rejects the transaction):

1. The chain's protocol is at least 3 (else `NotSupported`).
2. Deploy and Upgrade: `|code| ≤ MAX_CODE_BYTES`, `|input| ≤ MAX_INPUT_BYTES`. Call: `|method| ≤
   MAX_METHOD_BYTES`, `|input| ≤ MAX_INPUT_BYTES` (else `TooLarge`); `method` is not empty, `init` or
   `migrate` (else `BadMethod`).
3. Upgrade and SetAdmin: a contract is at `contract` and its `admin` is the sender (else `NotAdmin`).
   A contract whose admin is None can never be upgraded and never get an admin again.
4. `gas ≤ MAX_TX_GAS` (else `GasLimit`) and `fee ≥ ceil(gas / GAS_PER_COIN)` (else `FeeTooLow`);
   SetAdmin has no gas (0).
5. Crediting the proposer `fee` does not overflow.

Whether the code is valid, the contract exists or the call succeeds does not affect validity.

**Effects of a valid transaction**: the sender pays `cost` (fee + amount), its nonce rises, its key is
stored if new, the proposer gets `fee`. Then the contract runs (below) and a receipt is appended to
`v3.receipts`. If the run succeeds, its coin movements are applied to the accounts (each address's net
change; a result above `u64` max makes the run fail with `balance overflow`, which undoes it). If it
fails, everything it did is undone and `amount` is credited back to the sender: only the fee and the
nonce remain. `gas_used` is all of `gas` when gas ran out, else what was used. Events are kept only on
success, in the order they were emitted, each with the contract that emitted it.

- **Deploy**: the contract is recorded first (`ContractInfo`; code under its hash, stored once however
  many contracts share it; empty storage), then run with upfront gas `GAS_DEPLOY_BASE + |code| ·
  GAS_DEPLOY_BYTE`: compiled and instantiated, and if it exports `init` (type `() → ()`), `init` runs with
  `input`, caller = sender, value 0. An address can hold coins before its contract exists. On failure
  the contract, its storage and (if no other contract uses it) its code are removed again. On success
  `receipt.contract` is the address.
- **Call**: run `contract`'s export `method` (type `() → ()`) with `input`, caller = sender, value =
  `amount`.
- **Upgrade**: the contract's `code_hash` becomes the new code's hash (code stored if new) and
  `upgraded_at` the block height; then it runs with upfront gas `GAS_DEPLOY_BASE + |code| ·
  GAS_DEPLOY_BYTE`, entry the new code's export `migrate` (type `() → ()`, optional), `input`, caller =
  sender, value 0, and its storage and coins unchanged. On failure `code_hash` and `upgraded_at` are put
  back and the new code is removed if no other contract uses it. On success `receipt.contract` is the
  contract. Old code stays stored.
- **SetAdmin**: the contract's `admin` becomes `admin`. No code runs and no receipt is made. Mempool
  checks apply it too (it decides who may upgrade next).
- `Deploy.admin` sets the new contract's admin; `upgraded_at` starts at 0.

**Running a contract** `C` with `value` v and gas g (also for calls between contracts):

1. If no contract is at `C`: fail with `no contract at this address`, gas used `min(GAS_CALL_BASE, g)`.
2. Upfront gas `GAS_CALL_BASE + |code of C| · GAS_CALL_CODE_BYTE` (the deploy's upfront above for a
   deploy); if g is below it, fail with `out of gas` using all of g. Code that does not compile fails
   with `invalid code` (gas used: the upfront).
3. Move v coins to `C` (from the calling contract, or from the sender's coins already taken), push `C`
   on the call stack, and run with g minus the upfront as fuel.
4. On success `C`'s storage writes, coin movements and events stay (as part of the transaction; an
   outer failure still undoes them). On failure everything `C` did is undone, including what the
   contracts it called did and the coins sent to it.

Coin movements are kept in a ledger for the transaction: a contract's `balance` is its account balance
plus the movements so far; they reach the accounts only when the whole transaction succeeds.

**Calls between contracts** (`call`): a contract `A` names a contract `B`, a method, an input, an
amount of `A`'s coins and a gas limit (0 or more than `A` has left = all of it). The call costs `A`
`GAS_HOST_CALL + GAS_CALL_CONTRACT` and returns a status without running `B` when: `B` is on the call
stack (`CALL_REENTRANT` = 3, so no contract is ever re-entered), the stack already holds
`MAX_CALL_DEPTH` contracts (`CALL_TOO_DEEP` = 4), there is no contract at `B` (`CALL_NO_CONTRACT` = 5),
or `A` has fewer coins than the amount (`CALL_NO_COINS` = 2). Otherwise `B` runs as above with caller
= `A`, and `A` is charged the gas `B` used. The status is `CALL_OK` = 0 (then `return_len` /
`return_read` give `B`'s return value) or `CALL_FAILED` = 1 (`B` was undone; `A` keeps running and may
abort, which undoes `B`'s successful calls too). The method `init` and an empty method name fail like
a missing method, and so does `migrate`. In a read-only run, calls are allowed but sending coins is
not.

**Compilation rules**: floating-point types and instructions, SIMD, threads, 64-bit memory, more than
one memory, tail calls, wide arithmetic, custom page sizes and a `start` function are refused;
custom sections are ignored; wasmi's strict module limits apply. At run time, per contract: at most
`MAX_MEMORY_BYTES` of linear memory (`memory.grow` beyond it returns −1), 1 memory, 4 tables of at most
10,000 elements, 1 instance, call depth `MAX_RECURSION_DEPTH` inside the module.

**Host functions** (module `env`; pointers and lengths are `i32` read as unsigned, amounts and gas
`i64` read as unsigned; every call costs `GAS_HOST_CALL`, every byte copied `GAS_BYTE`; a pointer
outside memory or an over-long argument fails the call):

| Function | Signature | Does |
|---|---|---|
| `input_len` / `input_read` | `() → i32` / `(ptr)` | length of / copy the input |
| `caller` / `self_address` | `(ptr)` | write 32 bytes |
| `value` / `balance` / `height` | `() → i64` | coins sent; own balance now (ledger included); block height |
| `storage_read` | `(kp, kl, vp, cap) → i32` | `GAS_STORAGE_READ`; value length or −1; copies ≤ `cap` bytes |
| `storage_write` | `(kp, kl, vp, vl)` | `GAS_STORAGE_WRITE + (kl + vl) · GAS_STORAGE_BYTE` |
| `storage_remove` | `(kp, kl) → i32` | `GAS_STORAGE_WRITE`; 1 if the key was set |
| `transfer` | `(to_ptr, amount) → i32` | `GAS_TRANSFER`; 0 = done, 1 = not enough coins; amount 0 fails the call |
| `emit` | `(tp, tl, dp, dl)` | `GAS_EVENT + (tl + dl) · GAS_EVENT_BYTE` |
| `set_return` | `(p, n)` | set the return value |
| `abort` | `(p, n)` | fail with `abort: <message>` (cut to 256 bytes, control characters as spaces) |
| `sha3` | `(p, n, out)` | `GAS_SHA3 + n · GAS_SHA3_BYTE`; write SHA3-256 |
| `call` | `(to_ptr, mp, ml, ip, il, amount, gas) → i32` | call another contract (above) |
| `return_len` / `return_read` | `() → i32` / `(ptr)` | the last successful callee's return value |

Keys are at most `MAX_KEY_BYTES`, values `MAX_VALUE_BYTES`, return values `MAX_RETURN_BYTES`; per
transaction (all contracts together) at most `MAX_EVENTS` events (topic ≤ `MAX_TOPIC_BYTES`, data ≤
`MAX_EVENT_DATA_BYTES`) and `MAX_TRANSFERS` payouts. A contract reads and writes only its own storage.
In a read-only call `storage_write`, `storage_remove`, `transfer`, `emit` and sending coins with
`call` fail.

**Receipt errors** are fixed strings: `out of gas`, `invalid code`, `cannot instantiate (imports or
memory)`, `no such method`, `no contract at this address`, `address in use`, `balance overflow`,
`trap: <unreachable | memory out of bounds | table out of bounds | call to null | division by zero |
integer overflow | bad conversion | call stack exhausted | indirect call type mismatch | growth
limited | other>`, the host messages `contract exports no memory`, `memory access out of bounds`,
`argument too long`, `transfer of zero coins`, `too many transfers`, `too many events`, `state change in
a read-only call`, `method name is not UTF-8`, `host error`, and `abort: …`. An `init` export of
another type than `() → ()` fails the deploy with `no such method`. A receipt records the outermost
contract's error; a callee's failure shows only as the status its caller received.

## 17. Protocol 5 (draft, `src/rules.rs`)

**Status: a draft.** It runs, but its rules can still change until a release says that they are fixed, and a chain made with the draft may then
stop working: if a rule of it changes, it gets another number, so that a newer version refuses such a chain by name and does not execute it by the wrong rules. `qchain init` therefore still makes protocol 3 chains; `--protocol 5` asks for the draft. Why each rule is as it is:
`PROPOSAL_PROTOCOL5.md`. Everything not named here is as under protocol 3. Number 4 was the first draft, in v0.29.0 only: it had 17.1 to 17.8 without `marks`
and `deposits`, and no version from v0.30.0 on opens such a chain.

**17.1 Amounts.** Every amount in the state, in transactions and in contracts counts **units**; a coin is `COIN` = 1,000,000 units. The rules only ever count
units. Under protocols 1 to 3 a unit is a coin. `MAX_GENESIS_SUPPLY` stays 2^60, in units: about 1.15 million million coins.

The numbers are the fields of `Rules` in `src/rules.rs`; the names in capitals are those of §14.

| Name | Protocol 3 | Protocol 5 (units) | in coins |
|---|---|---|---|
| `MIN_STAKE` / `MIN_SELF_STAKE` | 10,000 / 5,000 | 10,000,000,000 / 5,000,000,000 | 10,000 / 5,000 |
| `MIN_DELEGATION` | 1,000 | 1,000,000,000 | 1,000 |
| Gas for one unit (`gas_per_unit`) | 1,000,000 | 1 | 1,000,000 gas cost 1 coin, as before |
| `min_fee` | none (nodes ask for 1) | 100,000 | 0.1 |
| Reward | 1,000 for each block | 30,000 for each millisecond | 30 for each second |
| `FUEL_CALL` / `FUEL_CALL_INDIRECT` | 3 / 6 | 6 / 12 | |
| `GAS_CALL_CODE_BYTE` | 16 | 32 | |
| `GAS_STORAGE_READ` | 2,000, and `GAS_BYTE` for each byte copied | 12,000, and `GAS_STORAGE_READ_BYTE` = 2 for each byte of the stored value | |

**17.2 The lowest fee is a rule.** Between checks 4 and 5 of §5: `fee ≥ min_fee`, else `FeeTooLow`. Exempt, because the chain needs them and they are only valid
while there is something to punish or to end: Evidence, ProposalEvidence, Unjail. A contract transaction must also pay for its gas (§16); the higher of the two counts, they are not added.

**17.3 State.** `StateV5 { time: u64, gap: u64, turns: Vec<(Address, i128)>, marks: Vec<(u64, u64)>, deposits: u64 }`: the `time` of the newest block (ms; 0 after genesis), how many milliseconds the next block's reward pays for, the credits of §17.8 in address order, the marks of §17.10, and all deposits of §17.9 together. The
state root's last part becomes `encode((unbonding, minted, burned, v2.reward_pool, protocol, v3.receipts, v5))`; the rest of it, its prefix included, is as under protocol 3.

**17.4 Reward for time.** `begin_block` also takes the block's `time`. Step 4 pays `v5.gap · 30,000` units in place of `BLOCK_REWARD`, shared as before. Then, for a block with time `t`:
`gap = 0` if `v5.time = 0` (nothing to count from), else `min(t − v5.time, max_paid_ms)` with `max_paid_ms` = 60,000; and `v5.time = t`.

So a leader is paid for the time between the two blocks *before* its own. The time it writes itself into its header decides what the *next* leader gets. That is on purpose: if a leader were paid up to
its own time, one that sets its clock 15 s ahead (as far as the others vote for) would take on a busy chain the reward of the 14 blocks after it as well. The sum paid for a stretch of time is the same
however many blocks it has; a chain that stands still is paid for one minute of it.

**17.5 Time for contracts.** Host function `time: () → i64`, cost `GAS_HOST_CALL`: `v5.time / 1000`, the time of the block the call is in, in whole seconds since 1970; in a read-only call that of
the newest block. It never goes back. The leader chooses it, up to about 15 s ahead of the others' clocks (node policy, §13) and not before the last block: good for days, useless as a random number. A
module that imports `time` cannot be instantiated under protocol 3.

**17.6 Reading.** `storage_read` costs `GAS_HOST_CALL + GAS_STORAGE_READ` and the key's bytes before the read, and after it `GAS_STORAGE_READ_BYTE` for each byte of the stored value, whatever `cap` is. Copying it
costs nothing more. A key that is not set costs only the first part.

**17.7 Why a callee failed.** When `call` returns `CALL_FAILED`, `return_len` and `return_read` give the callee's receipt error (§16) as UTF-8, cut to at most 256 bytes at the end of a character. Under protocol
3 they give nothing. For the other statuses there is nothing to give, as before.

**17.8 Whose turn it is** (`src/turns.rs`), in place of `pick_proposer` for round 0. Under protocols 1 to 3 the hash of the last block chooses the next leader, and whoever makes that block can try hashes until the choice falls
on itself (AUDIT_PREP F62). Here neither the hash nor the time of a block has an influence, only the stakes. `next(active, turns)`, with the active set before the block in address order, `n` its size, `T` its total power, all numbers signed:

1. Each active validator's credit is the one in `turns`, or `−(T + T / 8)` if it has none there. Credits of validators that are not active are dropped.
2. `ratio = ceil((largest − smallest credit) / 2T)`; if it is above 1, every credit is divided by it (towards zero).
3. `middle = floor(sum of the credits / n)`; every credit becomes `credit − middle + power`.
4. The leader is the one with the most credit, of several the one with the lowest address. Its credit drops by `T`.

The leader of round 0 of the next block is the leader `next` gives; the leader of round `k` is `k` places after it in address order, as before (§7). `begin_block` stores the credits `next` gives, first of all, from
the active set as it was before the block; which round the block came from and who made it do not matter. With an empty active set there are no credits and no leader. This is Tendermint's
proposer priority. Each validator leads as often as its share of the power says, at any moment to within two turns; the order is known in advance to everybody.

**17.9 Deposits for storage.** What a contract stores is kept by every validator for as long as it is there, so for as long coins are kept, too:

- A stored entry is `payer (32 bytes) ‖ value`, and that is what the storage tree commits to. Contracts see the value alone, and `GAS_STORAGE_READ_BYTE` and the limits of §16 count it alone.
- The deposit of an entry is `deposit_per_byte` = 1,000 units for each byte of its key and its value and for 64 (`DEPOSIT_ENTRY_BYTES`) more: a coin for a thousand bytes.
- `storage_write` keeps the entry's payer if there is an entry and the new value is as long as the old one. Otherwise the payer is the transaction's sender (not the calling contract).
- When a contract transaction has succeeded, every entry it wrote or removed is compared with what it was before the transaction: the old entry's deposit goes back to the old payer, and the new entry's is taken from the new one. It does not
  matter who removes an entry. These amounts and the payments of contracts are added up for each address and applied together; if the sender then has less than nothing, the transaction fails like any other, with the error
  `the sender has too few coins for the storage deposit`: fee paid, everything else undone. While contracts run, deposits are not visible to them.
- `v5.deposits` is the sum over all entries. **Supply** (§5) includes it.

Writing an entry costs at least `20,000 + 100 · (key + value)` gas, and a unit buys one gas. So the deposits a transaction takes are never more than ten times its fee, which its sender signs. Contract code has no deposit: it cannot be removed, and its price is paid once.

**17.10 Waiting times.** Where protocol 3 compares a height, protocol 5 compares the block's time `v5.time` (milliseconds), and `release`, `jail_release` and the start of a raised commission are such times:

| | Protocol 3 | Protocol 5 |
|---|---|---|
| Coins taken out of stake come back after | `UNBOND_BLOCKS` = 20 blocks | `unbond_ms`: 7 days |
| `Unjail` is possible after | `JAIL_BLOCKS` = 15 blocks | `jail_ms`: 10 minutes |
| A raised commission begins after | `COMMISSION_DELAY` = 20 blocks | `commission_ms`: 24 hours |

*Marks and evidence.* After step 0 of `begin_block` at height `h` and time `t`: if there is no mark, or `t` is at least an hour (`MARK_MS`) after the last one's, `(h, t)` is added; then, while there is a second mark and it is at least 7 days older than `t`,
the first is removed. Evidence for height `e` is in time if `e ≤ h` and the last mark at or before `e` exists and is less than 7 days older than `v5.time`. That mark is not younger than block `e`, so coins that left the stake in block `e` or later are still held. It can be an hour
less than seven days, never more.

*The queue.* Coins on their way back are encoded into every block's state root one by one. So an `Unstake` or `Undelegate` must take out at least `min_delegation` and leave at least that much, or take everything: `DelegationTooSmall` otherwise.
