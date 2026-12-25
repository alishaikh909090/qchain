//! Ledger with proof-of-stake: accounts, staking, unbonding, slashing, BFT finality.
//!
//! Security economics:
//!   - validator set and voting power come from bonded stake recorded on-chain
//!   - finality needs > 2/3 of total active STAKE (not head-count)
//!   - double-signing (two votes at one height) = provable on-chain -> 100% of stake
//!     (including coins still unbonding) slashed, validator tombstoned forever
//!   - downtime (JAIL_AFTER_MISSED consecutive missed blocks) -> jailed + 1% slashed
//!   - unstaked coins stay slashable for UNBOND_BLOCKS, so you can't misbehave and run

use crate::consensus::VoteKind;
use crate::crypto::*;
use crate::rules::{Rules, rules};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MIN_STAKE: u64 = 10_000;
/// At most this many validators are active (the eligible ones with the most stake; ties go to the
/// lower address). Bounds the work per block (votes to verify, downtime checks) and the size of
/// finality certificates however many accounts stake.
pub const MAX_ACTIVE_VALIDATORS: usize = 100;
/// Smallest new delegation. Every block pays the proposer's delegators one by one, so 1-coin
/// delegations were a cheap way to make every block slower and the state bigger (v0.16.2).
pub const MIN_DELEGATION: u64 = 1_000;
pub const UNBOND_BLOCKS: u64 = 20;
pub const JAIL_AFTER_MISSED: u32 = 10;
pub const JAIL_BLOCKS: u64 = 15;
pub const DOWNTIME_SLASH_BPS: u64 = 100; // 1%
/// Protocol 2 (v0.17): a validator is jailed when it missed more than DOWNTIME_MAX_MISSED of the
/// last DOWNTIME_WINDOW blocks it was expected to sign (protocol 1: JAIL_AFTER_MISSED in a row).
/// A proposer can leave signatures out of `last_commit`, so a run of 10 hostile proposers could
/// jail an honest validator under protocol 1; under protocol 2 it takes most of 100 blocks.
pub const DOWNTIME_WINDOW: u32 = 100;
pub const DOWNTIME_MAX_MISSED: u32 = 50;
/// Fixed-point scale of the protocol-2 reward index (coins per bonded coin, times 2^64).
pub const REWARD_SCALE_BITS: u32 = 64;
/// Protocol 1 = the rules up to v0.16, 2 = v0.17 (reward index, downtime window), 3 = v0.18 (smart
/// contracts, src/vm.rs), 4 = the draft of v0.29 (src/rules.rs).
pub const LATEST_PROTOCOL: u32 = 5;
/// What `init` creates networks with. Protocol 5 is a draft: its rules can change until it is this one.
pub const DEFAULT_PROTOCOL: u32 = 3;
pub const REPORTER_REWARD_PCT: u64 = 10;
/// Upper bound for the initial supply: keeps all u64 sums (and 3x/2x quorum products) far from overflow.
pub const MAX_GENESIS_SUPPLY: u64 = 1 << 60;
pub const BLOCK_REWARD: u64 = 1000;
/// Consensus rule: a block may carry at most this many transactions. Honest leaders propose at
/// most 300 (node.rs MAX_PROPOSE_TXS); the margin lets that policy be raised without a fork while
/// bounding what a malicious leader can make every validator execute.
pub const MAX_BLOCK_TXS: usize = 1000;
/// A validator must keep this much of its OWN coins bonded (skin in the game), delegated or not.
pub const MIN_SELF_STAKE: u64 = 5_000;
pub const DEFAULT_COMMISSION_BPS: u64 = 1000; // 10%
pub const MAX_COMMISSION_BPS: u64 = 5000; // 50%
/// A commission INCREASE takes effect this many blocks after it is announced, so delegators can leave first.
/// A decrease is immediate.
pub const COMMISSION_DELAY: u64 = 20;
/// Protocol 5 writes down a block's height and time this often (`StateV5::marks`).
pub const MARK_MS: u64 = 3_600_000;
/// Error of a contract transaction that stores more than its sender can leave a deposit for (protocol 5).
pub const NO_DEPOSIT: &str = "the sender has too few coins for the storage deposit";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Genesis {
    pub chain_id: u32,
    /// (validator ML-DSA public key, initial bonded stake)
    pub validators: Vec<(Vec<u8>, u64)>,
    pub alloc: Vec<(Address, u64)>,
}

impl Genesis {
    /// Why no chain can start from this genesis, if none can.
    pub fn problem(&self) -> Option<String> {
        // arithmetic headroom: every sum of balances/stakes later fits in u64 with room to spare
        let supply: u128 = self.alloc.iter().map(|(_, a)| *a as u128).sum::<u128>()
            + self
                .validators
                .iter()
                .map(|(_, a)| *a as u128)
                .sum::<u128>();
        if supply > MAX_GENESIS_SUPPLY as u128 {
            return Some(format!(
                "genesis supply {supply} exceeds the maximum {MAX_GENESIS_SUPPLY}"
            ));
        }
        let mut seen = BTreeSet::new();
        if !self.alloc.iter().all(|(a, _)| seen.insert(*a)) {
            return Some("genesis allocates the same address twice".into());
        }
        None
    }
}

/// genesis.bin: protocol 1 is the encoded `Genesis` (as written by every version up to v0.16);
/// protocol 2 and later append the protocol number (u32). The decoder is strict, so each byte
/// string has exactly one reading.
pub fn genesis_to_bytes(g: &Genesis, protocol: u32) -> Vec<u8> {
    if protocol <= 1 {
        crate::codec::to_vec(g).unwrap()
    } else {
        crate::codec::to_vec(&(&g.chain_id, &g.validators, &g.alloc, protocol)).unwrap()
    }
}
pub fn genesis_from_bytes(b: &[u8]) -> Option<(Genesis, u32)> {
    if let Ok((chain_id, validators, alloc, protocol)) =
        crate::codec::from_slice::<(u32, Vec<(Vec<u8>, u64)>, Vec<(Address, u64)>, u32)>(b)
    {
        return (protocol > 1 && crate::rules::known(protocol)).then_some((
            Genesis {
                chain_id,
                validators,
                alloc,
            },
            protocol,
        ));
    }
    crate::codec::from_slice::<Genesis>(b).ok().map(|g| (g, 1))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum TxKind {
    Transfer {
        to: Address,
        amount: u64,
    },
    /// Bond coins; the sender's key becomes (or stays) a validator identity.
    Stake {
        amount: u64,
    },
    /// Start unbonding; coins return after UNBOND_BLOCKS (slashable until then).
    Unstake {
        amount: u64,
    },
    /// Return from jail after the jail period.
    Unjail,
    /// Bond coins behind a validator: earn a share of its rewards, share its slashing.
    Delegate {
        validator: Address,
        amount: u64,
    },
    /// Start unbonding a delegation (slashable for UNBOND_BLOCKS).
    Undelegate {
        validator: Address,
        amount: u64,
    },
    /// Validator sets the cut it keeps from its delegators' rewards (max MAX_COMMISSION_BPS).
    SetCommission {
        bps: u64,
    },
    /// Proof that a validator signed two different blocks at the same height.
    Evidence(Box<Evidence>),
    /// Proof that a round leader signed two different proposals for the same height and round.
    ProposalEvidence(Box<ProposalEvidence>),
    /// Protocol 2: pay out the rewards a delegation to `validator` has earned so far.
    ClaimRewards {
        validator: Address,
    },
    /// Protocol 3: create a contract from WebAssembly `code` and run its `init` export (if any)
    /// with `input`. The contract's address is `vm::contract_address(sender, nonce)`. `admin` may
    /// later replace its code (`Upgrade`); None = nobody, ever.
    Deploy {
        code: Vec<u8>,
        input: Vec<u8>,
        gas: u64,
        admin: Option<Address>,
    },
    /// Protocol 3: run `method` of `contract` with `input`, sending it `amount` coins.
    Call {
        contract: Address,
        method: String,
        input: Vec<u8>,
        amount: u64,
        gas: u64,
    },
    /// Protocol 3, sender must be the contract's admin: replace its code with `code`, keeping its
    /// storage and coins, and run the new code's `migrate` export (if any) with `input`.
    Upgrade {
        contract: Address,
        code: Vec<u8>,
        input: Vec<u8>,
        gas: u64,
    },
    /// Protocol 3, sender must be the contract's admin: hand the admin role to `admin`, or give it
    /// up for good (None: the code can never change again).
    SetAdmin {
        contract: Address,
        admin: Option<Address>,
    },
}

/// Proof of leader equivocation: two DIFFERENT signed proposals (block hash and/or proof-of-lock
/// round differ) by the same key for the same height and round. Both signatures must verify over
/// `proposal_bytes` (CTX_PROPOSAL). An honest leader signs exactly one proposal per round.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProposalEvidence {
    pub offender: Address,
    pub height: u64,
    pub round: u32,
    pub pol_a: Option<u32>,
    pub hash_a: Hash,
    pub sig_a: Vec<u8>,
    pub pol_b: Option<u32>,
    pub hash_b: Hash,
    pub sig_b: Vec<u8>,
}

/// Proof of double-signing: two DIFFERENT votes (values `hash_a` != `hash_b`; `None` = nil) of the
/// same kind by the same validator for the same height and round. Both signatures must verify
/// over `vote_bytes`, which commit to the chain id, kind, height, round and value.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Evidence {
    pub offender: Address,
    pub kind: VoteKind,
    pub height: u64,
    pub round: u32,
    pub hash_a: Option<Hash>,
    pub sig_a: Vec<u8>,
    pub hash_b: Option<Hash>,
    pub sig_b: Vec<u8>,
}

/// Bytes a round leader signs (CTX_PROPOSAL) for its proposal: block hash plus the round and
/// proof-of-lock round it is proposed in. A relayed block cannot be re-labelled with another
/// round or POL round without breaking this signature.
pub fn proposal_bytes(
    chain_id: u32,
    height: u64,
    round: u32,
    pol_round: Option<u32>,
    block: Hash,
) -> Vec<u8> {
    crate::codec::to_vec(&(chain_id, height, round, pol_round, block)).unwrap()
}

/// The exact bytes a validator signs (with context CTX_VOTE) for a consensus vote. Binding the
/// chain id, kind, height and round means a vote can never be replayed on another chain, height,
/// round or as a different vote type.
pub fn vote_bytes(
    chain_id: u32,
    kind: VoteKind,
    height: u64,
    round: u32,
    hash: Option<Hash>,
) -> Vec<u8> {
    crate::codec::to_vec(&(chain_id, kind as u8, height, round, hash)).unwrap()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TxBody {
    pub scheme: u8,
    /// Sender address = SHA3(scheme || public key). The key itself is revealed once, on first spend.
    pub from: Address,
    pub kind: TxKind,
    pub fee: u64,
    pub nonce: u64,
    pub chain_id: u32,
}

impl TxBody {
    /// Coins leaving the sender's spendable balance.
    pub fn cost(&self) -> Option<u64> {
        let base = match &self.kind {
            TxKind::Transfer { amount, .. }
            | TxKind::Stake { amount }
            | TxKind::Delegate { amount, .. }
            | TxKind::Call { amount, .. } => *amount,
            _ => 0,
        };
        base.checked_add(self.fee)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Tx {
    pub body: TxBody,
    pub sig: Vec<u8>,
    /// Sender's public key: required on an account's first transaction, omitted afterwards
    /// (the chain stores it). Not signed: it is bound to the signed `from` by hashing.
    pub pk: Option<Vec<u8>>,
}

impl Tx {
    pub fn build(kp: &Keypair, kind: TxKind, fee: u64, nonce: u64, chain_id: u32) -> Tx {
        let body = TxBody {
            scheme: SCHEME_MLDSA65,
            from: kp.address(),
            kind,
            fee,
            nonce,
            chain_id,
        };
        let sig = kp.sign(&crate::codec::to_vec(&body).unwrap(), CTX_TX);
        Tx {
            body,
            sig,
            pk: Some(kp.pk.clone()),
        }
    }
    pub fn new(kp: &Keypair, to: Address, amount: u64, fee: u64, nonce: u64, chain_id: u32) -> Tx {
        Tx::build(kp, TxKind::Transfer { to, amount }, fee, nonce, chain_id)
    }
    /// Transaction id = hash of the signed body and the signature. The optional `pk` is NOT part
    /// of it: it is unsigned, so anyone relaying a transaction could add or strip it, and an id
    /// that covered it would let a third party change a pending transaction's id (malleability).
    pub fn id(&self) -> Hash {
        let mut m = b"qchain/txid/v2".to_vec();
        m.extend_from_slice(&crate::codec::to_vec(&self.body).unwrap());
        m.extend_from_slice(&self.sig);
        sha3(&m)
    }
    pub fn sender(&self) -> Address {
        self.body.from
    }
    /// Drop the public key (use once the chain already knows it): saves ~2 KB per transaction.
    pub fn without_pk(mut self) -> Tx {
        self.pk = None;
        self
    }
    /// The key to verify with: the one carried, else the one the chain has stored; it must hash to `from`.
    pub fn resolve_pk<'a>(&'a self, known: Option<&'a [u8]>) -> Option<&'a [u8]> {
        let pk = self.pk.as_deref().or(known)?;
        (address_of(pk) == self.body.from).then_some(pk)
    }
    pub fn sig_ok_with(&self, known: Option<&[u8]>) -> bool {
        self.body.scheme == SCHEME_MLDSA65
            && self.resolve_pk(known).is_some_and(|pk| {
                verify(
                    pk,
                    &crate::codec::to_vec(&self.body).unwrap(),
                    &self.sig,
                    CTX_TX,
                )
            })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Header {
    pub chain_id: u32,
    pub height: u64,
    /// Consensus round the block was proposed in (leader failover).
    pub round: u32,
    pub prev: Hash,
    pub tx_root: Hash,
    /// Commits to the previous block's full vote set (used for downtime tracking).
    pub last_commit_root: Hash,
    pub state_root: Hash,
    pub proposer: Address,
    pub time: u64,
}

impl Header {
    pub fn hash(&self) -> Hash {
        sha3(&crate::codec::to_vec(self).unwrap())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Vote {
    pub validator: Address,
    /// Consensus round the precommit was cast in (part of what is signed).
    pub round: u32,
    pub sig: Vec<u8>,
}

/// A consensus vote as gossiped between nodes (prevotes and precommits).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SignedVote {
    pub kind: VoteKind,
    pub height: u64,
    pub round: u32,
    pub hash: Option<Hash>,
    pub validator: Address,
    pub sig: Vec<u8>,
}

impl SignedVote {
    pub fn sign(
        kp: &Keypair,
        chain_id: u32,
        kind: VoteKind,
        height: u64,
        round: u32,
        hash: Option<Hash>,
    ) -> Self {
        SignedVote {
            kind,
            height,
            round,
            hash,
            validator: kp.address(),
            sig: kp.sign(&vote_bytes(chain_id, kind, height, round, hash), CTX_VOTE),
        }
    }
    pub fn verify_with(&self, pk: &[u8], chain_id: u32) -> bool {
        verify(
            pk,
            &vote_bytes(chain_id, self.kind, self.height, self.round, self.hash),
            &self.sig,
            CTX_VOTE,
        )
    }
    /// As a certificate entry (only meaningful for precommits).
    pub fn as_vote(&self) -> Vote {
        Vote {
            validator: self.validator,
            round: self.round,
            sig: self.sig.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Block {
    pub header: Header,
    pub txs: Vec<Tx>,
    /// Votes for the previous block, gathered by this proposer (incl. late ones).
    pub last_commit: Vec<Vote>,
    /// Finality certificate for THIS block: votes on the header hash.
    pub votes: Vec<Vote>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub balance: u64,
    pub nonce: u64,
    /// Public key, stored when the account first spends.
    pub pk: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ValInfo {
    pub pk: Vec<u8>,
    /// Total bonded = own stake + delegated.
    pub stake: u64,
    pub delegated: u64,
    pub commission_bps: u64,
    /// announced increase: (new bps, block height from which it applies)
    pub pending_commission: Option<(u64, u64)>,
    pub missed: u32,
    pub jailed: bool,
    pub jail_release: u64,
    pub tombstoned: bool,
}

impl ValInfo {
    /// Meets the requirements to validate (not slashed or jailed, enough total and own stake).
    /// Whether it IS active also depends on rank: see `select_active` and MAX_ACTIVE_VALIDATORS.
    pub fn eligible(&self, r: &Rules) -> bool {
        !self.tombstoned
            && !self.jailed
            && self.stake >= r.min_stake
            && self.stake - self.delegated >= r.min_self_stake
    }
    pub fn status(&self, r: &Rules) -> &'static str {
        if self.tombstoned {
            "SLASHED (tombstoned)"
        } else if self.jailed {
            "JAILED"
        } else if self.stake < r.min_stake || self.stake - self.delegated < r.min_self_stake {
            "inactive (stake < min)"
        } else {
            "active"
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Unbond {
    pub owner: Address,
    /// Validator this stake was bonded to (slashing follows it).
    pub from: Address,
    pub amount: u64,
    pub release: u64,
}

/// State maps keep a Merkle root up to date as they change (`smt::TMap`); protocol 3 state roots
/// are made from those roots, so a block costs hashing in proportion to what it changed.
pub use crate::accounts::Accounts;
pub type Validators = crate::smt::TMap<Address, ValInfo, 2>;
pub type Delegations = crate::smt::TMap<(Address, Address), u64, 3>;

impl crate::smt::Leaf for Account {
    /// The key is committed through the address (see `state_root`), not hashed again.
    fn leaf_bytes(&self) -> Vec<u8> {
        crate::codec::to_vec(&(self.balance, self.nonce, self.pk.is_some())).unwrap()
    }
}
impl crate::smt::Leaf for ValInfo {
    fn leaf_bytes(&self) -> Vec<u8> {
        crate::codec::to_vec(self).unwrap()
    }
}
impl crate::smt::Leaf for SignWindow {
    fn leaf_bytes(&self) -> Vec<u8> {
        crate::codec::to_vec(self).unwrap()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub accounts: Accounts,
    pub validators: Validators,
    pub unbonding: Vec<Unbond>,
    /// (validator, delegator) -> amount
    pub delegations: Delegations,
    pub minted: u64,
    pub burned: u64,
    /// Rule set: 1 = the original rules (chains made up to v0.16), 2 = v0.17 rules, 3 = contracts
    /// (v0.18 and later), 4 = the draft (v0.29). Fixed at genesis.
    pub protocol: u32,
    /// Protocol-2 state; empty under protocol 1.
    pub v2: StateV2,
    /// Protocol-3 state (contracts); empty under protocols 1 and 2.
    pub v3: StateV3,
    /// Protocol-5 state; empty, and not encoded, under protocols 1 to 3.
    pub v5: StateV5,
}

/// Protocol-5 additions to the state.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StateV5 {
    /// The newest block's time (ms, 0 after genesis).
    pub time: u64,
    /// How much time (ms) the next block's reward pays for.
    pub gap: u64,
    /// Whose turn it is.
    pub turns: crate::turns::Turns,
    /// (height, time) of the first block in every hour, as far back as something can still be punished.
    pub marks: Vec<(u64, u64)>,
    /// All coins kept as deposits for what contracts store.
    pub deposits: u64,
}

// The fields in order, as `derive` would do it; `v5` only where it exists, so that an older chain's state is encoded as it always was.
impl Serialize for State {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut t = s.serialize_tuple(if self.protocol >= 5 { 10 } else { 9 })?;
        t.serialize_element(&self.accounts)?;
        t.serialize_element(&self.validators)?;
        t.serialize_element(&self.unbonding)?;
        t.serialize_element(&self.delegations)?;
        t.serialize_element(&self.minted)?;
        t.serialize_element(&self.burned)?;
        t.serialize_element(&self.protocol)?;
        t.serialize_element(&self.v2)?;
        t.serialize_element(&self.v3)?;
        if self.protocol >= 5 {
            t.serialize_element(&self.v5)?;
        }
        t.end()
    }
}
impl<'de> Deserialize<'de> for State {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<State, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = State;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a state")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<State, A::Error> {
                fn get<'de, A: serde::de::SeqAccess<'de>, T: Deserialize<'de>>(
                    s: &mut A,
                ) -> Result<T, A::Error> {
                    let missing = || serde::de::Error::custom("the state ends too early");
                    s.next_element()?.ok_or_else(missing)
                }
                let mut r = State {
                    accounts: get(&mut s)?,
                    validators: get(&mut s)?,
                    unbonding: get(&mut s)?,
                    delegations: get(&mut s)?,
                    minted: get(&mut s)?,
                    burned: get(&mut s)?,
                    protocol: get(&mut s)?,
                    v2: get(&mut s)?,
                    v3: get(&mut s)?,
                    v5: StateV5::default(),
                };
                if r.protocol >= 5 {
                    r.v5 = get(&mut s)?;
                }
                Ok(r)
            }
        }
        d.deserialize_tuple(10, V)
    }
}

/// Protocol-3 additions to the state. Contract balances live in `accounts` like any other.
/// The maps behind `Arc` are shared between copies of the state until one copy changes them, so
/// copying the state does not copy every contract's code and storage.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StateV3 {
    pub contracts: crate::vm::Contracts,
    /// code hash (SHA3-256 of the code) -> code (committed by its hash alone)
    pub code: crate::vm::Code,
    pub storage: crate::storage::StorageMap,
    /// Receipts of the contract transactions in the current block, in block order.
    pub receipts: Vec<crate::vm::Receipt>,
    /// Coins that contracts sent in the current block. A note for the node's own index: neither encoded nor part of the state root.
    #[serde(skip)]
    pub sent: Notes,
}

/// What executing a block left for the node's indexes.
pub type Ran = (Vec<crate::vm::Receipt>, Vec<Sent>);
impl StateV3 {
    pub fn ran(&self) -> Ran {
        (self.receipts.clone(), self.sent.0.clone())
    }
}

/// Coins a contract sent, in transaction `tx`. The receipt does not say it, and receipts are part of the state root, so they
/// cannot say more without a new protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub tx: Hash,
    pub from: Address,
    pub to: Address,
    pub amount: u64,
}

/// What the node noted while it executed a block. Two states are equal whatever their notes are: a state that was read from a file has
/// none and is the same state.
#[derive(Clone, Debug, Default)]
pub struct Notes(pub Vec<Sent>);
impl PartialEq for Notes {
    fn eq(&self, _: &Notes) -> bool {
        true
    }
}

/// Protocol-2 additions to the state.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StateV2 {
    /// validator -> rewards earned so far per delegated coin, times 2^REWARD_SCALE_BITS
    pub reward_index: crate::smt::TMap<Address, u128, 4>,
    /// (validator, delegator) -> the validator's reward_index when this delegation last settled
    pub deleg_index: crate::smt::TMap<(Address, Address), u128, 5>,
    /// minted rewards owed to delegators but not yet paid out (part of the supply)
    pub reward_pool: u64,
    /// validator -> its record over the last DOWNTIME_WINDOW blocks it was expected to sign
    pub signing: crate::smt::TMap<Address, SignWindow, 6>,
}

/// One bit per block (1 = missed), newest in bit 0.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct SignWindow {
    pub missed_bits: u128,
    pub blocks: u32,
}

impl SignWindow {
    pub fn record(&mut self, missed: bool) {
        let mask = (1u128 << DOWNTIME_WINDOW) - 1;
        self.missed_bits = ((self.missed_bits << 1) | missed as u128) & mask;
        self.blocks = (self.blocks + 1).min(DOWNTIME_WINDOW);
    }
    pub fn missed(&self) -> u32 {
        self.missed_bits.count_ones()
    }
}

impl State {
    pub fn v2(&self) -> bool {
        self.protocol >= 2
    }
    pub fn rules(&self) -> &'static Rules {
        rules(self.protocol)
    }
    /// What waiting times are compared with: the newest block's time, up to protocol 3 the height.
    pub fn clock(&self, height: u64) -> u64 {
        if self.rules().knows_time {
            self.v5.time
        } else {
            height
        }
    }
    /// When a wait that begins now is over, as `clock` counts.
    fn after(&self, height: u64, blocks: u64, ms: u64) -> u64 {
        self.clock(height) + if self.rules().knows_time { ms } else { blocks }
    }
    /// Protocol 5: every entry on its way back has at least the smallest delegation in it, so that nobody can make the queue, which every block hashes,
    /// long with little: take that much at least and leave that much, or take everything.
    fn worth_taking_out(&self, amount: u64, left: u64) -> Result<(), Reject> {
        let r = self.rules();
        if r.knows_time && left > 0 && amount.min(left) < r.min_delegation {
            return Err(Reject::DelegationTooSmall);
        }
        Ok(())
    }
    /// Can what a validator signed at height `signed` still be punished? Only while coins that were taken out of its stake right then are
    /// still held: they are free again when the block begins at which this becomes false.
    pub(crate) fn punishable(&self, signed: u64, height: u64) -> bool {
        if signed > height {
            return false;
        }
        let r = self.rules();
        if !r.knows_time {
            return height - signed < UNBOND_BLOCKS;
        }
        // that block's own time is not in the state; it was not before that of the last mark up to it
        let mark = self.v5.marks.iter().rev().find(|m| m.0 <= signed);
        mark.is_some_and(|m| self.v5.time < m.1 + r.unbond_ms)
    }
    /// Leader of round 0 of the next block (protocol 5: `turns`). `prev`: hash of the newest block.
    fn first_leader(&self, prev: &Hash, height: u64) -> Address {
        let active = self.active_set();
        if self.protocol >= 5 {
            crate::turns::next(&active, &self.v5.turns).1
        } else {
            pick_proposer(&active, prev, height, 0)
        }
    }
    /// Protocol 2: rewards a delegation has earned and not yet been paid.
    pub fn pending_reward(&self, validator: &Address, delegator: &Address) -> u64 {
        let key = (*validator, *delegator);
        let (Some(&amt), Some(&start)) =
            (self.delegations.get(&key), self.v2.deleg_index.get(&key))
        else {
            return 0;
        };
        let now = self.v2.reward_index.get(validator).copied().unwrap_or(0);
        let owed = (amt as u128 * now.saturating_sub(start)) >> REWARD_SCALE_BITS;
        owed.min(self.v2.reward_pool as u128) as u64
    }
    /// Protocol 2: pay a delegation what it has earned and restart its count. Must run before the
    /// delegation's amount changes (delegate more, undelegate, slash).
    fn settle(&mut self, validator: &Address, delegator: &Address) -> Result<(), Reject> {
        if !self.v2() {
            return Ok(());
        }
        let owed = self.pending_reward(validator, delegator);
        self.v2.reward_pool -= owed;
        self.credit(*delegator, owed)?;
        let now = self.v2.reward_index.get(validator).copied().unwrap_or(0);
        if self.delegations.contains_key(&(*validator, *delegator)) {
            self.v2.deleg_index.insert((*validator, *delegator), now);
        } else {
            self.v2.deleg_index.remove(&(*validator, *delegator));
        }
        Ok(())
    }
    fn settle_all(&mut self, validator: &Address) -> Result<(), Reject> {
        let ds: Vec<Address> = self
            .delegations
            .range((*validator, [0u8; 32])..=(*validator, [255u8; 32]))
            .map(|((_, d), _)| *d)
            .collect();
        for d in ds {
            self.settle(validator, &d)?;
        }
        Ok(())
    }
    pub fn acct(&self, a: &Address) -> Account {
        self.accounts.get(a).unwrap_or_default()
    }
    /// The active validators, in address order (the order leader selection walks).
    pub fn active_set(&self) -> Vec<(Address, u64)> {
        select_active(self.validators.iter(), self.rules())
    }
    pub fn is_active(&self, a: &Address) -> bool {
        self.active_set().iter().any(|(x, _)| x == a)
    }
    pub fn total_power(&self) -> u64 {
        self.active_set().iter().map(|(_, s)| s).sum()
    }
    /// Every coin in existence: spendable + bonded + unbonding.
    pub fn supply(&self) -> u64 {
        self.accounts.balances()
            + self.validators.values().map(|v| v.stake).sum::<u64>()
            + self.unbonding.iter().map(|u| u.amount).sum::<u64>()
            + self.v5.deposits
            + self.v2.reward_pool
    }
    fn credit(&mut self, a: Address, amt: u64) -> Result<(), Reject> {
        let acct = self.accounts.entry(a).or_default();
        acct.balance = acct.balance.checked_add(amt).ok_or(Reject::Overflow)?;
        Ok(())
    }
}

/// The MAX_ACTIVE_VALIDATORS eligible validators with the most stake (ties: lower address first),
/// returned in address order. Below the cap this is simply every eligible validator.
pub fn select_active<'a>(
    vals: impl Iterator<Item = (&'a Address, &'a ValInfo)>,
    r: &Rules,
) -> Vec<(Address, u64)> {
    let mut v: Vec<(Address, u64)> = vals
        .filter(|(_, v)| v.eligible(r))
        .map(|(a, v)| (*a, v.stake))
        .collect();
    if v.len() > MAX_ACTIVE_VALIDATORS {
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(MAX_ACTIVE_VALIDATORS);
        v.sort_by_key(|a| a.0);
    }
    v
}

/// Commitment to the whole state. Protocols 1 and 2 hash the state in full; protocol 3 combines
/// Merkle roots (`state_root_v3`). Accounts are committed as (address, balance, nonce, has_pk) instead
/// of with their 1,952-byte public key: a stored key always hashes to its account's address (it is
/// only ever stored after `resolve_pk` checked that), so the address already commits to it. This
/// cuts the bytes hashed per account from ~2 KB to 49. Validators, unbonding entries, delegations
/// and supply counters are committed in full.
pub fn state_root(s: &State) -> Hash {
    use sha3::{Digest, Sha3_256};
    if s.protocol >= 3 {
        return state_root_v3(s);
    }
    let mut h = Sha3_256::new();
    h.update(b"qchain-state-root-v2");
    h.update((s.accounts.len() as u64).to_le_bytes());
    for (a, acct) in &s.accounts {
        h.update(a);
        h.update(acct.balance.to_le_bytes());
        h.update(acct.nonce.to_le_bytes());
        h.update([acct.pk.is_some() as u8]);
    }
    h.update(
        crate::codec::to_vec(&(
            &s.validators,
            &s.unbonding,
            &s.delegations,
            s.minted,
            s.burned,
        ))
        .unwrap(),
    );
    if s.v2() {
        // protocol 1 roots are unchanged, so chains made by earlier versions still verify
        h.update(crate::codec::to_vec(&(s.protocol, &s.v2)).unwrap());
    }
    // these protocols hash everything above; the incremental trees are not used, so drop their
    // change lists (otherwise they would grow forever)
    s.accounts.forget_changes();
    s.validators.forget_changes();
    s.delegations.forget_changes();
    s.v2.reward_index.forget_changes();
    s.v2.deleg_index.forget_changes();
    s.v2.signing.forget_changes();
    s.v3.contracts.forget_changes();
    s.v3.code.forget_changes();
    s.v3.storage.forget_changes();
    h.finalize().into()
}

/// Protocol 3: every map that can grow without bound is committed by its incrementally maintained
/// Merkle root (`smt`), so the root costs hashing in proportion to what changed, not to the size of
/// the state. What is hashed in full is bounded by recent blocks: the unbonding queue (entries live
/// UNBOND_BLOCKS), the counters, and the current block's receipts.
fn state_root_v3(s: &State) -> Hash {
    root_v3(&tree_roots(s), &rest_v3(s))
}

/// The roots of a protocol 3 state's trees, tags 1 to 9 in order.
pub(crate) fn tree_roots(s: &State) -> [Hash; 9] {
    [
        s.accounts.root(),
        s.validators.root(),
        s.delegations.root(),
        s.v2.reward_index.root(),
        s.v2.deleg_index.root(),
        s.v2.signing.root(),
        s.v3.contracts.root(),
        s.v3.code.root(),
        s.v3.storage.root(),
    ]
}

/// The protocol 3 state root from the roots of its trees (tags 1 to 9, in order) and `rest_v3`.
pub(crate) fn root_v3(trees: &[Hash; 9], rest: &[u8]) -> Hash {
    let mut m = b"qchain-state-root-v3".to_vec();
    for r in trees {
        m.extend_from_slice(r);
    }
    m.extend_from_slice(rest);
    sha3(&m)
}

/// The part of a protocol 3 or 4 state that is not in its trees, encoded as the state root hashes it.
pub(crate) fn rest_v3(s: &State) -> Vec<u8> {
    let mut b = crate::codec::to_vec(&(
        &s.unbonding,
        s.minted,
        s.burned,
        s.v2.reward_pool,
        s.protocol,
        &s.v3.receipts,
    ))
    .unwrap();
    if s.protocol >= 5 {
        b.extend(crate::codec::to_vec(&s.v5).unwrap()); // one after the other is how a longer tuple is encoded
    }
    b
}
/// The other way round: a state with nothing but that part.
pub(crate) fn rest_from_bytes(b: &[u8]) -> Option<State> {
    type Rest = (Vec<Unbond>, u64, u64, u64, u32, Vec<crate::vm::Receipt>);
    let (r, v5) = match crate::codec::from_slice::<Rest>(b) {
        Ok(r) => (r, None),
        Err(_) => {
            type R4 = (
                Vec<Unbond>,
                u64,
                u64,
                u64,
                u32,
                Vec<crate::vm::Receipt>,
                StateV5,
            );
            let (a, b, c, d, e, f, v5) = crate::codec::from_slice::<R4>(b).ok()?;
            ((a, b, c, d, e, f), Some(v5))
        }
    };
    if (r.4 >= 5) != v5.is_some() {
        return None;
    }
    let mut s = State {
        unbonding: r.0,
        minted: r.1,
        burned: r.2,
        protocol: r.4,
        v5: v5.unwrap_or_default(),
        ..Default::default()
    };
    s.v2.reward_pool = r.3;
    s.v3.receipts = r.5;
    Some(s)
}

pub fn tx_root(txs: &[Tx]) -> Hash {
    let ids: Vec<u8> = txs.iter().flat_map(|t| t.id()).collect();
    sha3(&ids)
}

pub fn votes_root(v: &[Vote]) -> Hash {
    sha3(&crate::codec::to_vec(v).unwrap())
}

/// Stake-weighted leader: unpredictable before the previous block exists, deterministic after.
/// Leader of (height, round). Round 0: a stake-weighted pick seeded by the previous block hash and
/// the height (unpredictable before the previous block exists, deterministic after). Later rounds
/// rotate through the active set from there, so every validator leads once in any n consecutive
/// rounds and f offline validators can waste at most f rounds in a row. (Until v0.13.2 every round was
/// an independent pick: a 4-validator testnet once spent rounds 1-5 of one height on the same
/// offline leader, about 30 s of growing timeouts.)
pub fn pick_proposer(active: &[(Address, u64)], prev: &Hash, height: u64, round: u32) -> Address {
    let total: u64 = active.iter().map(|(_, s)| s).sum();
    if total == 0 {
        return [0; 32];
    }
    let mut m = prev.to_vec();
    m.extend_from_slice(&height.to_le_bytes());
    let seed = sha3(&m);
    let mut r = u64::from_le_bytes(seed[..8].try_into().unwrap()) % total;
    let mut start = 0;
    for (i, (_, s)) in active.iter().enumerate() {
        if r < *s {
            start = i;
            break;
        }
        r -= s;
    }
    active[(start + round as usize % active.len()) % active.len()].0
}

#[derive(Debug)]
pub enum Reject {
    BadSignature,
    WrongChain,
    BadNonce {
        expected: u64,
        got: u64,
    },
    InsufficientFunds,
    Overflow,
    BadHeight,
    BadPrev,
    WrongProposer,
    BadTxRoot,
    BadStateRoot,
    BadLastCommit,
    BadVote,
    NoQuorum {
        have: u64,
        need: u64,
    },
    ZeroAmount,
    NotValidator,
    InsufficientStake,
    Tombstoned,
    NotJailed,
    StillJailed {
        until: u64,
    },
    BadEvidence(&'static str),
    UnknownPubkey,
    SelfDelegation,
    NoDelegation,
    BadCommission,
    /// Block at a checkpointed height differs from the trusted (Bitcoin-anchored) checkpoint.
    CheckpointMismatch,
    /// Block carries more than MAX_BLOCK_TXS transactions.
    TooManyTxs,
    /// Header time is earlier than the parent's.
    BadTime,
    /// Delegation below MIN_DELEGATION.
    DelegationTooSmall,
    /// Transaction kind not available under this chain's protocol.
    NotSupported,
    /// Contract transaction asks for more than vm::MAX_TX_GAS, or a block for more than vm::MAX_BLOCK_GAS.
    GasLimit,
    /// Fee does not pay for the gas asked for (vm::gas_fee).
    FeeTooLow,
    /// Contract code, input or method name over its size limit, or a block over vm::MAX_BLOCK_CONTRACT_BYTES.
    TooLarge,
    /// Method name empty, `init` or `migrate` (only a deploy runs `init`, only an upgrade `migrate`).
    BadMethod,
    /// Upgrade or SetAdmin by someone who is not the contract's admin (or no such contract).
    NotAdmin,
}

/// Slash everything an equivocating validator has bonded (own + delegated + still unbonding),
/// tombstone it, pay the reporter REPORTER_REWARD_PCT and burn the rest.
fn slash_tombstone(t: &mut State, offender: &Address, reporter: &Address) -> Result<(), Reject> {
    // protocol 2: rewards earned before the offence are paid; the bonded coins are what is slashed
    t.settle_all(offender)?;
    t.v2.deleg_index.retain(|(val, _), _| val != offender);
    let v = t.validators.get_mut(offender).unwrap();
    let mut total = std::mem::take(&mut v.stake); // includes everything delegated to it
    v.delegated = 0;
    v.tombstoned = true;
    t.delegations.retain(|(val, _), _| val != offender);
    t.unbonding.retain(|u| {
        if u.from == *offender {
            total += u.amount;
            false
        } else {
            true
        }
    });
    let reward = (total as u128 * REPORTER_REWARD_PCT as u128 / 100) as u64;
    t.credit(*reporter, reward)?;
    t.burned = t
        .burned
        .checked_add(total - reward)
        .ok_or(Reject::Overflow)?;
    Ok(())
}

/// Apply one tx. All-or-nothing: on error the state is untouched.
pub fn apply_tx(
    s: &mut State,
    tx: &Tx,
    chain_id: u32,
    proposer: &Address,
    height: u64,
) -> Result<(), Reject> {
    apply_tx_impl(s, tx, chain_id, proposer, height, true, true)
}

/// Same as `apply_tx` but skips the ML-DSA signature check. ONLY for re-checking mempool entries
/// whose signature this node already verified when it admitted them: re-verifying every pending
/// transaction after every block cost ~0.15 ms each (1.6 s per block at 10,000 pending). Never use
/// it for transactions inside a received block. The pk-to-address binding is still enforced.
pub fn apply_tx_sig_checked(
    s: &mut State,
    tx: &Tx,
    chain_id: u32,
    proposer: &Address,
    height: u64,
) -> Result<(), Reject> {
    apply_tx_impl(s, tx, chain_id, proposer, height, false, true)
}

/// Mempool check: like `apply_tx_sig_checked`, but contract code is not run. A contract
/// transaction is valid or not before it runs (a failing contract still pays its fee), so this
/// decides validity the same way; the resulting state takes the fee and the coins sent but has
/// none of the contract's effects. For deciding what to keep pending only, never for blocks.
pub fn apply_tx_envelope(
    s: &mut State,
    tx: &Tx,
    chain_id: u32,
    proposer: &Address,
    height: u64,
) -> Result<(), Reject> {
    apply_tx_impl(s, tx, chain_id, proposer, height, false, false)
}

/// Which of a block's transactions carry a good signature, checked on several processors at once.
///
/// This decides nothing about a block: only `true` is used, to not check that signature again when the
/// transaction is executed. `false` means "not shown to be good here", and the transaction then goes the
/// ordinary way (`apply_tx`), so what is accepted, and the reason and order of every refusal, are those of
/// checking one after the other. `true` cannot become wrong while the block is executed: the check does not
/// depend on the state except for a public key the chain already has, and an address has only one.
pub(crate) fn good_signatures(s: &State, txs: &[Tx]) -> Vec<bool> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    static CPUS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let cpus = *CPUS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    let threads = cpus.min(8).min(txs.len() / 4);
    if threads < 2 {
        return vec![false; txs.len()];
    }
    // the state is only read here, by this thread
    let known: Vec<Option<Vec<u8>>> = (txs.iter())
        .map(|t| match t.pk {
            Some(_) => None,
            None => s.acct(&t.body.from).pk,
        })
        .collect();
    let good: Vec<AtomicBool> = txs.iter().map(|_| AtomicBool::new(false)).collect();
    let next = AtomicUsize::new(0);
    let work = || {
        while let Some(i) = Some(next.fetch_add(1, Relaxed)).filter(|i| *i < txs.len()) {
            if txs[i].sig_ok_with(known[i].as_deref()) {
                good[i].store(true, Relaxed);
            }
        }
    };
    std::thread::scope(|sc| {
        for _ in 1..threads {
            // if no thread can be started this one does all the work
            let _ = std::thread::Builder::new().spawn_scoped(sc, work);
        }
        work();
    });
    good.into_iter().map(AtomicBool::into_inner).collect()
}

/// What a chain needs from its validators costs nothing: the proof that one of them cheated, and coming back from jail. They are only valid while
/// there is something to punish or to end, so nobody can fill blocks with them.
pub fn free_of_charge(k: &TxKind) -> bool {
    matches!(
        k,
        TxKind::Evidence(_) | TxKind::ProposalEvidence(_) | TxKind::Unjail
    )
}

fn apply_tx_impl(
    s: &mut State,
    tx: &Tx,
    chain_id: u32,
    proposer: &Address,
    height: u64,
    verify_sig: bool,
    exec: bool,
) -> Result<(), Reject> {
    if tx.body.chain_id != chain_id {
        return Err(Reject::WrongChain);
    }
    let from = tx.sender();
    let acct = s.acct(&from);
    if acct.pk.is_none() && tx.pk.is_none() {
        return Err(Reject::UnknownPubkey);
    }
    if verify_sig && !tx.sig_ok_with(acct.pk.as_deref()) {
        return Err(Reject::BadSignature);
    }
    let Some(sender_pk) = tx.resolve_pk(acct.pk.as_deref()).map(|p| p.to_vec()) else {
        return Err(Reject::BadSignature);
    };
    if tx.body.nonce != acct.nonce {
        return Err(Reject::BadNonce {
            expected: acct.nonce,
            got: tx.body.nonce,
        });
    }
    if tx.body.fee < s.rules().min_fee && !free_of_charge(&tx.body.kind) {
        return Err(Reject::FeeTooLow);
    }
    let cost = tx.body.cost().ok_or(Reject::Overflow)?;
    if acct.balance < cost {
        return Err(Reject::InsufficientFunds);
    }
    if matches!(
        tx.body.kind,
        TxKind::Deploy { .. }
            | TxKind::Call { .. }
            | TxKind::Upgrade { .. }
            | TxKind::SetAdmin { .. }
    ) {
        return apply_contract_tx(s, tx, from, sender_pk, cost, proposer, height, exec);
    }

    // Fast path for plain transfers: touches at most three accounts, so mutate in place and undo on
    // error instead of cloning the whole state (the clone made every transaction cost O(accounts):
    // about 9 ms at 10,000 accounts against 0.16 ms for the signature check). Must stay
    // byte-for-byte equivalent to the general path below; `transfer_fast_path_matches_general` checks it.
    if let TxKind::Transfer { to, amount } = &tx.body.kind {
        let saved: Vec<(Address, Option<Account>)> = [from, *proposer, *to]
            .iter()
            .map(|k| (*k, s.accounts.get(k)))
            .collect();
        let r = (|| -> Result<(), Reject> {
            let a = s.accounts.entry(from).or_default();
            a.balance -= cost;
            a.nonce += 1;
            if a.pk.is_none() {
                a.pk = Some(sender_pk.clone());
            }
            s.credit(*proposer, tx.body.fee)?;
            s.credit(*to, *amount)
        })();
        if r.is_err() {
            for (k, v) in saved {
                match v {
                    Some(a) => {
                        s.accounts.insert(k, a);
                    }
                    None => {
                        s.accounts.remove(&k);
                    }
                }
            }
        }
        return r;
    }
    // Staking-type transactions never touch contracts: set the contract state aside so the
    // copy below does not include it.
    let v3 = std::mem::take(&mut s.v3);
    let r = apply_general(s, tx, chain_id, proposer, height, from, sender_pk, cost);
    s.v3 = v3;
    r
}

#[allow(clippy::too_many_arguments)]
fn apply_general(
    s: &mut State,
    tx: &Tx,
    chain_id: u32,
    proposer: &Address,
    height: u64,
    from: Address,
    sender_pk: Vec<u8>,
    cost: u64,
) -> Result<(), Reject> {
    let mut t = s.clone();
    let a = t.accounts.entry(from).or_default();
    a.balance -= cost;
    a.nonce += 1;
    if a.pk.is_none() {
        a.pk = Some(sender_pk.clone());
    }
    t.credit(*proposer, tx.body.fee)?;

    match &tx.body.kind {
        TxKind::Transfer { to, amount } => t.credit(*to, *amount)?,
        TxKind::Stake { amount } => {
            if *amount == 0 {
                return Err(Reject::ZeroAmount);
            }
            let v = t.validators.entry(from).or_insert(ValInfo {
                pk: sender_pk.clone(),
                stake: 0,
                delegated: 0,
                commission_bps: DEFAULT_COMMISSION_BPS,
                pending_commission: None,
                missed: 0,
                jailed: false,
                jail_release: 0,
                tombstoned: false,
            });
            if v.tombstoned {
                return Err(Reject::Tombstoned);
            }
            v.stake = v.stake.checked_add(*amount).ok_or(Reject::Overflow)?;
        }
        TxKind::Unstake { amount } => {
            if *amount == 0 {
                return Err(Reject::ZeroAmount);
            }
            let v = t.validators.get_mut(&from).ok_or(Reject::NotValidator)?;
            if v.stake - v.delegated < *amount {
                return Err(Reject::InsufficientStake); // only your own coins; delegators' are not yours
            }
            v.stake -= amount;
            let own = v.stake - v.delegated;
            t.worth_taking_out(*amount, own)?;
            let release = t.after(height, UNBOND_BLOCKS, t.rules().unbond_ms);
            t.unbonding.push(Unbond {
                owner: from,
                from,
                amount: *amount,
                release,
            });
        }
        TxKind::Delegate { validator, amount } => {
            if *amount == 0 {
                return Err(Reject::ZeroAmount);
            }
            if *validator == from {
                return Err(Reject::SelfDelegation);
            }
            let least = t.rules().min_delegation;
            t.settle(validator, &from)?; // protocol 2: pay what the old amount earned first
            let v = t
                .validators
                .get_mut(validator)
                .ok_or(Reject::NotValidator)?;
            if v.tombstoned {
                return Err(Reject::Tombstoned);
            }
            if *amount < least {
                return Err(Reject::DelegationTooSmall);
            }
            v.stake = v.stake.checked_add(*amount).ok_or(Reject::Overflow)?;
            v.delegated += amount;
            *t.delegations.entry((*validator, from)).or_default() += amount;
            t.settle(validator, &from)?; // protocol 2: start counting the new amount from now
        }
        TxKind::Undelegate { validator, amount } => {
            if *amount == 0 {
                return Err(Reject::ZeroAmount);
            }
            if !t.delegations.contains_key(&(*validator, from)) {
                return Err(Reject::NoDelegation);
            }
            t.settle(validator, &from)?;
            let d = t.delegations.get_mut(&(*validator, from)).unwrap();
            if *d < *amount {
                return Err(Reject::InsufficientStake);
            }
            *d -= amount;
            let left = *d;
            if left == 0 {
                t.delegations.remove(&(*validator, from));
            }
            t.worth_taking_out(*amount, left)?;
            let v = t
                .validators
                .get_mut(validator)
                .ok_or(Reject::NotValidator)?;
            v.stake -= amount;
            v.delegated -= amount;
            let release = t.after(height, UNBOND_BLOCKS, t.rules().unbond_ms);
            t.unbonding.push(Unbond {
                owner: from,
                from: *validator,
                amount: *amount,
                release,
            });
            t.settle(validator, &from)?; // protocol 2: forget a delegation that is gone
        }
        TxKind::ClaimRewards { validator } => {
            if !t.v2() {
                return Err(Reject::NotSupported);
            }
            if !t.delegations.contains_key(&(*validator, from)) {
                return Err(Reject::NoDelegation);
            }
            t.settle(validator, &from)?;
        }
        TxKind::SetCommission { bps } => {
            if *bps > MAX_COMMISSION_BPS {
                return Err(Reject::BadCommission);
            }
            let from_then = t.after(height, COMMISSION_DELAY, t.rules().commission_ms);
            let v = t.validators.get_mut(&from).ok_or(Reject::NotValidator)?;
            if *bps <= v.commission_bps {
                v.commission_bps = *bps; // lowering is always immediate (and cancels a pending raise)
                v.pending_commission = None;
            } else {
                v.pending_commission = Some((*bps, from_then)); // raising waits, delegators can leave
            }
        }
        TxKind::Unjail => {
            let now = t.clock(height);
            let v = t.validators.get_mut(&from).ok_or(Reject::NotValidator)?;
            if v.tombstoned {
                return Err(Reject::Tombstoned);
            }
            if !v.jailed {
                return Err(Reject::NotJailed);
            }
            if now < v.jail_release {
                return Err(Reject::StillJailed {
                    until: v.jail_release,
                });
            }
            v.jailed = false;
            v.missed = 0;
        }
        TxKind::Evidence(e) => {
            if e.hash_a == e.hash_b {
                return Err(Reject::BadEvidence("same value"));
            }
            if !t.punishable(e.height, height) {
                // strictly inside the unbonding period: at exactly UNBOND_BLOCKS the offender's
                // unbonding coins have already been released by begin_block and would escape
                return Err(Reject::BadEvidence("outside evidence window"));
            }
            if e.offender == from {
                // self-report would hand the offender back the reporter reward
                return Err(Reject::BadEvidence("offender cannot report itself"));
            }
            let v = t
                .validators
                .get(&e.offender)
                .ok_or(Reject::BadEvidence("unknown validator"))?;
            if v.tombstoned {
                return Err(Reject::BadEvidence("already slashed"));
            }
            let ba = vote_bytes(chain_id, e.kind, e.height, e.round, e.hash_a);
            let bb = vote_bytes(chain_id, e.kind, e.height, e.round, e.hash_b);
            if !verify(&v.pk, &ba, &e.sig_a, CTX_VOTE) || !verify(&v.pk, &bb, &e.sig_b, CTX_VOTE) {
                return Err(Reject::BadEvidence("signature invalid"));
            }
            slash_tombstone(&mut t, &e.offender, &from)?;
        }
        TxKind::ProposalEvidence(e) => {
            if (e.hash_a, e.pol_a) == (e.hash_b, e.pol_b) {
                return Err(Reject::BadEvidence("same proposal"));
            }
            if !t.punishable(e.height, height) {
                // strictly inside the unbonding period: at exactly UNBOND_BLOCKS the offender's
                // unbonding coins have already been released by begin_block and would escape
                return Err(Reject::BadEvidence("outside evidence window"));
            }
            if e.offender == from {
                // self-report would hand the offender back the reporter reward
                return Err(Reject::BadEvidence("offender cannot report itself"));
            }
            let v = t
                .validators
                .get(&e.offender)
                .ok_or(Reject::BadEvidence("unknown validator"))?;
            if v.tombstoned {
                return Err(Reject::BadEvidence("already slashed"));
            }
            let ba = proposal_bytes(chain_id, e.height, e.round, e.pol_a, e.hash_a);
            let bb = proposal_bytes(chain_id, e.height, e.round, e.pol_b, e.hash_b);
            if !verify(&v.pk, &ba, &e.sig_a, CTX_PROPOSAL)
                || !verify(&v.pk, &bb, &e.sig_b, CTX_PROPOSAL)
            {
                return Err(Reject::BadEvidence("signature invalid"));
            }
            slash_tombstone(&mut t, &e.offender, &from)?;
        }
        TxKind::Deploy { .. }
        | TxKind::Call { .. }
        | TxKind::Upgrade { .. }
        | TxKind::SetAdmin { .. } => unreachable!("handled by apply_contract_tx"),
    }
    *s = t;
    Ok(())
}

/// Gas and bytes a transaction adds to its block's contract budget (vm::MAX_BLOCK_GAS,
/// vm::MAX_BLOCK_CONTRACT_BYTES). Zero for everything that is not a contract transaction.
pub fn contract_load(tx: &Tx) -> (u64, usize) {
    match &tx.body.kind {
        TxKind::Deploy {
            code, input, gas, ..
        }
        | TxKind::Upgrade {
            code, input, gas, ..
        } => (*gas, code.len() + input.len()),
        TxKind::Call {
            method, input, gas, ..
        } => (*gas, method.len() + input.len()),
        _ => (0, 0),
    }
}

/// Protocol 3: Deploy and Call. Err = invalid transaction (not included, state untouched). Ok =
/// included: the fee and the nonce are always taken; whether the contract ran successfully is in
/// the receipt (`state.v3.receipts`). A failed contract keeps nothing but the fee.
#[allow(clippy::too_many_arguments)]
fn apply_contract_tx(
    s: &mut State,
    tx: &Tx,
    from: Address,
    sender_pk: Vec<u8>,
    cost: u64,
    proposer: &Address,
    height: u64,
    exec: bool,
) -> Result<(), Reject> {
    use crate::vm;
    if s.protocol < 3 {
        return Err(Reject::NotSupported);
    }
    let is_admin = |c: &Address| s.v3.contracts.get(c).is_some_and(|i| i.admin == Some(from));
    let (gas, amount) = match &tx.body.kind {
        TxKind::Deploy {
            code, input, gas, ..
        } => {
            if code.len() > vm::MAX_CODE_BYTES || input.len() > vm::MAX_INPUT_BYTES {
                return Err(Reject::TooLarge);
            }
            (*gas, 0)
        }
        TxKind::Upgrade {
            contract,
            code,
            input,
            gas,
        } => {
            if code.len() > vm::MAX_CODE_BYTES || input.len() > vm::MAX_INPUT_BYTES {
                return Err(Reject::TooLarge);
            }
            if !is_admin(contract) {
                return Err(Reject::NotAdmin);
            }
            (*gas, 0)
        }
        TxKind::SetAdmin { contract, .. } => {
            if !is_admin(contract) {
                return Err(Reject::NotAdmin);
            }
            (0, 0)
        }
        TxKind::Call {
            method,
            input,
            gas,
            amount,
            ..
        } => {
            if method.len() > vm::MAX_METHOD_BYTES || input.len() > vm::MAX_INPUT_BYTES {
                return Err(Reject::TooLarge);
            }
            if !vm::callable(method) {
                return Err(Reject::BadMethod);
            }
            (*gas, *amount)
        }
        _ => unreachable!(),
    };
    if gas > vm::MAX_TX_GAS {
        return Err(Reject::GasLimit);
    }
    if tx.body.fee < s.rules().gas_fee(gas) {
        return Err(Reject::FeeTooLow);
    }
    // the proposer's credit is the only step below that could fail: check it before changing anything
    if from != *proposer {
        s.acct(proposer)
            .balance
            .checked_add(tx.body.fee)
            .ok_or(Reject::Overflow)?;
    }
    let nonce = tx.body.nonce;
    let a = s.accounts.entry(from).or_default();
    a.balance -= cost;
    a.nonce += 1;
    if a.pk.is_none() {
        a.pk = Some(sender_pk);
    }
    s.credit(*proposer, tx.body.fee)?;
    if let TxKind::SetAdmin { contract, admin } = &tx.body.kind {
        // no code runs (and no receipt); applies in mempool checks too, since it decides who may
        // upgrade next
        s.v3.contracts.get_mut(contract).unwrap().admin = *admin;
        return Ok(());
    }
    if !exec {
        return Ok(());
    }

    let mut world = crate::vm::World::new(
        std::mem::take(&mut s.accounts),
        std::mem::take(&mut s.v3.contracts),
        std::mem::take(&mut s.v3.code),
        std::mem::take(&mut s.v3.storage),
        vm::At::new(s, height),
        from,
        false,
    );
    // for a deploy: (address, code hash, whether the code is new)
    let mut created: Option<(Address, Hash, bool)> = None;
    // for an upgrade: (contract, code hash before, whether the new code is new, upgraded_at before)
    let mut upgraded: Option<(Address, Hash, Hash, bool, u64)> = None;
    let (mut w, mut frame) = match &tx.body.kind {
        TxKind::Deploy {
            code,
            input,
            gas,
            admin,
        } => {
            let addr = vm::contract_address(&from, nonce);
            let code_hash = sha3(code);
            let upfront = vm::GAS_DEPLOY_BASE + code.len() as u64 * vm::GAS_DEPLOY_BYTE;
            if world.contracts.contains_key(&addr) {
                let f = vm::Frame {
                    ok: false,
                    gas_used: upfront.min(*gas),
                    ret: vec![],
                    error: "address in use".into(), // needs a SHA3 collision
                };
                (world, f)
            } else {
                // the contract exists while its `init` runs (so `init` can call others; nobody
                // can call it back, it is on the call stack) and is removed again if `init` fails
                let new_code = !world.code.contains_key(&code_hash);
                if new_code {
                    world
                        .code
                        .insert(code_hash, std::sync::Arc::new(code.clone()));
                }
                world.contracts.insert(
                    addr,
                    vm::ContractInfo {
                        code_hash,
                        deployer: from,
                        height,
                        admin: *admin,
                        upgraded_at: 0,
                    },
                );
                world
                    .storage
                    .put_back(addr, Default::default(), std::iter::empty());
                created = Some((addr, code_hash, new_code));
                vm::run_entry(
                    world,
                    addr,
                    from,
                    0,
                    None,
                    input.clone(),
                    *gas,
                    upfront,
                    vm::Entry::Init,
                )
            }
        }
        TxKind::Call {
            contract,
            method,
            input,
            gas,
            ..
        } => vm::run(
            world,
            *contract,
            from,
            amount,
            None,
            input.clone(),
            *gas,
            Some(method),
        ),
        TxKind::Upgrade {
            contract,
            code,
            input,
            gas,
        } => {
            // swap the code in, run the new code's `migrate` (if any); put the old code back if
            // anything fails
            let new_hash = sha3(code);
            let new_code = !world.code.contains_key(&new_hash);
            if new_code {
                world
                    .code
                    .insert(new_hash, std::sync::Arc::new(code.clone()));
            }
            let info = world.contracts.get_mut(contract).unwrap();
            upgraded = Some((
                *contract,
                info.code_hash,
                new_hash,
                new_code,
                info.upgraded_at,
            ));
            info.code_hash = new_hash;
            info.upgraded_at = height;
            let upfront = vm::GAS_DEPLOY_BASE + code.len() as u64 * vm::GAS_DEPLOY_BYTE;
            vm::run_entry(
                world,
                *contract,
                from,
                0,
                None,
                input.clone(),
                *gas,
                upfront,
                vm::Entry::Migrate,
            )
        }
        _ => unreachable!(),
    };
    // apply the coin movements and what is kept or given back for storage; one that cannot be applied (needs a balance above u64, or
    // the sender has too little for the deposit) undoes all
    if frame.ok {
        let mut new = vec![];
        let (mut moves, held) = w.deposits();
        for (a, d) in w.deltas() {
            *moves.entry(*a).or_default() += d;
        }
        let mut why = "balance overflow";
        for (a, d) in &moves {
            let b = w.accounts.get(a).map(|x| x.balance).unwrap_or(0) as i128 + d;
            if !(0..=u64::MAX as i128).contains(&b) {
                if b < 0 {
                    why = NO_DEPOSIT; // a contract cannot spend more than it has, so this is the sender
                }
                new.clear();
                frame.ok = false;
                break;
            }
            new.push((*a, b as u64));
        }
        if frame.ok {
            for (a, b) in new {
                w.accounts.entry(a).or_default().balance = b;
            }
            s.v5.deposits = (s.v5.deposits as i128 + held) as u64;
        } else {
            w.rollback_all();
            frame = vm::Frame {
                ok: false,
                gas_used: frame.gas_used,
                ret: vec![],
                error: why.into(),
            };
        }
    }
    if !frame.ok
        && let Some((addr, code_hash, new_code)) = created
    {
        w.contracts.remove(&addr);
        w.storage.take(&addr);
        if new_code {
            w.code.remove(&code_hash);
        }
    }
    if !frame.ok
        && let Some((addr, old_hash, new_hash, new_code, old_at)) = upgraded
    {
        let info = w.contracts.get_mut(&addr).unwrap();
        info.code_hash = old_hash;
        info.upgraded_at = old_at;
        if new_code {
            w.code.remove(&new_hash);
        }
    }
    if frame.ok {
        let id = tx.id();
        let note = |(from, to, amount)| Sent {
            tx: id,
            from,
            to,
            amount,
        };
        s.v3.sent.0.extend(w.sent().into_iter().map(note));
    }
    let events = if frame.ok { w.take_events() } else { vec![] };
    let (accounts, contracts, code, storage) = w.into_parts();
    s.accounts = accounts;
    s.v3.contracts = contracts;
    s.v3.code = code;
    s.v3.storage = storage;
    if !frame.ok && amount > 0 {
        s.credit(from, amount)?; // give back the coins sent with a failed call
    }
    s.v3.receipts.push(vm::Receipt {
        tx: tx.id(),
        ok: frame.ok,
        gas_used: frame.gas_used,
        ret: frame.ret,
        events,
        error: frame.error,
        contract: created
            .map(|c| c.0)
            .or(upgraded.map(|u| u.0))
            .filter(|_| frame.ok),
    });
    Ok(())
}

/// Run a contract method read-only against `s` (nothing is changed; it may call other contracts,
/// read-only too). For APIs and tools; the result is not part of consensus. `height` is what the
/// contracts see as the block height. Copying the maps is O(1) (they share structure).
pub fn view_call(
    s: &State,
    contract: &Address,
    method: &str,
    input: Vec<u8>,
    caller: Address,
    height: u64,
) -> Result<crate::vm::Frame, &'static str> {
    ViewSnapshot::of(s, height).call(contract, method, input, caller)
}

/// What a read-only contract call needs from the state. Taking one is O(1) (the maps share
/// structure with the live state), so a node can answer views on another thread while consensus
/// goes on; the answer is for the height the snapshot was taken at.
#[derive(Clone)]
pub struct ViewSnapshot {
    pub protocol: u32,
    at: crate::vm::At,
    accounts: Accounts,
    contracts: crate::vm::Contracts,
    code: crate::vm::Code,
    storage: crate::storage::StorageMap,
}

impl ViewSnapshot {
    pub fn of(s: &State, height: u64) -> ViewSnapshot {
        ViewSnapshot {
            protocol: s.protocol,
            at: crate::vm::At::new(s, height),
            accounts: s.accounts.clone(),
            contracts: s.v3.contracts.clone(),
            code: s.v3.code.clone(),
            storage: s.v3.storage.clone(),
        }
    }

    pub fn height(&self) -> u64 {
        self.at.height
    }
    pub fn contract(&self, a: &Address) -> Option<crate::vm::ContractInfo> {
        self.contracts.get(a).cloned()
    }
    /// Bytes of a contract's code: what every call pays for, whatever it does.
    pub fn code_bytes(&self, code_hash: &Hash) -> usize {
        self.code.get(code_hash).map_or(0, |c| c.len())
    }

    /// Run `method` read-only with VIEW_GAS (nothing it does is kept).
    pub fn call(
        self,
        contract: &Address,
        method: &str,
        input: Vec<u8>,
        caller: Address,
    ) -> Result<crate::vm::Frame, &'static str> {
        self.call_with(contract, method, input, caller, crate::vm::VIEW_GAS)
    }

    /// What would happen if `caller` sent this call now, with `amount` units along: whether it works, why not, and how much gas it uses. Also the
    /// deposit it takes from the caller for what it stores (below zero: gives back). Nothing is kept, nothing is paid and nobody signs. No promise: the call is executed later, on what the chain is then.
    pub fn trial(
        self,
        contract: &Address,
        method: &str,
        input: Vec<u8>,
        caller: Address,
        amount: u64,
    ) -> Result<(crate::vm::Frame, i128), &'static str> {
        let has = self.accounts.get(&caller).map_or(0, |a| a.balance);
        if has < amount {
            return Err("the caller has fewer coins than the call sends");
        }
        let gas = crate::vm::TRIAL_GAS;
        let (w, mut f) = self.run(contract, method, input, caller, gas, Some(amount))?;
        let of_caller = |m: &BTreeMap<Address, i128>| m.get(&caller).copied().unwrap_or(0);
        let back = of_caller(&w.deposits().0);
        if f.ok && has as i128 - amount as i128 + of_caller(w.deltas()) + back < 0 {
            f = crate::vm::Frame {
                ok: false,
                ret: vec![],
                error: NO_DEPOSIT.into(),
                ..f
            };
        }
        Ok((f, -back))
    }

    /// `call` with an amount of gas of the node's choice.
    pub fn call_with(
        self,
        contract: &Address,
        method: &str,
        input: Vec<u8>,
        caller: Address,
        gas: u64,
    ) -> Result<crate::vm::Frame, &'static str> {
        Ok(self.run(contract, method, input, caller, gas, None)?.1)
    }

    /// `sends`: the units that go along with a call that may change things; None: a view, which may not.
    fn run(
        self,
        contract: &Address,
        method: &str,
        input: Vec<u8>,
        caller: Address,
        gas: u64,
        sends: Option<u64>,
    ) -> Result<(Box<crate::vm::World>, crate::vm::Frame), &'static str> {
        use crate::vm;
        if self.protocol < 3 {
            return Err("this chain has no contracts (protocol 3 needed)");
        }
        if !self.contracts.contains_key(contract) {
            return Err("no contract at this address");
        }
        if !vm::callable(method) || method.len() > vm::MAX_METHOD_BYTES {
            return Err("bad method name");
        }
        if input.len() > vm::MAX_INPUT_BYTES {
            return Err("input too long");
        }
        let mut at = self.at;
        at.height += sends.is_some() as u64; // a transaction gets into the next block at the earliest
        let world = vm::World::new(
            self.accounts,
            self.contracts,
            self.code,
            self.storage,
            at,
            caller,
            sends.is_none(),
        );
        let value = sends.unwrap_or(0);
        Ok(vm::run(
            world,
            *contract,
            caller,
            value,
            None,
            input,
            gas,
            Some(method),
        ))
    }
}

/// Protocol 2 downtime penalty: DOWNTIME_SLASH_BPS of own stake and of every delegation, then
/// jail. Returns the coins burned. Delegations must be settled first.
fn downtime_slash(s: &mut State, a: &Address, height: u64) -> u64 {
    let release = s.after(height, JAIL_BLOCKS, s.rules().jail_ms);
    let v = s.validators.get_mut(a).unwrap();
    let mut cut = ((v.stake - v.delegated) as u128 * DOWNTIME_SLASH_BPS as u128 / 10_000) as u64;
    let mut dcut = 0;
    s.delegations
        .update_range((*a, [0u8; 32])..=(*a, [255u8; 32]), |_, d| {
            let c = (*d as u128 * DOWNTIME_SLASH_BPS as u128 / 10_000) as u64;
            *d -= c;
            dcut += c;
        });
    v.delegated -= dcut;
    cut += dcut;
    v.stake -= cut;
    v.jailed = true;
    v.jail_release = release;
    v.missed = 0;
    cut
}

/// Block-level state transition that runs before the txs.
#[doc(hidden)] // pub only for the fuzz targets in fuzz/
pub fn begin_block(
    s: &mut State,
    height: u64,
    last_commit: &[Vote],
    voters: &[(Address, u64)],
    proposer: &Address,
    time: u64,
) -> Result<(), Reject> {
    let r = s.rules();
    // 0. receipts are per block
    s.v3.receipts.clear();
    s.v3.sent.0.clear();
    // 0b. protocol 5: whose turn it was, from the validators as they were before this block; and what time it is. The reward
    // is for the time between the two blocks before this one: this block's own time is its leader's to choose.
    let mut reward = r.block_reward;
    if s.protocol >= 5 {
        s.v5.turns = crate::turns::next(&s.active_set(), &s.v5.turns).0;
        reward = s.v5.gap * r.reward_per_ms;
        // after the genesis there is no time to count from
        let since = match s.v5.time {
            0 => 0,
            before => time.saturating_sub(before),
        };
        s.v5.gap = since.min(r.max_paid_ms);
        s.v5.time = time;
        let marks = &mut s.v5.marks;
        if marks.last().is_none_or(|m| time >= m.1 + MARK_MS) {
            marks.push((height, time));
        }
        // the first is needed until the second is as old as anything that can be punished
        while marks.len() > 1 && marks[1].1 + r.unbond_ms <= time {
            marks.remove(0);
        }
    }
    let now = s.clock(height);
    // 1. release matured unbonding
    let mut matured = vec![];
    s.unbonding.retain(|u| {
        if u.release <= now {
            matured.push((u.owner, u.amount));
            false
        } else {
            true
        }
    });
    for (o, a) in matured {
        s.credit(o, a)?;
    }
    // 1b. announced commission increases that have come due
    // (only the validators that change are touched, so the state root tracks just those)
    let due: Vec<Address> = s
        .validators
        .iter()
        .filter(|(_, v)| v.pending_commission.is_some_and(|(_, at)| at <= now))
        .map(|(a, _)| *a)
        .collect();
    for a in due {
        let v = s.validators.get_mut(&a).unwrap();
        v.commission_bps = v.pending_commission.unwrap().0;
        v.pending_commission = None;
    }
    // 2. downtime: who failed to sign the previous block?
    if height > 1 && s.v2() {
        // protocol 2: count against the validators that were asked to sign it (`voters`, the set
        // before the previous block), over a window, so a few proposers leaving signatures out
        // cannot jail anyone
        let signed: BTreeSet<Address> = last_commit.iter().map(|v| v.validator).collect();
        let mut burn = 0;
        for (a, _) in voters {
            let Some(v) = s.validators.get(a) else {
                continue;
            };
            if v.jailed || v.tombstoned {
                continue;
            }
            let w = s.v2.signing.entry(*a).or_default();
            w.record(!signed.contains(a));
            if w.missed() > DOWNTIME_MAX_MISSED {
                s.v2.signing.remove(a);
                s.settle_all(a)?;
                burn += downtime_slash(s, a, height);
            }
        }
        s.burned = s.burned.checked_add(burn).ok_or(Reject::Overflow)?;
    } else if height > 1 {
        let signed: BTreeSet<Address> = last_commit.iter().map(|v| v.validator).collect();
        let active: BTreeSet<Address> = s.active_set().into_iter().map(|(a, _)| a).collect();
        let mut burn = 0;
        for (a, v) in s.validators.iter_mut().filter(|(a, _)| active.contains(*a)) {
            if signed.contains(a) {
                v.missed = 0;
            } else {
                v.missed += 1;
                if v.missed >= JAIL_AFTER_MISSED {
                    // 1% of own stake AND of every delegation
                    let mut cut = ((v.stake - v.delegated) as u128 * DOWNTIME_SLASH_BPS as u128
                        / 10_000) as u64;
                    let mut dcut = 0;
                    s.delegations
                        .update_range((*a, [0u8; 32])..=(*a, [255u8; 32]), |_, d| {
                            let c = (*d as u128 * DOWNTIME_SLASH_BPS as u128 / 10_000) as u64;
                            *d -= c;
                            dcut += c;
                        });
                    v.delegated -= dcut;
                    cut += dcut;
                    v.stake -= cut;
                    burn += cut;
                    v.jailed = true;
                    v.jail_release = height + JAIL_BLOCKS;
                    v.missed = 0;
                }
            }
        }
        s.burned = s.burned.checked_add(burn).ok_or(Reject::Overflow)?;
    }
    // 3. block reward
    // delegators' share of the reward = their share of the proposer's stake, minus its commission
    let (vstake, deleg, comm) = s
        .validators
        .get(proposer)
        .map(|v| (v.stake, v.delegated, v.commission_bps))
        .unwrap_or((0, 0, 0));
    let mut paid = 0u64;
    if s.v2() && deleg > 0 && vstake > 0 {
        // protocol 2: O(1) per block: raise the validator's reward index; each delegation is paid
        // when it changes or claims (`settle`)
        let pool = (reward as u128 * deleg as u128 / vstake as u128) as u64;
        let net = pool - (pool as u128 * comm as u128 / 10_000) as u64;
        let idx = s.v2.reward_index.entry(*proposer).or_default();
        *idx = idx
            .checked_add(((net as u128) << REWARD_SCALE_BITS) / deleg as u128)
            .ok_or(Reject::Overflow)?;
        s.v2.reward_pool = s.v2.reward_pool.checked_add(net).ok_or(Reject::Overflow)?;
        paid = net;
    } else if deleg > 0 && vstake > 0 {
        let pool = (reward as u128 * deleg as u128 / vstake as u128) as u64;
        let net = pool - (pool as u128 * comm as u128 / 10_000) as u64;
        let dl: Vec<(Address, u64)> = s
            .delegations
            .range((*proposer, [0u8; 32])..=(*proposer, [255u8; 32]))
            .map(|((_, d), a)| (*d, *a))
            .collect();
        for (d, a) in dl {
            let share = (net as u128 * a as u128 / deleg as u128) as u64;
            s.credit(d, share)?;
            paid += share;
        }
    }
    s.credit(*proposer, reward - paid)?; // validator: its own share + commission + rounding dust
    s.minted = s.minted.checked_add(reward).ok_or(Reject::Overflow)?;
    Ok(())
}

pub struct Chain {
    pub chain_id: u32,
    /// Trusted height -> block hash (anchored on Bitcoin). History conflicting with these is refused.
    pub checkpoints: std::collections::BTreeMap<u64, Hash>,
    /// Genesis and the newest blocks in memory; older ones read back from disk (`blocklog.rs`).
    pub blocks: crate::blocklog::BlockLog,
    pub state: State,
    /// Active set BEFORE the tip block was applied: the voters that certified the tip.
    /// The tip's certificate is carried by the next block's `last_commit`, so older blocks drop their own copy.
    pub prev_active: Vec<(Address, u64)>,
}

impl Chain {
    /// Chain under protocol 1 (the rules of every chain made up to v0.16).
    pub fn from_genesis(g: &Genesis) -> Chain {
        Chain::from_genesis_protocol(g, 1)
    }

    pub fn from_genesis_protocol(g: &Genesis, protocol: u32) -> Chain {
        if let Some(why) = g.problem() {
            panic!("{why}");
        }
        let mut state = State {
            protocol,
            ..State::default()
        };
        for (a, amt) in &g.alloc {
            state.accounts.insert(
                *a,
                Account {
                    balance: *amt,
                    nonce: 0,
                    pk: None,
                },
            );
        }
        for (pk, stake) in &g.validators {
            state.validators.insert(
                address_of(pk),
                ValInfo {
                    pk: pk.clone(),
                    stake: *stake,
                    delegated: 0,
                    commission_bps: DEFAULT_COMMISSION_BPS,
                    pending_commission: None,
                    missed: 0,
                    jailed: false,
                    jail_release: 0,
                    tombstoned: false,
                },
            );
        }
        let header = Header {
            chain_id: g.chain_id,
            height: 0,
            round: 0,
            prev: [0; 32],
            tx_root: tx_root(&[]),
            last_commit_root: votes_root(&[]),
            state_root: state_root(&state),
            proposer: [0; 32],
            time: 0,
        };
        let prev_active = state.active_set();
        Chain {
            chain_id: g.chain_id,
            checkpoints: Default::default(),
            blocks: crate::blocklog::BlockLog::new(Block {
                header,
                txs: vec![],
                last_commit: vec![],
                votes: vec![],
            }),
            state,
            prev_active,
        }
    }

    pub fn tip(&self) -> &Block {
        self.blocks.last()
    }
    pub fn height(&self) -> u64 {
        self.tip().header.height
    }

    /// Leader for the NEXT height (height must be tip+1).
    pub fn proposer_for(&self, height: u64, round: u32) -> Address {
        let first = (self.state).first_leader(&self.tip().header.hash(), height);
        crate::turns::after(&self.state.active_set(), &first, round)
    }

    /// Does this vote set carry > 2/3 of active stake?
    pub fn has_quorum(&self, voters: impl Iterator<Item = Address>) -> bool {
        let vs: BTreeSet<Address> = voters.collect();
        let power: u64 = self
            .state
            .active_set()
            .iter()
            .filter(|(a, _)| vs.contains(a))
            .map(|(_, s)| s)
            .sum();
        (power as u128) * 3 > (self.state.total_power() as u128) * 2
    }

    /// The block a leader proposes. `time` is its clock; the header never says less than the block before, which would make the
    /// proposal invalid: clocks differ by seconds, and the leader before may have had the one that is ahead.
    pub fn propose(
        &self,
        proposer: Address,
        round: u32,
        mempool: &[Tx],
        last_commit: Vec<Vote>,
        time: u64,
    ) -> (Block, Vec<(Hash, Reject)>) {
        let height = self.height() + 1;
        let time = time.max(self.tip().header.time);
        let mut s = self.state.clone();
        let last_commit: Vec<Vote> = last_commit
            .into_iter()
            .filter(|v| self.prev_active.iter().any(|(a, _)| *a == v.validator))
            .collect();
        begin_block(
            &mut s,
            height,
            &last_commit,
            &self.prev_active,
            &proposer,
            time,
        )
        .expect("begin_block");
        let mut txs = vec![];
        let mut dropped = vec![];
        // contract budget of this block; a sender whose transaction does not fit waits for the
        // next block with everything after it (keeps its nonces in order)
        let (mut gas, mut bytes) = (0u64, 0usize);
        let mut held: BTreeSet<Address> = BTreeSet::new();
        for tx in mempool {
            if held.contains(&tx.sender()) {
                continue;
            }
            let (g, b) = contract_load(tx);
            let fits_alone = g <= crate::vm::MAX_TX_GAS
                && b <= crate::vm::MAX_CODE_BYTES + crate::vm::MAX_INPUT_BYTES;
            if fits_alone
                && (gas + g > crate::vm::MAX_BLOCK_GAS
                    || bytes + b > crate::vm::MAX_BLOCK_CONTRACT_BYTES)
            {
                held.insert(tx.sender());
                continue;
            }
            match apply_tx(&mut s, tx, self.chain_id, &proposer, height) {
                Ok(()) => {
                    gas += g;
                    bytes += b;
                    txs.push(tx.clone())
                }
                Err(e) => dropped.push((tx.id(), e)),
            }
        }
        let header = Header {
            chain_id: self.chain_id,
            height,
            round,
            prev: self.tip().header.hash(),
            tx_root: tx_root(&txs),
            last_commit_root: votes_root(&last_commit),
            state_root: state_root(&s),
            proposer,
            time,
        };
        (
            Block {
                header,
                txs,
                last_commit,
                votes: vec![],
            },
            dropped,
        )
    }

    /// Everything except this block's finality votes (what a validator checks before voting).
    pub fn validate_proposal(&self, b: &Block) -> Result<State, Reject> {
        let h = &b.header;
        if h.chain_id != self.chain_id {
            return Err(Reject::WrongChain);
        }
        if h.height != self.height() + 1 {
            return Err(Reject::BadHeight);
        }
        if self
            .checkpoints
            .get(&h.height)
            .is_some_and(|cp| *cp != h.hash())
        {
            return Err(Reject::CheckpointMismatch);
        }
        if h.prev != self.tip().header.hash() {
            return Err(Reject::BadPrev);
        }
        if h.proposer != self.proposer_for(h.height, h.round) {
            return Err(Reject::WrongProposer);
        }
        if b.txs.len() > MAX_BLOCK_TXS {
            return Err(Reject::TooManyTxs);
        }
        let (gas, bytes) = b
            .txs
            .iter()
            .map(contract_load)
            .fold((0u64, 0usize), |a, l| {
                (a.0.saturating_add(l.0), a.1.saturating_add(l.1))
            });
        if gas > crate::vm::MAX_BLOCK_GAS {
            return Err(Reject::GasLimit);
        }
        if bytes > crate::vm::MAX_BLOCK_CONTRACT_BYTES {
            return Err(Reject::TooLarge);
        }
        if h.time < self.tip().header.time {
            return Err(Reject::BadTime);
        }
        if h.tx_root != tx_root(&b.txs) {
            return Err(Reject::BadTxRoot);
        }
        if h.last_commit_root != votes_root(&b.last_commit) {
            return Err(Reject::BadLastCommit);
        }
        // last_commit must be genuine votes for the tip, from distinct registered validators
        if h.height == 1 && !b.last_commit.is_empty() {
            return Err(Reject::BadLastCommit);
        }
        // ...and it IS the finality certificate of the tip: voters of the previous active set, > 2/3 of its power.
        let tip = self.tip().header.hash();
        let tip_height = self.tip().header.height;
        let mut seen = BTreeSet::new();
        // a certificate is the precommits of ONE round
        let cert_round = b.last_commit.first().map(|v| v.round);
        for v in &b.last_commit {
            let ok = Some(v.round) == cert_round
                && seen.insert(v.validator)
                && self.prev_active.iter().any(|(a, _)| *a == v.validator)
                && self.state.validators.get(&v.validator).is_some_and(|vi| {
                    verify(
                        &vi.pk,
                        &vote_bytes(
                            self.chain_id,
                            VoteKind::Precommit,
                            tip_height,
                            v.round,
                            Some(tip),
                        ),
                        &v.sig,
                        CTX_VOTE,
                    )
                });
            if !ok {
                return Err(Reject::BadLastCommit);
            }
        }
        if h.height > 1 {
            let total: u64 = self.prev_active.iter().map(|(_, s)| s).sum();
            let have: u64 = self
                .prev_active
                .iter()
                .filter(|(a, _)| seen.contains(a))
                .map(|(_, s)| s)
                .sum();
            if (have as u128) * 3 <= (total as u128) * 2 {
                return Err(Reject::BadLastCommit);
            }
        }
        let mut s = self.state.clone();
        begin_block(
            &mut s,
            h.height,
            &b.last_commit,
            &self.prev_active,
            &h.proposer,
            h.time,
        )?;
        let good = good_signatures(&s, &b.txs);
        for (tx, good) in b.txs.iter().zip(good) {
            apply_tx_impl(
                &mut s,
                tx,
                self.chain_id,
                &h.proposer,
                h.height,
                !good,
                true,
            )?;
        }
        if state_root(&s) != h.state_root {
            return Err(Reject::BadStateRoot);
        }
        Ok(s)
    }

    /// Finality certificate: distinct ACTIVE validators, valid ML-DSA votes, > 2/3 of stake.
    pub fn check_votes(&self, b: &Block) -> Result<(), Reject> {
        let hh = b.header.hash();
        let mut seen = BTreeSet::new();
        let cert_round = b.votes.first().map(|v| v.round);
        let active: BTreeSet<Address> = self
            .state
            .active_set()
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        for v in &b.votes {
            let vi = self
                .state
                .validators
                .get(&v.validator)
                .filter(|_| active.contains(&v.validator))
                .ok_or(Reject::BadVote)?;
            let msg = vote_bytes(
                self.chain_id,
                VoteKind::Precommit,
                b.header.height,
                v.round,
                Some(hh),
            );
            if Some(v.round) != cert_round
                || !seen.insert(v.validator)
                || !verify(&vi.pk, &msg, &v.sig, CTX_VOTE)
            {
                return Err(Reject::BadVote);
            }
        }
        if !self.has_quorum(seen.iter().copied()) {
            let have = self
                .state
                .active_set()
                .iter()
                .filter(|(a, _)| seen.contains(a))
                .map(|(_, s)| s)
                .sum();
            return Err(Reject::NoQuorum {
                have,
                need: (self.state.total_power() as u128 * 2 / 3 + 1) as u64,
            });
        }
        Ok(())
    }

    pub fn validate(&self, b: &Block) -> Result<State, Reject> {
        self.check_votes(b)?;
        self.validate_proposal(b)
    }

    pub fn commit(&mut self, b: Block) -> Result<(), Reject> {
        let s = self.validate(&b)?;
        self.install(b, s)
    }

    /// Commit a block whose body this node already executed with `validate_proposal` against the
    /// CURRENT tip, producing `post`. Re-checks everything that binds the block to that execution
    /// (height, parent, tx root, last-commit root) plus the finality certificate, but skips
    /// re-executing every transaction and re-hashing the whole state (about 120 ms per block at
    /// 10,000 accounts). The caller must only pass a `post` produced from this exact tip.
    pub fn commit_validated(&mut self, b: Block, post: State) -> Result<(), Reject> {
        let h = &b.header;
        if h.chain_id != self.chain_id {
            return Err(Reject::WrongChain);
        }
        if h.height != self.height() + 1 {
            return Err(Reject::BadHeight);
        }
        if h.prev != self.tip().header.hash() {
            return Err(Reject::BadPrev);
        }
        if h.tx_root != tx_root(&b.txs) {
            return Err(Reject::BadTxRoot);
        }
        if h.last_commit_root != votes_root(&b.last_commit) {
            return Err(Reject::BadLastCommit);
        }
        self.check_votes(&b)?;
        self.install(b, post)
    }

    fn install(&mut self, b: Block, s: State) -> Result<(), Reject> {
        let pre = self.state.active_set();
        self.state = s;
        self.blocks.push(b);
        self.prev_active = pre;
        // the previous tip's certificate now lives in this block's last_commit: drop the duplicate
        let n = self.blocks.len();
        if n >= 3 {
            self.blocks.drop_votes(n - 2);
        }
        Ok(())
    }

    /// One block with its certificate restored.
    pub fn block_full(&self, h: usize) -> Option<Block> {
        let mut b = self.blocks.get(h)?;
        if h >= 1
            && let Some(next) = self.blocks.get(h + 1)
        {
            b.votes = next.last_commit.clone();
        }
        Some(b)
    }

    /// Blocks with certificates restored (block i's votes = block i+1's last_commit).
    pub fn full_blocks(&self) -> Vec<Block> {
        let mut v = self.blocks.range(0, self.blocks.len());
        for i in 1..v.len().saturating_sub(1) {
            v[i].votes = v[i + 1].last_commit.clone();
        }
        v
    }

    /// Re-verify the entire chain from genesis (what a fresh node does on sync).
    pub fn replay_verify(&self, g: &Genesis) -> Result<(), (u64, Reject)> {
        let mut c = Chain::from_genesis_protocol(g, self.state.protocol);
        for b in &self.full_blocks()[1..] {
            c.commit(b.clone()).map_err(|e| (b.header.height, e))?;
        }
        Ok(())
    }
}
