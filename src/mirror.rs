//! Phase 2, steps 2 and 3 (docs/STORAGE.md): a running node also keeps its state on disk (`--state-db`,
//! off by default, protocol 3 only).
//!
//! The state in memory stays the one the node uses: blocks are executed and checked against it, and
//! nothing is read from here to decide anything. This writes the same state through `statedb` in the same
//! database transaction as the block, and compares the root of every tree, and the state root in the
//! block's header, at every block. A difference, or any error reading the stored trees, is a bug or
//! damage: it is logged, the mirror is switched off until the next start, and the node goes on from memory.
//!
//! Stored: the nine trees of the state root (accounts, validators, delegations, reward indexes, signing
//! records, contracts, code, contract storage) and `state_rest`, everything else the root covers, in the
//! bytes it hashes. The block's state root can be computed from these alone.
//!
//! At start the stored state is used if it is of the chain's height and has its state root; otherwise it
//! is written again from memory. Files: the `state_*` tables in `state.redb`, and `keys.dat` (accounts'
//! public keys).

use crate::chain::{Account, State, rest_v3, root_v3, state_root};
use crate::crypto::{Address, Hash, sha3};
use crate::smt::{Leaf, TMap, tree_key};
use crate::statedb::{
    self, ACCOUNTS_TAG, AccountRec, Changes, Entry, KeyFile, Source, StateErr, View,
};
use crate::store::Store;
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const KEY_FILE: &str = "keys.dat";
/// The trees, in the order the state root takes them: tree `t` is `TAGS[t - 1]`.
pub const TAGS: [u8; 9] = [ACCOUNTS_TAG, 2, 3, 4, 5, 6, 7, 8, STORAGE_TAG];
const NAMES: [&str; 9] = [
    "accounts",
    "validators",
    "delegations",
    "reward indexes",
    "delegation indexes",
    "signing records",
    "contracts",
    "contract codes",
    "contract storage entries",
];
/// Tag of the contract storage tree, as in `smt::StorageMap`.
const STORAGE_TAG: u8 = 9;
/// Most entries, and about most bytes, per transaction when the whole state is written.
const BATCH: usize = 20_000;
const BATCH_BYTES: usize = 16 << 20;

/// What a stored state is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateMeta {
    pub height: u64,
    /// public keys in the key file, all synced
    pub keys: u64,
    /// `chain::rest_v3`
    pub rest: Vec<u8>,
}

/// The state after one block, ready to be written with it (`Store::commit`).
pub struct Pending {
    pub trees: Vec<(u8, Changes)>,
    pub meta: StateMeta,
}

pub struct Mirror {
    keys: KeyFile,
    pub height: u64,
    /// time the last block and the slowest one took here (without the database commit)
    pub last: Duration,
    pub slowest: Duration,
}

type Updates = BTreeMap<Hash, Option<Entry>>;

/// An account's tree update (`None` = gone). A new public key is appended to the key file.
fn account_update(
    stored: &(impl Source + ?Sized),
    keys: &mut KeyFile,
    a: &Address,
    acct: Option<&Account>,
) -> Result<(Hash, Option<Entry>), StateErr> {
    let k = AccountRec::tree_key(a);
    let Some(acct) = acct else {
        return Ok((k, None));
    };
    let key = match &acct.pk {
        None => None,
        Some(pk) => {
            // written once: the number stays as long as the account has its key
            let had = match statedb::get(stored, &k)? {
                Some(e) => AccountRec::from_entry(&k, &e)?.key,
                None => None,
            };
            Some(match had {
                Some(i) => i,
                None => keys.append(pk)?,
            })
        }
    };
    let r = AccountRec {
        address: *a,
        balance: acct.balance,
        nonce: acct.nonce,
        key,
    };
    Ok((k, Some(r.entry())))
}

/// An entry of any other tree: its data is the encoded key and value.
fn entry<K: Serialize, V: Serialize>(k: &K, v: &V, leaf: &[u8]) -> Entry {
    (sha3(leaf), crate::codec::to_vec(&(k, v)).unwrap())
}

/// Read such an entry back, checking that key and value are what the tree commits to.
fn read<K: Serialize + DeserializeOwned, V: DeserializeOwned>(
    tag: u8,
    key: &Hash,
    e: &Entry,
    leaf: impl Fn(&V) -> Vec<u8>,
) -> Result<(K, V), StateErr> {
    match crate::codec::from_slice::<(K, V)>(&e.1) {
        Ok((k, v)) if tree_key(tag, &k) == *key && sha3(&leaf(&v)) == e.0 => Ok((k, v)),
        _ => Err(StateErr::Damaged(format!(
            "entry {} of tree {tag} is not what the tree commits to",
            hex::encode(&key[..8])
        ))),
    }
}

fn map_updates<K, V, const T: u8>(old: &TMap<K, V, T>, new: &TMap<K, V, T>) -> Updates
where
    K: Ord + Clone + Serialize,
    V: Leaf + Clone + Serialize + PartialEq,
{
    new.changed_since(old)
        .map(|(k, v)| (tree_key(T, k), v.map(|v| entry(k, v, &v.leaf_bytes()))))
        .collect()
}

/// What to change in each tree but the accounts' to get from `old` to `new`, with the root it must have.
fn other_updates(old: &State, new: &State) -> Vec<(u8, Updates, Hash)> {
    let storage = (new.v3.storage.changed_since(&old.v3.storage).into_iter())
        .map(|(c, k, v)| {
            let e = v.map(|v| entry(&(c, k), v, v));
            (tree_key(STORAGE_TAG, &(c, k)), e)
        })
        .collect();
    let (o2, n2, o3, n3) = (&old.v2, &new.v2, &old.v3, &new.v3);
    vec![
        (
            2,
            map_updates(&old.validators, &new.validators),
            new.validators.root(),
        ),
        (
            3,
            map_updates(&old.delegations, &new.delegations),
            new.delegations.root(),
        ),
        (
            4,
            map_updates(&o2.reward_index, &n2.reward_index),
            n2.reward_index.root(),
        ),
        (
            5,
            map_updates(&o2.deleg_index, &n2.deleg_index),
            n2.deleg_index.root(),
        ),
        (6, map_updates(&o2.signing, &n2.signing), n2.signing.root()),
        (
            7,
            map_updates(&o3.contracts, &n3.contracts),
            n3.contracts.root(),
        ),
        (8, map_updates(&o3.code, &n3.code), n3.code.root()),
        (STORAGE_TAG, storage, n3.storage.root()),
    ]
}

/// The state root of the stored state.
fn stored_root(store: &Store, rest: &[u8]) -> Result<Hash, StateErr> {
    let mut roots = [[0; 32]; 9];
    for (r, v) in roots.iter_mut().zip(store.state_views(&TAGS)?) {
        *r = statedb::root_hash(&v)?;
    }
    Ok(root_v3(&roots, rest))
}

impl Mirror {
    /// Bring the stored state to `s`, the state after block `height`. Returns the mirror and what was
    /// done, for the log.
    pub fn open(store: &Store, s: &State, height: u64) -> Result<(Mirror, String), StateErr> {
        let path = store.dir().join(KEY_FILE);
        let sizes = || {
            format!(
                "{} accounts, {} contracts",
                s.accounts.len(),
                s.v3.contracts.len()
            )
        };
        let why = match store.state_meta() {
            None => "none stored yet".to_string(),
            Some(m) if m.height != height => format!("the stored state is of block {}", m.height),
            Some(m) => match stored_root(store, &m.rest) {
                Err(e) => e.to_string(),
                Ok(r) if r != state_root(s) => "the stored state has another root".into(),
                Ok(_) => match KeyFile::open(&path, m.keys) {
                    Err(e) => e.to_string(),
                    Ok(keys) => {
                        let what = format!("{}, up to date", sizes());
                        return Ok((Mirror::with(keys, height), what));
                    }
                },
            },
        };
        // write all of it again. First the database forgets the old state (and the keys it refers
        // to), then the key file is emptied: a stop at any point leaves "none stored yet"
        store.state_reset(&TAGS)?;
        let mut keys = match KeyFile::open(&path, 0) {
            Ok(k) => k,
            Err(StateErr::Damaged(_)) => {
                std::fs::remove_file(&path).map_err(|e| StateErr::Io(e.to_string()))?;
                KeyFile::open(&path, 0)?
            }
            Err(e) => return Err(e),
        };
        let t = Instant::now();
        let mut it = s.accounts.iter().peekable();
        while it.peek().is_some() {
            let view = store.state_views(&[ACCOUNTS_TAG])?.remove(0);
            let mut ups = Updates::new();
            for (a, x) in it.by_ref().take(BATCH) {
                let (k, e) = account_update(&view, &mut keys, a, Some(x))?;
                ups.insert(k, e);
            }
            keys.sync()?;
            store.state_write(&[(ACCOUNTS_TAG, statedb::apply(&view, &ups)?)], None)?;
        }
        for (tag, ups, _) in other_updates(&State::default(), s) {
            let mut it = ups.into_iter().peekable();
            while it.peek().is_some() {
                let (mut part, mut bytes) = (Updates::new(), 0);
                while part.len() < BATCH
                    && bytes < BATCH_BYTES
                    && let Some((k, e)) = it.next()
                {
                    bytes += e.as_ref().map_or(0, |e| e.1.len());
                    part.insert(k, e);
                }
                let view = store.state_views(&[tag])?.remove(0);
                store.state_write(&[(tag, statedb::apply(&view, &part)?)], None)?;
            }
        }
        let rest = rest_v3(s);
        if stored_root(store, &rest)? != state_root(s) {
            return Err(StateErr::Damaged(
                "the state just written has another root than the one in memory".into(),
            ));
        }
        let meta = StateMeta {
            height,
            keys: keys.count(),
            rest,
        };
        store.state_write(&[], Some(&meta))?;
        let what = format!(
            "{why}; wrote {} in {:.1} s",
            sizes(),
            t.elapsed().as_secs_f64()
        );
        Ok((Mirror::with(keys, height), what))
    }

    fn with(keys: KeyFile, height: u64) -> Mirror {
        Mirror {
            keys,
            height,
            last: Duration::ZERO,
            slowest: Duration::ZERO,
        }
    }

    /// What block `height` changed, from the states before and after it. Compares every tree's root
    /// with the one in memory, and the whole with `header_root`, the state root in the block's header.
    /// Writes nothing but new public keys. The caller commits the result with the block.
    pub fn step(
        &mut self,
        store: &Store,
        before: &State,
        after: &State,
        height: u64,
        header_root: &Hash,
    ) -> Result<Pending, StateErr> {
        let t = Instant::now();
        if height != self.height + 1 {
            return Err(StateErr::Damaged(format!(
                "block {height} after the state of block {}",
                self.height
            )));
        }
        let views = store.state_views(&TAGS)?;
        let mut accounts = Updates::new();
        for (a, x) in after.accounts.changed_since(&before.accounts) {
            let (k, e) = account_update(&views[0], &mut self.keys, a, x)?;
            accounts.insert(k, e);
        }
        let mut all = vec![(ACCOUNTS_TAG, accounts, after.accounts.root())];
        all.extend(other_updates(before, after));
        let (mut trees, mut roots) = (vec![], [[0; 32]; 9]);
        for (i, (tag, ups, want)) in all.into_iter().enumerate() {
            let c = statedb::apply(&views[i], &ups)?;
            if c.root() != want {
                return Err(StateErr::Damaged(format!(
                    "root of {} on disk {} differs from memory {} at block {height}",
                    NAMES[i],
                    hex::encode(c.root()),
                    hex::encode(want)
                )));
            }
            roots[i] = c.root();
            trees.push((tag, c));
        }
        let rest = rest_v3(after);
        if root_v3(&roots, &rest) != *header_root {
            return Err(StateErr::Damaged(format!(
                "state root on disk differs from the header of block {height}"
            )));
        }
        self.keys.sync()?;
        crate::failpoint::hit("after_state_keys", || {});
        self.height = height;
        self.last = t.elapsed();
        self.slowest = self.slowest.max(self.last);
        let meta = StateMeta {
            height,
            keys: self.keys.count(),
            rest,
        };
        Ok(Pending { trees, meta })
    }
}

/// A stored state that passed `verify`.
pub struct Verified {
    pub height: u64,
    pub root: Hash,
    /// entries of each tree
    pub entries: [u64; 9],
}

impl Verified {
    pub fn counts(&self) -> String {
        let all = self.entries.iter().zip(NAMES);
        all.filter(|(n, _)| **n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Check the stored state without changing anything (`qchain db verify`): every tree record, every entry
/// and every public key. `None` if the directory has none.
pub fn verify(store: &Store) -> Result<Option<Verified>, StateErr> {
    use crate::chain::{SignWindow, ValInfo};
    use crate::vm::ContractInfo;
    let Some(meta) = store.state_meta() else {
        return Ok(None);
    };
    let mut keys = KeyFile::open_read(&store.dir().join(KEY_FILE), meta.keys)?;
    let mut used = std::collections::HashSet::new();
    let mut entries = [0; 9];
    let views: Vec<View> = store.state_views(&TAGS)?;
    for (i, view) in views.iter().enumerate() {
        fn map<K: Serialize + DeserializeOwned, V: DeserializeOwned + Leaf>(
            t: u8,
            k: &Hash,
            e: &Entry,
        ) -> Result<(K, V), StateErr> {
            read::<K, V>(t, k, e, |v| v.leaf_bytes())
        }
        type Pair = (Address, Address);
        entries[i] = view.verify(|k, e| match TAGS[i] {
            ACCOUNTS_TAG => {
                let r = AccountRec::from_entry(k, e)?;
                if let Some(i) = r.key {
                    keys.get(i, &r.address)?;
                    if !used.insert(i) {
                        return Err(StateErr::Damaged(format!(
                            "two accounts use public key {i}"
                        )));
                    }
                }
                Ok(())
            }
            t @ 2 => map::<Address, ValInfo>(t, k, e).map(drop),
            t @ 3 => map::<Pair, u64>(t, k, e).map(drop),
            t @ 4 => map::<Address, u128>(t, k, e).map(drop),
            t @ 5 => map::<Pair, u128>(t, k, e).map(drop),
            t @ 6 => map::<Address, SignWindow>(t, k, e).map(drop),
            t @ 7 => map::<Address, ContractInfo>(t, k, e).map(drop),
            t @ 8 => {
                // the tree commits to code by its hash alone
                let (h, code) = map::<Hash, std::sync::Arc<Vec<u8>>>(t, k, e)?;
                if sha3(&code) != h {
                    return Err(StateErr::Damaged(format!(
                        "contract code {} is not what its hash says",
                        hex::encode(&h[..8])
                    )));
                }
                Ok(())
            }
            t => read::<(Address, Vec<u8>), Vec<u8>>(t, k, e, Vec::clone).map(drop),
        })?;
    }
    let root = stored_root(store, &meta.rest)?;
    Ok(Some(Verified {
        height: meta.height,
        root,
        entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{SignWindow, Unbond, ValInfo};
    use crate::store::{Role, Store};
    use crate::vm::ContractInfo;
    use std::sync::Arc;

    fn pk(i: u64) -> Vec<u8> {
        (0..61)
            .flat_map(|j| sha3(&(i * 100 + j).to_le_bytes()))
            .collect()
    }
    fn addr(i: u64) -> Address {
        crate::crypto::address_of(&pk(i))
    }
    fn store(d: &std::path::Path) -> Store {
        Store::open(d, 7, [9; 32], Some(Role::Validator), true).unwrap()
    }
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 20
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Change a bit of everything a block can change.
    fn mutate(s: &mut State, r: &mut Rng, h: u64) {
        s.protocol = 3;
        for _ in 0..15 {
            let i = r.below(300);
            let x = s.accounts.entry(addr(i)).or_default();
            x.balance = r.next();
            if r.below(2) == 0 {
                x.nonce += 1;
                x.pk = Some(pk(i));
            }
        }
        if r.below(4) == 0 {
            s.accounts.remove(&addr(r.below(300)));
        }
        let v = addr(r.below(12));
        s.validators.insert(
            v,
            ValInfo {
                pk: pk(1),
                stake: r.next(),
                delegated: 0,
                commission_bps: 5,
                pending_commission: None,
                missed: 0,
                jailed: r.below(2) == 0,
                jail_release: 0,
                tombstoned: false,
            },
        );
        let d = (v, addr(r.below(40)));
        s.delegations.insert(d, r.next());
        s.v2.deleg_index.insert(d, r.next() as u128);
        s.v2.reward_index.insert(v, (r.next() as u128) << 50);
        s.v2.signing.insert(v, SignWindow::default());
        if r.below(5) == 0 {
            s.delegations.remove(&d);
            s.v2.deleg_index.remove(&d);
            s.v2.signing.remove(&v);
        }
        s.minted += 1000;
        s.unbonding = vec![Unbond {
            owner: v,
            from: v,
            amount: h,
            release: h + 20,
        }];
        // contracts: new code of any size, new contracts, storage of any size written and deleted
        let c = addr(1000 + r.below(8));
        if !s.v3.contracts.contains_key(&c) || r.below(6) == 0 {
            let code: Vec<u8> = vec![h as u8; [10, 256, 257, 60_000][r.below(4) as usize]];
            let info = ContractInfo {
                code_hash: sha3(&code),
                deployer: v,
                height: h,
                admin: None,
                upgraded_at: 0,
            };
            s.v3.contracts.insert(c, info);
            s.v3.code.insert(sha3(&code), Arc::new(code));
        }
        let mut st = s.v3.storage.take(&c);
        let mut touched = vec![];
        for _ in 0..r.below(30) {
            let k = r.below(80).to_le_bytes()[..2].to_vec();
            if r.below(4) == 0 {
                Arc::make_mut(&mut st).remove(&k);
            } else {
                let n = [0, 8, 256, 257, 16_000][r.below(5) as usize];
                Arc::make_mut(&mut st).insert(k.clone(), vec![r.next() as u8; n]);
            }
            touched.push(k);
        }
        s.v3.storage.put_back(c, st, &touched);
        if r.below(12) == 0 {
            // a contract that goes away with everything in it
            let keys: Vec<Vec<u8>> = s.v3.storage[&c].keys().cloned().collect();
            s.v3.storage.put_back(c, Default::default(), &keys);
            s.v3.contracts.remove(&c);
        }
    }

    fn check(s: &Store, st: &State, h: u64) {
        let v = verify(s).unwrap().unwrap();
        assert_eq!((v.height, v.root), (h, state_root(st)));
        let entries: usize = st.v3.storage.iter().map(|(_, x)| x.len()).sum();
        assert_eq!(v.entries[0], st.accounts.len() as u64);
        assert_eq!(v.entries[7], st.v3.code.len() as u64);
        assert_eq!(v.entries[8], entries as u64);
    }

    #[test]
    fn follows_the_whole_state_restarts_and_rebuilds() {
        let d = std::env::temp_dir().join(format!("qchain-mirror-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = store(&d);
        assert!(verify(&s).unwrap().is_none());
        let (mut now, mut r) = (State::default(), Rng(5));
        for h in 1..=10 {
            mutate(&mut now, &mut r, h);
        }
        let (mut m, what) = Mirror::open(&s, &now, 10).unwrap();
        assert!(what.contains("none stored yet"), "{what}");
        check(&s, &now, 10);
        for h in 11..90u64 {
            let before = now.clone();
            mutate(&mut now, &mut r, h);
            let p = m.step(&s, &before, &now, h, &state_root(&now)).unwrap();
            s.state_write(&p.trees, Some(&p.meta)).unwrap();
            if h % 7 == 0 {
                check(&s, &now, h);
                // stop and start: nothing is written again
                drop((m, s));
                s = store(&d);
                let what;
                (m, what) = Mirror::open(&s, &now, h).unwrap();
                assert!(what.contains("up to date"), "{what}");
            }
        }
        check(&s, &now, 89);
        // a block that changes nothing in the trees
        let p = m.step(&s, &now, &now, 90, &state_root(&now)).unwrap();
        assert!(p.trees.iter().all(|t| t.1.is_noop()));
        s.state_write(&p.trees, Some(&p.meta)).unwrap();
        // a block computed but never committed (a crash): the keys it appended are cut
        let before = now.clone();
        now.accounts.insert(
            addr(9_999),
            Account {
                balance: 1,
                nonce: 1,
                pk: Some(pk(9_999)),
            },
        );
        m.step(&s, &before, &now, 91, &state_root(&now)).unwrap();
        drop((m, s));
        s = store(&d);
        let (m2, what) = Mirror::open(&s, &before, 90).unwrap();
        assert!(what.contains("up to date"), "{what}");
        drop(m2);
        // the chain is elsewhere than the stored state: written again
        let (mut m, what) = Mirror::open(&s, &now, 91).unwrap();
        assert!(what.contains("is of block 90"), "{what}");
        check(&s, &now, 91);
        // a skipped block and a header with another root are refused
        assert!(m.step(&s, &now, &now, 93, &state_root(&now)).is_err());
        let e = m.step(&s, &now, &now, 92, &[1; 32]).err().unwrap();
        assert!(e.to_string().contains("differs from the header"), "{e}");
        // one wrong entry on disk, in each tree in turn: the next block sees another root, and the
        // next start writes the state again
        for (i, tag) in TAGS.into_iter().enumerate() {
            let v = s.state_views(&[tag]).unwrap().remove(0);
            let bad = Updates::from([([tag; 32], Some(([1; 32], vec![1])))]);
            s.state_write(&[(tag, statedb::apply(&v, &bad).unwrap())], None)
                .unwrap();
            let e = m.step(&s, &now, &now, 92, &state_root(&now)).err().unwrap();
            assert!(
                e.to_string().contains(&format!("root of {}", NAMES[i])),
                "{e}"
            );
            assert!(verify(&s).is_err());
            let what;
            (m, what) = Mirror::open(&s, &now, 91).unwrap();
            assert!(what.contains("another root"), "{what}");
            check(&s, &now, 91);
        }
        // code whose hash is not its name: only the code itself shows it
        let v = s.state_views(&[8]).unwrap().remove(0);
        let (h, _) = now.v3.code.iter().next().unwrap();
        let bad = entry(h, &Arc::new(vec![7u8; 300]), &[]);
        let ups = Updates::from([(tree_key(8, h), Some(bad))]);
        s.state_write(&[(8, statedb::apply(&v, &ups).unwrap())], None)
            .unwrap();
        let e = verify(&s).err().unwrap().to_string();
        assert!(e.contains("not what its hash says"), "{e}");
        // a damaged key file is found by verify, which leaves it alone
        s.state_reset(&TAGS).unwrap();
        drop(Mirror::open(&s, &now, 91).unwrap());
        check(&s, &now, 91);
        let p = d.join(KEY_FILE);
        let mut raw = std::fs::read(&p).unwrap();
        let n = raw.len();
        raw[n / 2] ^= 1;
        std::fs::write(&p, &raw).unwrap();
        assert!(matches!(verify(&s), Err(StateErr::Damaged(_))));
        assert_eq!(std::fs::read(&p).unwrap(), raw);
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
