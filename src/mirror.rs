//! Phase 2, steps 2 to 4 (docs/STORAGE.md): a running node also keeps its state on disk (`--state-db`,
//! off by default, protocol 3 only).
//!
//! While the node runs, the state in memory stays the one it uses: blocks are executed and checked against
//! it. After each block is committed this applies the same changes to the trees through `statedb` and
//! compares the root of every tree, and the state root in the block's header. A difference, or any error
//! reading or writing the stored trees, is a bug, damage or a failing disk: it is logged, the mirror is
//! switched off until the next start, and the node goes on from memory.
//!
//! The changes of a block are not written at once. They collect in memory (`Batch`), and every
//! `FLUSH_BLOCKS` blocks or `FLUSH_BYTES` another thread writes them in one transaction, so a block does
//! not wait for the disk to sync the state. Reading goes through the changes not yet written
//! (`statedb::Layer`). The stored state is of one block, at most `MAX_LAG` before the newest; a restart
//! re-executes the blocks after it. If the disk cannot keep up, blocks do wait: never more than `MAX_LAG`
//! blocks or `MAX_BYTES` are held.
//!
//! Stored: the nine trees of the state root (accounts, validators, delegations, reward indexes, signing
//! records, contracts, code, contract storage) and `state_rest`, everything else the root covers, in the
//! bytes it hashes. The block's state root can be computed from these alone.
//!
//! At start the state is loaded from here (`load`) instead of re-executing the blocks since the last
//! snapshot. Every record is read and checked, the state root is computed again in memory from what was
//! loaded, and `node::restore` accepts it only if it is the root in the header of the stored, finalized
//! block of that height. The validators that certified that block come from the state before it: `Parent`
//! holds just enough of that one to prove them against the header before. Anything that does not fit is
//! not used: the node starts from its snapshot or genesis as without the option, and writes the state
//! here again.
//!
//! Files: `trees.redb` (statefile.rs) and `keys.dat` (accounts' public keys).

use crate::accounts::Base;
use crate::chain::{
    Account, Accounts, SignWindow, State, Unbond, ValInfo, Validators, rest_v3, root_v3,
    select_active, state_root, tree_roots,
};
use crate::code::{CODE_TAG, Code};
use crate::crypto::{Address, Hash, sha3};
use crate::smt::{Leaf, TMap, tree_key};
use crate::statedb::{
    self, ACCOUNTS_TAG, AccountRec, Changes, Entry, KeyFile, KeyReader, Layer, Source, StateErr,
    View, guard,
};
use crate::statefile::StateFile;
use crate::storage::StorageMap;
use crate::treebase::TreeBase;
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::thread::JoinHandle;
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
pub(crate) const STORAGE_TAG: u8 = 9;
/// Most entries, and about most bytes, per transaction when the whole state is written.
const BATCH: usize = 20_000;
const BATCH_BYTES: usize = 16 << 20;
/// Changes are handed to the writer after this many blocks (`QCHAIN_STATE_FLUSH_BLOCKS`, for tests) ...
const FLUSH_BLOCKS: u64 = 16;
/// ... or about this many bytes, whichever comes first, unless it is still writing the ones before.
const FLUSH_BYTES: usize = 64 << 20;
/// Most blocks, and about most bytes, waiting while the writer is busy; then the next block waits for it.
pub const MAX_LAG: u64 = 64;
const MAX_BYTES: usize = 192 << 20;

/// What a stored state is of.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct StateMeta {
    pub height: u64,
    /// public keys in the key file, all synced
    pub keys: u64,
    /// `chain::rest_v3`
    pub rest: Vec<u8>,
    /// sum of all account balances (for the supply; it can be computed from the accounts)
    pub balances: u64,
    /// about the state before that block; without it the node cannot start from this state
    pub parent: Option<Parent>,
}

/// Enough of the state before a block to prove which validators certified the block: with the validators
/// after it, `undo` gives the ones before it, whose tree root must be `trees[1]`; and `trees` and `rest`
/// give a state root, which must be the one in the header before.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Parent {
    pub trees: [Hash; 9],
    pub rest: Vec<u8>,
    /// validators the block changed, as they were (`None`: not there)
    pub undo: Vec<(Address, Option<ValInfo>)>,
}

impl Parent {
    fn of(before: &State, after: &State) -> Parent {
        let changed = after.validators.changed_since(&before.validators);
        Parent {
            trees: tree_roots(before),
            rest: rest_v3(before),
            undo: changed
                .map(|(a, _)| (*a, before.validators.get(a).cloned()))
                .collect(),
        }
    }
    /// The state root before the block, and its active validators, from the validators after it.
    fn open(&self, after: &Validators) -> Result<(Hash, Vec<(Address, u64)>), StateErr> {
        let mut v = after.clone();
        for (a, old) in &self.undo {
            match old {
                Some(x) => drop(v.insert(*a, x.clone())),
                None => drop(v.remove(a)),
            }
        }
        if v.root() != self.trees[1] {
            return Err(StateErr::Damaged(
                "validators before the block do not match their root".into(),
            ));
        }
        Ok((root_v3(&self.trees, &self.rest), select_active(v.iter())))
    }
}

/// Changes of one or more blocks in a row, not yet on disk.
struct Batch {
    /// by position in `TAGS`
    trees: Vec<Changes>,
    meta: StateMeta,
    blocks: u64,
    bytes: usize,
}

/// What the writer returns: how long it took.
type Writing = (Arc<Batch>, JoinHandle<Result<Duration, StateErr>>);

pub struct Mirror {
    file: Arc<StateFile>,
    keys: KeyFile,
    reader: KeyReader,
    /// the newest block whose changes are here, on disk or not
    pub height: u64,
    /// the block the state on disk is of
    pub written: u64,
    /// sum of all balances
    balances: u64,
    /// changes the writer has not been given yet
    waiting: Option<Batch>,
    writing: Option<Writing>,
    flush_blocks: u64,
    pub times: Times,
    /// tests: the writer does not begin while this is set
    #[cfg(test)]
    hold: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
    /// computing and comparing the roots: the last block, the slowest one
    pub last: Duration,
    pub slowest: Duration,
    /// writing to disk, on the other thread: the last time, the slowest
    pub write_last: Duration,
    pub write_slowest: Duration,
    /// how long blocks had to wait for the writer, in all
    pub waited: Duration,
}

impl Drop for Mirror {
    /// Let a write that has begun finish, so the files can be opened again. What was not handed over yet is
    /// in the blocks.
    fn drop(&mut self) {
        if let Some((_, t)) = self.writing.take() {
            let _ = t.join();
        }
    }
}

type Updates = BTreeMap<Hash, Option<Entry>>;

/// An account's tree update (`None` = gone). A new public key is appended to the key file.
/// Also returns the balance it had.
fn account_update(
    stored: &(impl Source + ?Sized),
    keys: &mut KeyFile,
    a: &Address,
    acct: Option<&Account>,
) -> Result<(Hash, Option<Entry>, u64), StateErr> {
    let k = AccountRec::tree_key(a);
    let old = match statedb::get(stored, &k)? {
        Some(e) => Some(AccountRec::from_entry(&k, &e)?),
        None => None,
    };
    let was = old.as_ref().map_or(0, |r| r.balance);
    let Some(acct) = acct else {
        return Ok((k, None, was));
    };
    let key = match &acct.pk {
        None => None,
        Some(pk) => {
            // written once: the number stays as long as the account has its key
            Some(match old.and_then(|r| r.key) {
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
    Ok((k, Some(r.entry()), was))
}

/// An entry of any other tree: its data is the encoded key and value.
pub(crate) fn entry<K: Serialize, V: Serialize>(k: &K, v: &V, leaf: &[u8]) -> Entry {
    (sha3(leaf), crate::codec::to_vec(&(k, v)).unwrap())
}

/// Read such an entry back, checking that key and value are what the tree commits to.
pub(crate) fn read<K: Serialize + DeserializeOwned, V: DeserializeOwned>(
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
        (
            CODE_TAG,
            (n3.code.changed_since(&o3.code).into_iter())
                .map(|(h, c)| {
                    (
                        tree_key(CODE_TAG, h),
                        c.map(|c| entry(h, c, &c.leaf_bytes())),
                    )
                })
                .collect(),
            n3.code.root(),
        ),
        (STORAGE_TAG, storage, n3.storage.root()),
    ]
}

/// The state root of the stored state.
fn stored_root(file: &StateFile, rest: &[u8]) -> Result<Hash, StateErr> {
    let mut roots = [[0; 32]; 9];
    for (r, v) in roots.iter_mut().zip(file.views(&TAGS)?) {
        *r = statedb::root_hash(&v)?;
    }
    Ok(root_v3(&roots, rest))
}

impl Mirror {
    /// Go on from a state that `load` returned and the node accepted, `from`, to `s`, the state after
    /// block `height`: nothing to do if that is the same block, else what changed is written at once.
    /// `before`: the state before block `height`.
    pub fn resume(
        file: &Arc<StateFile>,
        from: &Loaded,
        before: Option<&State>,
        s: &State,
        height: u64,
    ) -> Result<(Mirror, String), StateErr> {
        let keys = KeyFile::open(&file.key_path(), from.keys)?;
        let mut m = Mirror::with(file, keys, from.height, from.balances)?;
        if from.height == height {
            return Ok((m, "up to date".into()));
        }
        guard(|| m.advance(&from.state, before, s, height, &state_root(s)))?;
        m.flush()?;
        let what = format!("brought up from block {}", from.height);
        Ok((m, what))
    }

    /// Bring the stored state to `s`, the state after block `height`, whatever is stored: keep it if it
    /// is that state, else write all of it. `before`: the state before that block, if known. Returns the
    /// mirror and what was done, for the log.
    pub fn open(
        file: &Arc<StateFile>,
        before: Option<&State>,
        s: &State,
        height: u64,
    ) -> Result<(Mirror, String), StateErr> {
        let path = file.key_path();
        let sizes = || {
            format!(
                "{} accounts, {} contracts",
                s.accounts.len(),
                s.v3.contracts.len()
            )
        };
        let why = match file.meta()? {
            None if file.older() => "the stored state is in the layout of v0.21.3".to_string(),
            None => "none stored yet".to_string(),
            Some(m) if m.height != height => format!("the stored state is of block {}", m.height),
            Some(m) => match stored_root(file, &m.rest) {
                Err(e) => e.to_string(),
                Ok(r) if r != state_root(s) => "the stored state has another root".into(),
                Ok(_) => match KeyFile::open(&path, m.keys) {
                    Err(e) => e.to_string(),
                    Ok(keys) => {
                        let what = format!("{}, up to date", sizes());
                        return Ok((Mirror::with(file, keys, height, m.balances)?, what));
                    }
                },
            },
        };
        if s.accounts.base().is_some() {
            return Err(StateErr::Damaged(format!(
                "{why}, and it cannot be written from a state that is itself on disk"
            )));
        }
        // write all of it again. First the database forgets the old state (and the keys it refers
        // to), then the key file is emptied: a stop at any point leaves "none stored yet"
        file.reset()?;
        let mut keys = match KeyFile::open(&path, 0) {
            Ok(k) => k,
            Err(StateErr::Damaged(_)) => {
                std::fs::remove_file(&path).map_err(|e| StateErr::Io(e.to_string()))?;
                KeyFile::open(&path, 0)?
            }
            Err(e) => return Err(e),
        };
        let t = Instant::now();
        // in tree order, so each part fills one stretch of the tree and is not written to again
        let mut order: Vec<(Hash, &Address)> =
            (s.accounts.keys().map(|a| (AccountRec::tree_key(a), a))).collect();
        order.sort_unstable();
        for part in order.chunks(BATCH) {
            let view = file.views(&[ACCOUNTS_TAG])?.remove(0);
            let mut ups = Updates::new();
            for (_, a) in part {
                let (k, e, _) = account_update(&view, &mut keys, a, s.accounts.get(a).as_ref())?;
                ups.insert(k, e);
            }
            keys.sync()?;
            file.write([(ACCOUNTS_TAG, &statedb::apply(&view, &ups)?)], None)?;
        }
        drop(order);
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
                let view = file.views(&[tag])?.remove(0);
                file.write([(tag, &statedb::apply(&view, &part)?)], None)?;
            }
        }
        let rest = rest_v3(s);
        if stored_root(file, &rest)? != state_root(s) {
            return Err(StateErr::Damaged(
                "the state just written has another root than the one in memory".into(),
            ));
        }
        let meta = StateMeta {
            height,
            keys: keys.count(),
            rest,
            balances: s.accounts.balances(),
            parent: before.map(|b| Parent::of(b, s)),
        };
        file.write([], Some(&meta))?;
        let what = format!(
            "{why}; wrote {} in {:.1} s",
            sizes(),
            t.elapsed().as_secs_f64()
        );
        Ok((Mirror::with(file, keys, height, meta.balances)?, what))
    }

    fn with(
        file: &Arc<StateFile>,
        keys: KeyFile,
        height: u64,
        balances: u64,
    ) -> Result<Mirror, StateErr> {
        let n = std::env::var("QCHAIN_STATE_FLUSH_BLOCKS").ok();
        let n = n.and_then(|n| n.parse().ok()).unwrap_or(FLUSH_BLOCKS);
        let reader = keys.reader()?;
        Ok(Mirror {
            file: file.clone(),
            reader,
            keys,
            height,
            written: height,
            balances,
            waiting: None,
            writing: None,
            flush_blocks: n.clamp(1, MAX_LAG),
            times: Times::default(),
            #[cfg(test)]
            hold: Default::default(),
        })
    }

    /// Take in what block `height` changed, from the states before and after it. Compares every tree's root
    /// with the one in memory, and the whole with `header_root`, the state root in the block's header.
    /// To be called when the block itself is on disk: from here on the writer may write its state.
    pub fn step(
        &mut self,
        before: &State,
        after: &State,
        height: u64,
        header_root: &Hash,
    ) -> Result<(), StateErr> {
        if height != self.height + 1 {
            return Err(StateErr::Damaged(format!(
                "block {height} after the state of block {}",
                self.height
            )));
        }
        guard(|| self.advance(before, Some(before), after, height, header_root))?;
        self.hand_over()
    }

    /// As `step`, from the state `from`, of block `self.height`, over any number of blocks; `before` is the
    /// state before the last of them. Writes nothing but new public keys.
    fn advance(
        &mut self,
        from: &State,
        before: Option<&State>,
        after: &State,
        height: u64,
        header_root: &Hash,
    ) -> Result<(), StateErr> {
        let t = Instant::now();
        self.finished(false)?;
        // what a batch being written changed is on top of these whether or not they show it already
        let views = self.file.views(&TAGS)?;
        let mut other = other_updates(from, after).into_iter();
        let mut balances = self.balances as i128;
        let (mut trees, mut roots) = (vec![], [[0; 32]; 9]);
        for (i, view) in views.iter().enumerate() {
            let (lower, upper);
            let mut src: &dyn Source = view;
            if let Some((b, _)) = &self.writing {
                lower = Layer {
                    under: src,
                    changes: &b.trees[i],
                };
                src = &lower;
            }
            if let Some(b) = &self.waiting {
                upper = Layer {
                    under: src,
                    changes: &b.trees[i],
                };
                src = &upper;
            }
            let (ups, want) = if TAGS[i] == ACCOUNTS_TAG {
                let mut ups = Updates::new();
                for (a, x) in after.accounts.changed_since(&from.accounts) {
                    let (k, e, was) = account_update(src, &mut self.keys, &a, x.as_ref())?;
                    balances += x.map_or(0, |x| x.balance as i128) - was as i128;
                    ups.insert(k, e);
                }
                (ups, after.accounts.root())
            } else {
                let (tag, ups, want) = other.next().expect("eight other trees");
                assert_eq!(tag, TAGS[i]);
                (ups, want)
            };
            let known = (TAGS[i] == STORAGE_TAG).then(|| after.v3.storage.changes());
            let c = match known.flatten() {
                // computed for the state root already, on this same tree
                Some((h, c)) if h == self.height => (*c).clone(),
                _ => statedb::apply(src, &ups)?,
            };
            if c.root() != want {
                return Err(StateErr::Damaged(format!(
                    "root of {} on disk {} differs from memory {} at block {height}",
                    NAMES[i],
                    hex::encode(c.root()),
                    hex::encode(want)
                )));
            }
            roots[i] = c.root();
            trees.push(c);
        }
        let rest = rest_v3(after);
        if root_v3(&roots, &rest) != *header_root {
            return Err(StateErr::Damaged(format!(
                "state root on disk differs from the header of block {height}"
            )));
        }
        self.balances = balances as u64;
        let meta = StateMeta {
            height,
            keys: self.keys.count(),
            rest,
            balances: self.balances,
            parent: before.map(|b| Parent::of(b, after)),
        };
        let bytes = trees.iter().map(Changes::bytes).sum();
        match &mut self.waiting {
            None => {
                self.waiting = Some(Batch {
                    trees,
                    meta,
                    blocks: height - self.height,
                    bytes,
                })
            }
            Some(b) => {
                for (old, new) in b.trees.iter_mut().zip(trees) {
                    old.merge(new);
                }
                b.meta = meta;
                b.blocks += height - self.height;
                b.bytes += bytes; // an overestimate: a record changed twice is written once
            }
        }
        self.height = height;
        self.times.last = t.elapsed();
        self.times.slowest = self.times.slowest.max(self.times.last);
        Ok(())
    }

    /// Take note of a write that has finished; with `wait`, wait for it.
    fn finished(&mut self, wait: bool) -> Result<(), StateErr> {
        let Some((b, t)) = self.writing.take_if(|(_, t)| wait || t.is_finished()) else {
            return Ok(());
        };
        let took = t
            .join()
            .map_err(|_| StateErr::Damaged("the thread writing the state panicked".into()))??;
        self.written = b.meta.height;
        self.times.write_last = took;
        self.times.write_slowest = self.times.write_slowest.max(took);
        Ok(())
    }

    /// Give the writer what is waiting, if that is enough and the writer is free, or must be waited for.
    fn hand_over(&mut self) -> Result<(), StateErr> {
        let Some(b) = &self.waiting else {
            return Ok(());
        };
        if b.blocks < self.flush_blocks && b.bytes < FLUSH_BYTES {
            return Ok(());
        }
        let full = self.height - self.written >= MAX_LAG || b.bytes >= MAX_BYTES;
        let t = Instant::now();
        self.finished(full)?;
        if full {
            self.times.waited += t.elapsed();
        }
        if self.writing.is_none() {
            self.start_writing()?;
        }
        Ok(())
    }

    fn start_writing(&mut self) -> Result<(), StateErr> {
        let Some(b) = self.waiting.take() else {
            return Ok(());
        };
        let b = Arc::new(b);
        let (batch, file, keys) = (b.clone(), self.file.clone(), self.keys.handle()?);
        #[cfg(test)]
        let hold = self.hold.clone();
        let write = move || {
            let t = Instant::now();
            #[cfg(test)]
            while hold.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            // the keys first: the records name them
            keys.sync_data().map_err(|e| StateErr::Io(e.to_string()))?;
            crate::failpoint::hit("after_state_keys", || {});
            file.write(TAGS.into_iter().zip(&batch.trees), Some(&batch.meta))?;
            Ok(t.elapsed())
        };
        let t = std::thread::Builder::new()
            .name("state-writer".into())
            .spawn(write)
            .map_err(|e| StateErr::Io(e.to_string()))?;
        self.writing = Some((b, t));
        Ok(())
    }

    /// Let `s`, the state after block `self.height`, go on with its accounts, contract storage and code read
    /// from here instead of from memory.
    pub fn put_on_disk(&self, s: &mut State) -> Result<(), StateErr> {
        let views = self.file.views(&ON_DISK)?;
        let tree = |tag: u8, view| {
            // on top of the view whether or not it shows them already
            let i = tag as usize - 1;
            let over = (self.writing.iter().map(|(b, _)| &b.trees[i]))
                .chain(self.waiting.iter().map(|b| &b.trees[i]))
                .cloned()
                .collect();
            self.file.tree(self.height, view, over)
        };
        let keys = self.reader.upto(&self.keys);
        attach(s, &self.file, views, tree, keys, self.balances);
        Ok(())
    }

    /// Write everything and wait until it is on disk.
    pub fn flush(&mut self) -> Result<(), StateErr> {
        self.finished(true)?;
        self.start_writing()?;
        self.finished(true)
    }
}

/// A stored state that passed `verify`.
pub struct Verified {
    pub height: u64,
    pub root: Hash,
    /// state root before that block, if it is recorded
    pub parent_root: Option<Hash>,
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
pub fn verify(file: &StateFile) -> Result<Option<Verified>, StateErr> {
    guard(|| {
        let Some(meta) = file.meta()? else {
            return Ok(None);
        };
        let mut validators = Validators::default();
        let mut balances = 0u64;
        let entries = read_all(file, &meta, false, |e| match e {
            Item::Validator(a, v) => drop(validators.insert(a, v)),
            Item::Account(_, x) => balances += x.balance,
            _ => {}
        })?;
        if balances != meta.balances {
            return Err(StateErr::Damaged("sum of balances".into()));
        }
        let parent = meta.parent.as_ref().map(|p| p.open(&validators));
        Ok(Some(Verified {
            height: meta.height,
            root: stored_root(file, &meta.rest)?,
            parent_root: parent.transpose()?.map(|p| p.0),
            entries,
        }))
    })
}

/// A state read back from disk. Its roots are computed from it, not taken from the disk; whether they
/// are the ones in the headers of blocks `height` and `height - 1` is for the caller to check.
pub struct Loaded {
    pub height: u64,
    pub state: State,
    pub root: Hash,
    pub parent_root: Hash,
    /// the validators that certified block `height`
    pub parent_active: Vec<(Address, u64)>,
    keys: u64,
    balances: u64,
}

/// Load the stored state; `None` if there is none.
pub fn load(file: &StateFile) -> Result<Option<Loaded>, StateErr> {
    guard(|| load_with(file, false))
}

/// The trees that can stay on disk: accounts, code, contract storage.
const ON_DISK: [u8; 3] = [ACCOUNTS_TAG, CODE_TAG, STORAGE_TAG];

fn attach(
    s: &mut State,
    file: &StateFile,
    views: Vec<View>,
    tree: impl Fn(u8, View) -> TreeBase,
    keys: KeyReader,
    balances: u64,
) {
    let mut t = (ON_DISK.into_iter().zip(views)).map(|(tag, view)| tree(tag, view));
    let mut next = || t.next().expect("a view for each");
    s.accounts = Accounts::on(Arc::new(Base::new(next(), keys, balances)));
    s.v3.code = Code::on(Arc::new(next()), file.recent_code());
    s.v3.storage = StorageMap::on(Arc::new(next()));
}

/// Load the stored state but leave accounts, code and contract storage on disk. Their records are then not
/// checked now but each time one is read, up to the root record, and that must fit the block's header
/// like everything else.
pub fn load_small(file: &StateFile) -> Result<Option<Loaded>, StateErr> {
    guard(|| load_with(file, true))
}

fn load_with(file: &StateFile, leave: bool) -> Result<Option<Loaded>, StateErr> {
    let Some(meta) = file.meta()? else {
        return Ok(None);
    };
    let Some(parent) = &meta.parent else {
        return Err(StateErr::Damaged(
            "no record of the state before its block".into(),
        ));
    };
    type Rest = (Vec<Unbond>, u64, u64, u64, u32, Vec<crate::vm::Receipt>);
    let Ok(rest) = crate::codec::from_slice::<Rest>(&meta.rest) else {
        return Err(StateErr::Damaged("state_rest cannot be decoded".into()));
    };
    let mut s = State {
        unbonding: rest.0,
        minted: rest.1,
        burned: rest.2,
        protocol: rest.4,
        ..Default::default()
    };
    s.v2.reward_pool = rest.3;
    s.v3.receipts = rest.5;
    let mut storage = BTreeMap::<Address, crate::vm::Storage>::new();
    read_all(file, &meta, leave, |e| match e {
        Item::Account(a, x) => s.accounts.insert(a, x),
        Item::Validator(a, x) => drop(s.validators.insert(a, x)),
        Item::Delegation(k, x) => drop(s.delegations.insert(k, x)),
        Item::RewardIndex(a, x) => drop(s.v2.reward_index.insert(a, x)),
        Item::DelegIndex(k, x) => drop(s.v2.deleg_index.insert(k, x)),
        Item::Signing(a, x) => drop(s.v2.signing.insert(a, x)),
        Item::Contract(a, x) => {
            storage.entry(a).or_default(); // every contract has a storage, if an empty one
            s.v3.contracts.insert(a, x);
        }
        Item::Code(h, x) => s.v3.code.insert(h, x),
        Item::Storage((c, k), x) => drop(storage.entry(c).or_default().insert(k, x)),
    })?;
    s.v3.storage = storage.into_iter().map(|(c, x)| (c, x.into())).collect();
    if leave {
        let keys = KeyFile::open_read(&file.key_path(), meta.keys)?.reader()?;
        let tree = |_, view| file.tree(meta.height, view, vec![]);
        attach(
            &mut s,
            file,
            file.views(&ON_DISK)?,
            tree,
            keys,
            meta.balances,
        );
    } else if s.accounts.balances() != meta.balances {
        return Err(StateErr::Damaged("sum of balances".into()));
    }
    let (parent_root, parent_active) = parent.open(&s.validators)?;
    Ok(Some(Loaded {
        height: meta.height,
        root: state_root(&s),
        state: s,
        parent_root,
        parent_active,
        keys: meta.keys,
        balances: meta.balances,
    }))
}

/// One stored entry, decoded and checked.
enum Item {
    Account(Address, Account),
    Validator(Address, ValInfo),
    Delegation((Address, Address), u64),
    RewardIndex(Address, u128),
    DelegIndex((Address, Address), u128),
    Signing(Address, SignWindow),
    Contract(Address, crate::vm::ContractInfo),
    Code(Hash, std::sync::Arc<Vec<u8>>),
    Storage((Address, Vec<u8>), Vec<u8>),
}

/// Read every record of the stored state, check it, and hand each entry to `f`. Returns the number of
/// entries in each tree. `leave`: skip the trees that stay on disk.
fn read_all(
    file: &StateFile,
    meta: &StateMeta,
    leave: bool,
    mut f: impl FnMut(Item),
) -> Result<[u64; 9], StateErr> {
    fn map<K: Serialize + DeserializeOwned, V: DeserializeOwned + Leaf>(
        t: u8,
        k: &Hash,
        e: &Entry,
    ) -> Result<(K, V), StateErr> {
        read::<K, V>(t, k, e, |v| v.leaf_bytes())
    }
    let mut keys = KeyFile::open_read(&file.key_path(), meta.keys)?;
    let mut used = HashSet::new();
    let mut entries = [0; 9];
    let views: Vec<View> = file.views(&TAGS)?;
    for (i, view) in views.iter().enumerate() {
        if leave && ON_DISK.contains(&TAGS[i]) {
            continue;
        }
        entries[i] = view.verify(|k, e| {
            let item = match TAGS[i] {
                ACCOUNTS_TAG => {
                    let r = AccountRec::from_entry(k, e)?;
                    let pk = match r.key {
                        Some(i) if !used.insert(i) => {
                            return Err(StateErr::Damaged(format!(
                                "two accounts use public key {i}"
                            )));
                        }
                        Some(i) => Some(keys.get(i, &r.address)?),
                        None => None,
                    };
                    let (balance, nonce) = (r.balance, r.nonce);
                    Item::Account(r.address, Account { balance, nonce, pk })
                }
                t @ 2 => map(t, k, e).map(|(k, v)| Item::Validator(k, v))?,
                t @ 3 => map(t, k, e).map(|(k, v)| Item::Delegation(k, v))?,
                t @ 4 => map(t, k, e).map(|(k, v)| Item::RewardIndex(k, v))?,
                t @ 5 => map(t, k, e).map(|(k, v)| Item::DelegIndex(k, v))?,
                t @ 6 => map(t, k, e).map(|(k, v)| Item::Signing(k, v))?,
                t @ 7 => map(t, k, e).map(|(k, v)| Item::Contract(k, v))?,
                t @ 8 => {
                    // the tree commits to code by its hash alone
                    let (h, code) = map::<Hash, std::sync::Arc<Vec<u8>>>(t, k, e)?;
                    if sha3(&code) != h {
                        return Err(StateErr::Damaged(format!(
                            "contract code {} is not what its hash says",
                            hex::encode(&h[..8])
                        )));
                    }
                    Item::Code(h, code)
                }
                t => read(t, k, e, Vec::clone).map(|(k, v)| Item::Storage(k, v))?,
            };
            f(item);
            Ok(())
        })?;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{SignWindow, Unbond, ValInfo};
    use crate::vm::ContractInfo;

    fn pk(i: u64) -> Vec<u8> {
        (0..61)
            .flat_map(|j| sha3(&(i * 100 + j).to_le_bytes()))
            .collect()
    }
    fn addr(i: u64) -> Address {
        crate::crypto::address_of(&pk(i))
    }
    fn store(d: &std::path::Path) -> Arc<StateFile> {
        Arc::new(StateFile::open(d).unwrap())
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
            // every key there can be, since storage on disk cannot be listed
            let keys: Vec<Vec<u8>> = (0..80u64).map(|k| k.to_le_bytes()[..2].to_vec()).collect();
            let mut st = s.v3.storage.take(&c);
            for k in &keys {
                Arc::make_mut(&mut st).remove(k);
            }
            s.v3.storage.put_back(c, st, &keys);
            if !s.v3.storage.is_on_disk() {
                s.v3.storage.take(&c); // as a failed deploy does: no empty storage is left behind
            }
            s.v3.contracts.remove(&c);
        }
    }

    fn check(s: &StateFile, st: &State, h: u64) {
        let v = verify(s).unwrap().unwrap();
        assert_eq!((v.height, v.root), (h, state_root(st)));
        let entries: usize = st.v3.storage.iter().map(|(_, x)| x.len()).sum();
        assert_eq!(v.entries[0], st.accounts.len() as u64);
        assert_eq!(v.entries[7], st.v3.code.len() as u64);
        assert_eq!(v.entries[8], entries as u64);
    }

    /// What a restart would start from is the state in memory, and the validators before it.
    fn check_load(s: &StateFile, before: &State, st: &State, h: u64) {
        let l = load(s).unwrap().unwrap();
        assert_eq!(l.height, h);
        assert!(l.state == *st, "loaded state differs at {h}");
        assert_eq!(
            (l.root, l.parent_root),
            (state_root(st), state_root(before))
        );
        assert_eq!(l.parent_active, before.active_set());
        assert_eq!(verify(s).unwrap().unwrap().parent_root, Some(l.parent_root));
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
        let (mut m, what) = Mirror::open(&s, None, &now, 10).unwrap();
        assert!(what.contains("none stored yet"), "{what}");
        check(&s, &now, 10);
        assert!(load(&s).is_err(), "nothing proves the validators before it");
        for h in 11..90u64 {
            let before = now.clone();
            mutate(&mut now, &mut r, h);
            m.step(&before, &now, h, &state_root(&now)).unwrap();
            m.flush().unwrap();
            assert_eq!(m.written, h);
            check_load(&s, &before, &now, h);
            if h % 7 == 0 {
                check(&s, &now, h);
                // stop and start: nothing is written again
                drop((m, s));
                s = store(&d);
                let what;
                (m, what) = Mirror::open(&s, None, &now, h).unwrap();
                assert!(what.contains("up to date"), "{what}");
            }
        }
        check(&s, &now, 89);
        // a block that changes nothing in the trees
        m.step(&now, &now, 90, &state_root(&now)).unwrap();
        let b = m.waiting.as_ref().unwrap();
        assert!(b.trees.iter().all(|t| t.is_noop()));
        m.flush().unwrap();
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
        m.step(&before, &now, 91, &state_root(&now)).unwrap();
        drop((m, s));
        s = store(&d);
        let (m2, what) = Mirror::open(&s, None, &before, 90).unwrap();
        assert!(what.contains("up to date"), "{what}");
        drop(m2);
        // blocks executed again after a crash, several at once: only what changed is written
        let l = load(&s).unwrap().unwrap();
        let (mut far, mut last) = (before.clone(), before.clone());
        for h in 91..=95 {
            last = far.clone();
            mutate(&mut far, &mut r, h);
        }
        let (_, what) = Mirror::resume(&s, &l, Some(&last), &far, 95).unwrap();
        assert!(what.contains("brought up from block 90"), "{what}");
        check(&s, &far, 95);
        check_load(&s, &last, &far, 95);
        drop(Mirror::open(&s, None, &before, 90).unwrap());
        // the chain is elsewhere than the stored state: written again
        let (mut m, what) = Mirror::open(&s, Some(&before), &now, 91).unwrap();
        assert!(what.contains("is of block 90"), "{what}");
        check(&s, &now, 91);
        check_load(&s, &before, &now, 91);
        // a record of the state before that was changed is not believed, or gives another root
        let good = s.meta().unwrap().unwrap();
        for i in 0..4 {
            let mut m = good.clone();
            let p = m.parent.as_mut().unwrap();
            match i {
                0 => p.trees[1][0] ^= 1,
                1 => p.trees[5][0] ^= 1,
                2 => p.rest[0] ^= 1,
                _ => p.undo.push((addr(2), None)),
            }
            s.write([], Some(&m)).unwrap();
            if let Ok(l) = load(&s) {
                assert_ne!(l.unwrap().parent_root, state_root(&before), "case {i}");
            }
        }
        // one that v0.21.3 wrote is not damage, and is not used: it is written again. A cut one is damage
        for parent in [good.parent.clone(), None] {
            let old = crate::statefile::MetaV0213 {
                height: good.height,
                keys: good.keys,
                rest: good.rest.clone(),
                parent,
            };
            let old = crate::codec::to_vec(&old).unwrap();
            s.put_raw_meta(&old[..old.len() - 1]);
            assert!(s.meta().is_err() && !s.older());
            s.put_raw_meta(&old);
            assert!(s.older() && s.meta().unwrap().is_none());
            assert!(load(&s).unwrap().is_none() && verify(&s).unwrap().is_none());
            let (_, what) = Mirror::open(&s, Some(&before), &now, 91).unwrap();
            assert!(what.contains("layout of v0.21.3"), "{what}");
            assert_eq!(s.meta().unwrap().unwrap().height, 91);
            check_load(&s, &before, &now, 91);
        }
        s.write([], Some(&good)).unwrap();
        check_load(&s, &before, &now, 91);
        // a skipped block and a header with another root are refused
        assert!(m.step(&now, &now, 93, &state_root(&now)).is_err());
        let e = m.step(&now, &now, 92, &[1; 32]).err().unwrap();
        assert!(e.to_string().contains("differs from the header"), "{e}");
        // one wrong entry on disk, in each tree in turn: the next block sees another root, and the
        // next start writes the state again
        for (i, tag) in TAGS.into_iter().enumerate() {
            let v = s.views(&[tag]).unwrap().remove(0);
            let bad = Updates::from([([tag; 32], Some(([1; 32], vec![1])))]);
            s.write([(tag, &statedb::apply(&v, &bad).unwrap())], None)
                .unwrap();
            let e = m.step(&now, &now, 92, &state_root(&now)).err().unwrap();
            assert!(
                e.to_string().contains(&format!("root of {}", NAMES[i])),
                "{e}"
            );
            assert!(verify(&s).is_err());
            let what;
            (m, what) = Mirror::open(&s, Some(&before), &now, 91).unwrap();
            assert!(what.contains("another root"), "{what}");
            check(&s, &now, 91);
        }
        // code whose hash is not its name: only the code itself shows it
        let v = s.views(&[8]).unwrap().remove(0);
        let (h, _) = now.v3.code.iter().next().unwrap();
        let bad = entry(h, &Arc::new(vec![7u8; 300]), &[]);
        let ups = Updates::from([(tree_key(8, h), Some(bad))]);
        s.write([(8, &statedb::apply(&v, &ups).unwrap())], None)
            .unwrap();
        let e = verify(&s).err().unwrap().to_string();
        assert!(e.contains("not what its hash says"), "{e}");
        // a damaged key file is found by verify, which leaves it alone
        s.reset().unwrap();
        drop(Mirror::open(&s, Some(&before), &now, 91).unwrap());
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

    /// Blocks collected in memory and written by the other thread, a few at a time: at every moment the state
    /// on disk is exactly the one after some earlier block, and a restart from it gets to the newest.
    #[test]
    fn blocks_written_together_by_another_thread() {
        use std::sync::atomic::Ordering::SeqCst;
        let d = std::env::temp_dir().join(format!("qchain-mirror-batch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = store(&d);
        let (mut states, mut r) = (vec![State::default()], Rng(11));
        let last = if cfg!(debug_assertions) { 100 } else { 300 }; // about a second a block unoptimised
        for h in 1..=last {
            let mut x = states[h - 1].clone();
            mutate(&mut x, &mut r, h as u64);
            states.push(x);
        }
        let (mut m, _) = Mirror::open(&s, Some(&states[0]), &states[1], 1).unwrap();
        let (mut h, mut partly, mut busy) = (1usize, 0, 0);
        while h < last {
            m.flush_blocks = 1 + r.below(9);
            for _ in 0..r.below(25) {
                if h == last {
                    break;
                }
                h += 1;
                // in half of the cases the disk is busy: blocks go on with nothing of the batch written
                m.hold.store(r.below(2) == 0, SeqCst);
                m.step(
                    &states[h - 1],
                    &states[h],
                    h as u64,
                    &state_root(&states[h]),
                )
                .unwrap();
                assert!(m.height - m.written <= MAX_LAG);
                // the next block is computed on top of a write that may not have begun
                busy += (m.writing.is_some() && m.waiting.is_some()) as u32;
            }
            m.hold.store(false, SeqCst);
            // stop here, with anything between nothing and everything written
            drop((m, s));
            s = store(&d);
            let l = load(&s).unwrap().unwrap();
            let on = l.height as usize;
            assert!(on <= h && h - on <= MAX_LAG as usize);
            check(&s, &states[on], on as u64);
            check_load(&s, &states[on - 1], &states[on], on as u64);
            partly += (on < h) as u32;
            (m, _) = Mirror::resume(&s, &l, Some(&states[h - 1]), &states[h], h as u64).unwrap();
            assert_eq!((m.height, m.written), (h as u64, h as u64));
            check_load(&s, &states[h - 1], &states[h], h as u64);
        }
        assert!(
            partly as usize >= last / 60,
            "stopped {partly} times with blocks not written"
        );
        assert!(
            busy as usize >= last / 15,
            "{busy} blocks came while the writer was busy"
        );
        // a writer that is held up: blocks go on until too much is waiting, then the next one waits
        m.flush_blocks = 2;
        let mut x = states[last].clone();
        let last = last as u64;
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut wait = Some(wait);
        let full = last + MAX_LAG;
        for h in last + 1..=full {
            let before = x.clone();
            mutate(&mut x, &mut r, h);
            if h == full {
                // well after this block has been computed and has begun to wait
                let (go, after) = (go.clone(), m.times.slowest * 2 + Duration::from_millis(200));
                std::thread::spawn(move || {
                    std::thread::sleep(after);
                    go.send(()).unwrap();
                });
            }
            m.step(&before, &x, h, &state_root(&x)).unwrap();
            if h == last + 2 {
                // the write that has begun, but it finishes only when told
                let ((b, t), wait) = (m.writing.take().unwrap(), wait.take().unwrap());
                let held = move || {
                    wait.recv().unwrap();
                    t.join().unwrap()
                };
                m.writing = Some((b, std::thread::spawn(held)));
            }
            if h < full {
                assert_eq!((m.written, m.times.waited), (last, Duration::ZERO));
            }
        }
        assert_eq!(m.written, last + 2);
        assert!(m.times.waited >= Duration::from_millis(100));
        m.flush().unwrap();
        check(&s, &x, full);
        // a disk that fails: the error comes with a later block, not silently
        let before = x.clone();
        mutate(&mut x, &mut r, full + 1);
        let h = m.height + 1;
        m.step(&before, &x, h, &state_root(&x)).unwrap();
        let b = m.waiting.take().unwrap();
        let fail = std::thread::spawn(|| Err(StateErr::Io("disk full".into())));
        m.writing = Some((Arc::new(b), fail));
        let e = m.flush().err().unwrap();
        assert!(e.to_string().contains("disk full"), "{e}");
        drop((m, s));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The same blocks with the accounts in memory and with the accounts on disk: same roots, same accounts,
    /// whatever the writer has written; proposals dropped, old states still readable, restarts.
    #[test]
    fn accounts_on_disk_are_the_ones_in_memory() {
        use std::sync::atomic::Ordering::SeqCst;
        let d = std::env::temp_dir().join(format!("qchain-low-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = store(&d);
        let (mut mem, mut r) = (State::default(), Rng(77));
        for h in 1..=20 {
            mutate(&mut mem, &mut r, h);
        }
        let addrs: Vec<Address> = (0..330).map(addr).collect(); // some never exist
        let same = |low: &State, mem: &State, r: &mut Rng| {
            assert_eq!(state_root(low), state_root(mem));
            assert_eq!(low.accounts.len(), mem.accounts.len());
            assert_eq!(low.accounts.balances(), mem.accounts.balances());
            for _ in 0..40 {
                let a = &addrs[r.below(330) as usize];
                assert_eq!(low.accounts.get(a), mem.accounts.get(a));
            }
        };
        let genesis = mem.clone();
        mutate(&mut mem, &mut r, 21);
        let (mut m, _) = Mirror::open(&s, Some(&genesis), &mem, 21).unwrap();
        let mut low = mem.clone();
        m.put_on_disk(&mut low).unwrap();
        let mut old: Vec<(State, State)> = vec![];
        let last = if cfg!(debug_assertions) { 60 } else { 250 };
        for h in 22..=last {
            m.flush_blocks = 1 + r.below(5);
            m.hold.store(r.below(2) == 0, SeqCst);
            // a proposal that is executed and dropped
            let seed = r.next();
            let (mut a, mut b) = (low.clone(), mem.clone());
            mutate(&mut a, &mut Rng(seed), h);
            mutate(&mut b, &mut Rng(seed), h);
            same(&a, &b, &mut r);
            // the block
            let (low_before, seed) = (low.clone(), r.next());
            mutate(&mut low, &mut Rng(seed), h);
            mutate(&mut mem, &mut Rng(seed), h);
            same(&low, &mem, &mut r);
            m.step(&low_before, &low, h, &state_root(&mem)).unwrap();
            m.put_on_disk(&mut low).unwrap();
            assert!(low.accounts.base().is_some());
            same(&low, &mem, &mut r);
            old.push((low.clone(), mem.clone()));
            if old.len() > 12 {
                let (l, x) = old.remove(0);
                same(&l, &x, &mut r); // a state 12 blocks old, long since written over
            }
            if h % 9 == 0 {
                assert_eq!(low.accounts.load_all().unwrap(), mem.accounts);
                assert!(
                    low.accounts
                        .load_all()
                        .unwrap()
                        .iter()
                        .eq(mem.accounts.iter())
                );
                // stop with some blocks not written, and start from what is there
                m.hold.store(false, SeqCst);
                m.flush().unwrap();
                old.clear();
                drop((m, low, low_before, a, s));
                s = store(&d);
                let l = load_small(&s).unwrap().unwrap();
                assert_eq!((l.height, l.root), (h, state_root(&mem)));
                same(&l.state, &mem, &mut r);
                (m, _) = Mirror::resume(&s, &l, None, &l.state, h).unwrap();
                low = l.state.clone();
                m.put_on_disk(&mut low).unwrap();
            }
        }
        m.hold.store(false, SeqCst);
        m.flush().unwrap();
        check(&s, &mem, last);
        // several blocks executed on a loaded state before they are written, as after a crash
        let l = load_small(&s).unwrap().unwrap();
        let (mut far, mut before) = (l.state.clone(), l.state.clone());
        for h in last + 1..=last + 4 {
            before = far.clone();
            let seed = r.next();
            mutate(&mut far, &mut Rng(seed), h);
            mutate(&mut mem, &mut Rng(seed), h);
        }
        same(&far, &mem, &mut r);
        drop(m);
        let (m, _) = Mirror::resume(&s, &l, Some(&before), &far, last + 4).unwrap();
        m.put_on_disk(&mut far).unwrap();
        same(&far, &mem, &mut r);
        check(&s, &mem, last + 4);
        // an account changed on disk: reading it stops the node, it is not believed
        let who = *mem.accounts.keys().next().unwrap();
        let v = s.views(&[ACCOUNTS_TAG]).unwrap().remove(0);
        let x = AccountRec {
            address: who,
            balance: 1 << 40,
            nonce: 0,
            key: None,
        };
        let e = statedb::apply(
            &v,
            &Updates::from([(AccountRec::tree_key(&who), Some(x.entry()))]),
        )
        .unwrap();
        s.write([(ACCOUNTS_TAG, &e)], None).unwrap();
        let l = load_small(&s).unwrap().unwrap();
        assert_ne!(
            l.root,
            state_root(&mem),
            "the header's root would not match"
        );
        assert_eq!(
            far.accounts.get(&who),
            mem.accounts.get(&who),
            "the old view is untouched"
        );
        drop((m, far, l, s));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Damage of any kind anywhere in the files: whatever is still read is right, everything else is an error
    /// or stops the node (a panic in tests). Never a wrong account, entry or root.
    #[test]
    fn a_broken_file_never_gives_a_wrong_state() {
        let d = std::env::temp_dir().join(format!("qchain-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (mut mem, mut r) = (State::default(), Rng(3));
        for h in 1..=40 {
            mutate(&mut mem, &mut r, h);
        }
        let before = mem.clone();
        mutate(&mut mem, &mut r, 41);
        let s = store(&d);
        drop(Mirror::open(&s, Some(&before), &mem, 41).unwrap());
        drop(s);
        let read = |f: &str| std::fs::read(d.join(f)).unwrap();
        let (trees, keys) = (read(crate::statefile::FILE), read(KEY_FILE));
        let mut next = mem.clone();
        mutate(&mut next, &mut Rng(99), 42);
        // open, load, read everything, and write one more block
        let use_it = |dir: &std::path::Path| -> Result<(), StateErr> {
            let s = Arc::new(StateFile::open(dir)?);
            let Some(l) = load_small(&s)? else {
                return Err(StateErr::Damaged("nothing stored".into()));
            };
            if (l.height, l.root) != (41, state_root(&mem)) || l.parent_root != state_root(&before)
            {
                return Err(StateErr::Damaged("not the block's root".into())); // as `check_loaded`
            }
            for i in 0..330 {
                assert_eq!(
                    l.state.accounts.get(&addr(i)),
                    mem.accounts.get(&addr(i)),
                    "WRONG"
                );
            }
            for (c, st) in mem.v3.storage.iter() {
                let on = l.state.v3.storage.get(c).unwrap();
                for k in 0..90u64 {
                    let k = k.to_le_bytes()[..2].to_vec();
                    assert_eq!(on.get(&k), st.get(&k), "WRONG");
                }
            }
            for (h, c) in mem.v3.code.iter() {
                assert_eq!(l.state.v3.code.get(h).as_ref(), Some(c), "WRONG");
            }
            let (mut m, _) = Mirror::resume(&s, &l, None, &l.state, 41)?;
            let mut low = l.state.clone();
            mutate(&mut low, &mut Rng(99), 42);
            assert_eq!(state_root(&low), state_root(&next), "WRONG");
            m.step(&l.state, &low, 42, &state_root(&next))?;
            m.flush()?;
            m.put_on_disk(&mut low)?;
            assert_eq!(state_root(&low), state_root(&next), "WRONG");
            Ok(())
        };
        let (mut fine, mut errors, mut stopped) = (0, 0, 0);
        let cases = if cfg!(debug_assertions) { 40 } else { 400 };
        for case in 0..=cases {
            let x = d.join(format!("case{case}"));
            std::fs::create_dir_all(&x).unwrap();
            let (mut t, mut k) = (trees.clone(), keys.clone());
            let n = t.len() as u64;
            match (case, case % 8) {
                (0, _) => {} // not damaged at all
                (_, 0) => t.truncate(r.below(n) as usize),
                (_, 1) => {
                    let (a, len) = (r.below(n) as usize, 1 + r.below(20_000) as usize);
                    let end = (a + len).min(t.len());
                    t[a..end].fill(0);
                }
                (_, 2) => {
                    // a page put where another belongs, as a lost or misdirected write
                    let (a, b) = (r.below(n / 4096) as usize, r.below(n / 4096) as usize);
                    let page = t[a * 4096..(a + 1) * 4096].to_vec();
                    t[b * 4096..(b + 1) * 4096].copy_from_slice(&page);
                }
                (_, 3) => {
                    let i = r.below(k.len() as u64) as usize;
                    k[i] ^= 1 << r.below(8);
                }
                (_, w) => {
                    for _ in 0..[1, 5, 50, 500][w as usize - 4] {
                        let i = r.below(n) as usize;
                        t[i] ^= 1 << r.below(8);
                    }
                }
            }
            std::fs::write(x.join(crate::statefile::FILE), &t).unwrap();
            std::fs::write(x.join(KEY_FILE), &k).unwrap();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| use_it(&x))) {
                Ok(Ok(())) => fine += 1,
                Ok(Err(_)) => errors += 1,
                Err(e) => {
                    let what = (e.downcast_ref::<String>().cloned()).unwrap_or_default();
                    assert!(
                        what.contains("damaged") && !what.contains("WRONG"),
                        "case {case}: {what}"
                    );
                    assert!(
                        x.join(crate::treebase::DAMAGED).exists(),
                        "case {case}: no marker"
                    );
                    stopped += 1;
                }
            }
            assert!(case > 0 || fine == 1, "undamaged files must work");
            let _ = std::fs::remove_dir_all(&x);
        }
        println!("fine {fine}, errors {errors}, stopped {stopped}");
        assert!(fine > 1 && errors > 0 && stopped > 0);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
