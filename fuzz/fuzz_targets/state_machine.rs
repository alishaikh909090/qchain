//! The state transition under random sequences of transactions and blocks from 8 accounts (4 of
//! them genesis validators). Signatures are skipped (`apply_tx_sig_checked`): the target is the
//! accounting, not ML-DSA. After every step:
//!   - a refused transaction or block leaves the state byte-for-byte unchanged;
//!   - supply == genesis supply + minted - burned (no coin created or lost);
//!   - each validator's `delegated` equals the sum of its delegations and never exceeds its stake;
//!   - no zero-amount delegation or unbonding entry is left behind.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::chain::{
    Chain, Evidence, Genesis, State, Tx, TxBody, TxKind, Vote, apply_tx_sig_checked, begin_block, state_root,
};
use qchain::codec::to_vec;
use qchain::consensus::VoteKind;
use qchain::crypto::{Keypair, SCHEME_MLDSA65};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const CID: u32 = 77;
const N: usize = 8;

struct Fixture {
    keys: Vec<Keypair>,
    state: State,
    supply: u64,
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let keys: Vec<Keypair> = (0..N as u8).map(|i| Keypair::from_seed(&[i + 1; 32])).collect();
        let g = Genesis {
            chain_id: CID,
            validators: keys[..4].iter().map(|k| (k.pk.clone(), 100_000)).collect(),
            alloc: keys.iter().map(|k| (k.address(), 1_000_000)).collect(),
        };
        let state = Chain::from_genesis(&g).state;
        let supply = state.supply();
        Fixture { keys, state, supply }
    })
}

struct R<'a>(&'a [u8]);
impl R<'_> {
    fn u8(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }
    /// amounts: mostly small and near the interesting thresholds, sometimes any u64
    fn amount(&mut self) -> Option<u64> {
        let t = self.u8()?;
        let mut v = 0u64;
        let n = match t % 4 {
            0 => 1,
            1 | 2 => 3,
            _ => 8,
        };
        for _ in 0..n {
            v = v << 8 | self.u8()? as u64;
        }
        Some(if t % 4 == 1 { v % 200_000 } else { v })
    }
}

fn check(s: &State, genesis_supply: u64) {
    // the incrementally maintained state root equals one computed from scratch (decoding rebuilds
    // every Merkle tree from its map); matters for protocol 3, holds trivially before
    let fresh: State = qchain::codec::from_slice(&to_vec(s).unwrap()).unwrap();
    assert_eq!(state_root(&fresh), state_root(s), "incremental state root");
    assert_eq!(
        s.supply() as u128 + s.burned as u128,
        genesis_supply as u128 + s.minted as u128,
        "supply != genesis + minted - burned"
    );
    let mut sums: BTreeMap<_, u64> = BTreeMap::new();
    for ((v, _), amt) in &s.delegations {
        assert!(*amt > 0, "zero-amount delegation left in state");
        *sums.entry(*v).or_default() += amt;
    }
    for (a, v) in &s.validators {
        assert_eq!(v.delegated, sums.get(a).copied().unwrap_or(0), "delegated != sum of delegations");
        assert!(v.delegated <= v.stake, "delegated exceeds stake");
    }
    for u in &s.unbonding {
        assert!(u.amount > 0, "zero-amount unbonding entry");
    }
    for k in s.v2.deleg_index.keys() {
        assert!(s.delegations.contains_key(k), "reward record for a delegation that is gone");
    }
    if s.v2() {
        for k in s.delegations.keys() {
            assert!(s.v2.deleg_index.contains_key(k), "delegation without a reward record");
        }
        // everything owed can be paid from the pool
        let owed: u128 = s.delegations.keys().map(|(v, d)| s.pending_reward(v, d) as u128).sum();
        assert!(owed <= s.v2.reward_pool as u128, "rewards owed exceed the pool");
    }
}

fuzz_target!(|data: &[u8]| {
    let f = fixture();
    let Some((&proto, data)) = data.split_first() else { return };
    let mut s = f.state.clone();
    s.protocol = 1 + (proto % 3) as u32; // all three rule sets
    let mut height = 1u64;
    let mut r = R(data);
    let addr: Vec<_> = f.keys.iter().map(|k| k.address()).collect();
    for _ in 0..64 {
        let Some(op) = r.u8() else { break };
        let before = to_vec(&s).unwrap();
        if op % 5 == 0 {
            // a block boundary: rewards, unbonding release, downtime accounting
            let Some(mask) = r.u8() else { break };
            let Some(p) = r.u8() else { break };
            let active = s.active_set();
            let last_commit: Vec<Vote> = active
                .iter()
                .enumerate()
                .filter(|(i, _)| mask >> (i % 8) & 1 == 1)
                .map(|(_, (a, _))| Vote { validator: *a, round: 0, sig: vec![] })
                .collect();
            let proposer = if active.is_empty() { addr[0] } else { active[p as usize % active.len()].0 };
            height += 1 + (p as u64 % 7);
            let mut t = s.clone();
            let voters = s.active_set();
            if begin_block(&mut t, height, &last_commit, &voters, &proposer).is_ok() {
                s = t;
            } else {
                assert_eq!(to_vec(&s).unwrap(), before);
            }
        } else {
            let Some(who) = r.u8() else { break };
            let Some(k) = r.u8() else { break };
            let i = who as usize % N;
            let other = addr[(who as usize / N) % N];
            let kind = match k % 8 {
                0 => TxKind::Transfer { to: other, amount: r.amount().unwrap_or(1) },
                1 => TxKind::Stake { amount: r.amount().unwrap_or(1) },
                2 => TxKind::Unstake { amount: r.amount().unwrap_or(1) },
                3 => TxKind::Unjail,
                4 => TxKind::Delegate { validator: other, amount: r.amount().unwrap_or(1) },
                5 => TxKind::Undelegate { validator: other, amount: r.amount().unwrap_or(1) },
                6 if k & 0x20 != 0 => TxKind::ClaimRewards { validator: other },
                6 => TxKind::SetCommission { bps: r.amount().unwrap_or(0) },
                _ => TxKind::Evidence(Box::new(Evidence {
                    offender: other,
                    kind: VoteKind::Precommit,
                    height: r.amount().unwrap_or(0),
                    round: 0,
                    hash_a: Some([1; 32]),
                    sig_a: vec![1; 8],
                    hash_b: Some([2; 32]),
                    sig_b: vec![2; 8],
                })),
            };
            let acct = s.acct(&addr[i]);
            let fee = if k & 0x80 != 0 { r.amount().unwrap_or(0) } else { 1 };
            let nonce = if k & 0x40 != 0 { r.amount().unwrap_or(0) } else { acct.nonce };
            let tx = Tx {
                body: TxBody { scheme: SCHEME_MLDSA65, from: addr[i], kind, fee, nonce, chain_id: CID },
                sig: vec![],
                pk: acct.pk.is_none().then(|| f.keys[i].pk.clone()),
            };
            let proposer = addr[(k as usize) % 4];
            if apply_tx_sig_checked(&mut s, &tx, CID, &proposer, height).is_err() {
                assert_eq!(to_vec(&s).unwrap(), before, "refused tx changed the state");
            }
        }
        check(&s, f.supply);
    }
});
