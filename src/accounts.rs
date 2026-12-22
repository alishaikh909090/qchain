//! The accounts of a state: all in memory, or on disk with only the changed ones in memory
//! (`--low-memory`, Phase 2 step 5, docs/STORAGE.md).
//!
//! On disk (`Base`) means: the accounts tree as of one block, read through `statedb`. Every account read
//! is checked up to that tree's root, which the node has compared with a finalized block's header, so a
//! damaged file cannot give a wrong balance. An account that is not there has been shown not to be there.
//! Changes go to the map in memory, over the base; when a block is final and handed to the writer
//! (`mirror`), the state gets a new base that includes them and starts with no changes again.
//!
//! What a block does to the accounts, and the root, do not depend on where they are: the tests run both
//! ways side by side.
//!
//! An account that cannot be read is neither "no account" nor an invalid transaction: going on would let this
//! node disagree with the others. The process stops (`stop`), and a damaged file is marked so that the
//! next start writes the state again from the blocks.
use crate::chain::Account;
use crate::crypto::{Address, Hash};
use crate::smt::TMap;
use crate::statedb::{
    self, ACCOUNTS_TAG, AccountRec, Changes, Entry, KeyReader, Layer, Source, StateErr, View,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::Error};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Mem = TMap<Address, Account, ACCOUNTS_TAG>;

/// The accounts after one block, on disk or on their way there. Never changes.
pub struct Base {
    pub height: u64,
    view: View,
    /// changes over the view that may not be written yet, oldest first
    over: Vec<Changes>,
    keys: KeyReader,
    /// sum of all balances
    pub balances: u64,
    dir: PathBuf,
}

impl Base {
    pub fn new(
        dir: &Path,
        height: u64,
        view: View,
        over: Vec<Changes>,
        keys: KeyReader,
        balances: u64,
    ) -> Base {
        Base {
            height,
            view,
            over,
            keys,
            balances,
            dir: dir.into(),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&dyn Source) -> Result<T, StateErr>) -> Result<T, StateErr> {
        fn go<T>(
            under: &dyn Source,
            over: &[Changes],
            f: impl FnOnce(&dyn Source) -> Result<T, StateErr>,
        ) -> Result<T, StateErr> {
            match over {
                [] => f(under),
                [changes, rest @ ..] => {
                    let l = Layer { under, changes };
                    // one more layer each time; there are at most two
                    match rest {
                        [] => f(&l),
                        [changes, ..] => f(&Layer { under: &l, changes }),
                    }
                }
            }
        }
        assert!(self.over.len() <= 2);
        go(&self.view, &self.over, f)
    }

    fn read(&self, s: &dyn Source, a: &Address) -> Result<Option<Account>, StateErr> {
        let k = AccountRec::tree_key(a);
        let Some(e) = statedb::get(s, &k)? else {
            return Ok(None);
        };
        self.account(&k, &e).map(|(_, x)| Some(x))
    }

    fn account(&self, k: &Hash, e: &Entry) -> Result<(Address, Account), StateErr> {
        let r = AccountRec::from_entry(k, e)?;
        let pk = r.key.map(|i| self.keys.get(i, &r.address)).transpose()?;
        let (balance, nonce) = (r.balance, r.nonce);
        Ok((r.address, Account { balance, nonce, pk }))
    }

    fn get(&self, a: &Address) -> Option<Account> {
        self.with(|s| self.read(s, a))
            .unwrap_or_else(|e| stop(&self.dir, &e))
    }

    fn root(&self) -> Hash {
        self.with(|s| statedb::root_hash(s))
            .unwrap_or_else(|e| stop(&self.dir, &e))
    }

    /// The root after `ups`.
    fn root_with(&self, ups: &BTreeMap<Hash, Option<Entry>>) -> Hash {
        self.with(|s| Ok(statedb::apply(s, ups)?.root()))
            .unwrap_or_else(|e| stop(&self.dir, &e))
    }

    fn len(&self) -> usize {
        self.with(|s| Ok(s.root()?.map_or(0, |r| r.count() as usize)))
            .unwrap_or_else(|e| stop(&self.dir, &e))
    }
}

/// Written next to `trees.redb` when a record in it was found to be wrong while the node ran.
pub const DAMAGED: &str = "trees.damaged";

/// Stop the node: the state cannot be read.
pub fn stop(dir: &Path, e: &StateErr) -> ! {
    let bad = matches!(e, StateErr::Damaged(_));
    if bad {
        let _ = std::fs::write(dir.join(DAMAGED), e.to_string());
    }
    if cfg!(test) {
        panic!("{e}");
    }
    eprintln!(
        "FATAL: the state on disk cannot be read: {e}\nThe node stopped so that it does not decide \
         anything from a wrong state. Its blocks are not affected.{}",
        if bad {
            " The next start sets the file aside and writes the state again from the blocks."
        } else {
            ""
        }
    );
    std::process::exit(3);
}

/// Give memory that was freed back to the system. glibc keeps it otherwise, and what a start needs for a
/// moment would count against the node for as long as it runs. Does nothing elsewhere.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: a glibc function without preconditions; it only returns free pages to the system
        unsafe { malloc_trim(0) };
    }
}

struct OnDisk {
    base: Arc<Base>,
    /// accounts of the base that are gone
    gone: imbl::OrdSet<Address>,
    /// the root with the changes, once computed
    root: Mutex<Option<Hash>>,
}

impl Clone for OnDisk {
    fn clone(&self) -> OnDisk {
        OnDisk {
            base: self.base.clone(),
            gone: self.gone.clone(),
            root: Mutex::new(*self.root.lock().unwrap()),
        }
    }
}

/// See the module documentation. Copying is O(1) plus the changes.
#[derive(Clone, Default)]
pub struct Accounts {
    /// every account, or with a base the ones touched since
    mem: Mem,
    disk: Option<OnDisk>,
}

/// `accounts.entry(a)`, as of a map.
pub struct Slot<'a>(&'a mut Accounts, Address);
impl<'a> Slot<'a> {
    pub fn or_default(self) -> &'a mut Account {
        let Slot(m, a) = self;
        m.touch(&a);
        m.mem.entry(a).or_default()
    }
}

impl Accounts {
    pub fn on(base: Arc<Base>) -> Accounts {
        Accounts {
            mem: Mem::default(),
            disk: Some(OnDisk {
                base,
                gone: Default::default(),
                root: Mutex::new(None),
            }),
        }
    }
    pub fn base(&self) -> Option<&Arc<Base>> {
        self.disk.as_ref().map(|d| &d.base)
    }

    /// Before changing `a`: bring it into memory.
    fn touch(&mut self, a: &Address) {
        let Some(d) = &mut self.disk else { return };
        *d.root.get_mut().unwrap() = None;
        if self.mem.contains_key(a) || d.gone.contains(a) {
            d.gone.remove(a); // what follows puts it back, or removes it again
        } else if let Some(x) = d.base.get(a) {
            self.mem.insert(*a, x);
        }
    }

    pub fn get(&self, a: &Address) -> Option<Account> {
        match (self.mem.get(a), &self.disk) {
            (Some(x), _) => Some(x.clone()),
            (None, Some(d)) if !d.gone.contains(a) => d.base.get(a),
            _ => None,
        }
    }
    pub fn entry(&mut self, a: Address) -> Slot<'_> {
        Slot(self, a)
    }
    pub fn get_mut(&mut self, a: &Address) -> Option<&mut Account> {
        if self.disk.as_ref().is_some_and(|d| d.gone.contains(a)) {
            return None;
        }
        self.touch(a);
        if !self.mem.contains_key(a) {
            return None;
        }
        self.mem.get_mut(a)
    }
    pub fn insert(&mut self, a: Address, x: Account) {
        self.touch(&a);
        self.mem.insert(a, x);
    }
    pub fn remove(&mut self, a: &Address) {
        self.touch(a);
        self.mem.remove(a);
        if let Some(d) = &mut self.disk {
            d.gone.insert(*a); // harmless if the base never had it
        }
    }

    /// Entries in memory: every account without a base, the changed ones with it.
    fn all(&self) -> &Mem {
        assert!(
            self.disk.is_none(),
            "all accounts asked for, but they are on disk"
        );
        &self.mem
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Address, &Account)> {
        self.all().iter()
    }
    pub fn keys(&self) -> impl Iterator<Item = &Address> {
        self.all().keys()
    }
    pub fn len(&self) -> usize {
        let Some(d) = &self.disk else {
            return self.mem.len();
        };
        let was = |a: &&Address| d.base.get(a).is_some();
        d.base.len() + self.mem.keys().filter(|a| !was(a)).count()
            - d.gone.iter().filter(was).count()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The sum of all balances.
    pub fn balances(&self) -> u64 {
        let Some(d) = &self.disk else {
            return self.mem.values().map(|a| a.balance).sum();
        };
        let old = |a: &Address| d.base.get(a).map_or(0, |x| x.balance as i128);
        let mut sum = d.base.balances as i128;
        sum += (self.mem.iter())
            .map(|(a, x)| x.balance as i128 - old(a))
            .sum::<i128>();
        sum -= d.gone.iter().map(old).sum::<i128>();
        sum as u64
    }

    pub fn root(&self) -> Hash {
        let Some(d) = &self.disk else {
            return self.mem.root();
        };
        let mut root = d.root.lock().unwrap();
        *root.get_or_insert_with(|| {
            if self.mem.is_empty() && d.gone.is_empty() {
                return d.base.root();
            }
            let mut ups = BTreeMap::new();
            for (a, x) in self.mem.iter() {
                let r = AccountRec {
                    address: *a,
                    balance: x.balance,
                    nonce: x.nonce,
                    // the root commits to whether there is a key, not to where it is stored
                    key: x.pk.is_some().then_some(0),
                };
                ups.insert(AccountRec::tree_key(a), Some(r.entry()));
            }
            ups.extend(d.gone.iter().map(|a| (AccountRec::tree_key(a), None)));
            d.base.root_with(&ups)
        })
    }
    pub fn forget_changes(&self) {
        self.mem.forget_changes();
    }

    /// What to change to get from `old` to these (`None`: gone). With a base: what changed since it, which
    /// must be the accounts of `old`.
    pub fn changed_since(&self, old: &Accounts) -> Vec<(Address, Option<Account>)> {
        match &self.disk {
            None => (self.mem.changed_since(old.all()))
                .map(|(a, x)| (*a, x.cloned()))
                .collect(),
            Some(d) => {
                let same = |o: &OnDisk| Arc::ptr_eq(&o.base, &d.base) && o.gone.is_empty();
                assert!(
                    old.disk.as_ref().is_some_and(same) && old.mem.is_empty(),
                    "changes asked for since another state than the base"
                );
                (self.mem.iter().map(|(a, x)| (*a, Some(x.clone()))))
                    .chain(d.gone.iter().map(|a| (*a, None)))
                    .collect()
            }
        }
    }

    /// Copy everything into memory.
    pub fn load_all(&self) -> Result<Accounts, StateErr> {
        let Some(d) = &self.disk else {
            return Ok(self.clone());
        };
        let mut all = BTreeMap::new();
        d.base.with(|s| {
            statedb::walk(s, &mut |k, e| {
                let (a, x) = d.base.account(k, e)?;
                all.insert(a, x);
                Ok(())
            })
        })?;
        for a in &d.gone {
            all.remove(a);
        }
        all.extend(self.mem.iter().map(|(a, x)| (*a, x.clone())));
        Ok(all.into_iter().collect())
    }
}

impl FromIterator<(Address, Account)> for Accounts {
    fn from_iter<I: IntoIterator<Item = (Address, Account)>>(it: I) -> Self {
        Accounts {
            mem: it.into_iter().collect(),
            disk: None,
        }
    }
}
impl<'a> IntoIterator for &'a Accounts {
    type Item = (&'a Address, &'a Account);
    type IntoIter = <&'a Mem as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.all().into_iter()
    }
}
/// With a base on either side: by root, which commits to every account.
impl PartialEq for Accounts {
    fn eq(&self, o: &Self) -> bool {
        match (&self.disk, &o.disk) {
            (None, None) => self.mem == o.mem,
            _ => self.root() == o.root(),
        }
    }
}
impl std::fmt::Debug for Accounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(d) = &self.disk {
            write!(f, "accounts of block {} on disk, changed: ", d.base.height)?;
        }
        self.mem.fmt(f)
    }
}
impl Serialize for Accounts {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.disk {
            None => self.mem.serialize(s),
            Some(_) => Err(S::Error::custom("the accounts are on disk")),
        }
    }
}
impl<'de> Deserialize<'de> for Accounts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Mem::deserialize(d).map(|mem| Accounts { mem, disk: None })
    }
}
