//! Contracts' storage: all in memory, or on disk with only the changed entries in memory (`--low-memory`,
//! as `accounts` for accounts).
//!
//! `StorageMap` is one Merkle tree over every (contract, key): tree key `tree_key(9, (contract, key))`, leaf
//! value the stored bytes. `Storage` is one contract's part, taken out while the contract runs.
use crate::crypto::{Address, Hash, sha3};
use crate::mirror::{STORAGE_TAG, entry, read};
use crate::smt::{Cache, Smt, ser_map, tree_key};
use crate::statedb::Changes;
use crate::treebase::{TreeBase, stop};
use imbl::{OrdMap, OrdSet};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::Error};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// A contract's key-value storage. Persistent (structure-sharing), so the copy made when a contract
/// first writes in a block costs O(log n), not the whole storage. Encodes as a `BTreeMap`.
#[derive(Clone, Default)]
pub struct Storage {
    /// every entry, or over a base the ones written since
    mem: OrdMap<Vec<u8>, Vec<u8>>,
    disk: Option<Below>,
}
#[derive(Clone)]
struct Below {
    base: Arc<TreeBase>,
    contract: Address,
    /// keys removed since
    gone: OrdSet<Vec<u8>>,
}

impl Storage {
    fn on(base: &Arc<TreeBase>, contract: Address) -> Storage {
        Storage {
            mem: OrdMap::new(),
            disk: Some(Below {
                base: base.clone(),
                contract,
                gone: OrdSet::new(),
            }),
        }
    }
    pub fn get(&self, k: &Vec<u8>) -> Option<Vec<u8>> {
        match (self.mem.get(k), &self.disk) {
            (Some(v), _) => Some(v.clone()),
            (None, Some(d)) if !d.gone.contains(k) => {
                let tk = tree_key(STORAGE_TAG, &(&d.contract, k));
                let e = d.base.get(&tk)?;
                let r = read::<(Address, Vec<u8>), Vec<u8>>(STORAGE_TAG, &tk, &e, Vec::clone);
                Some(r.unwrap_or_else(|e| stop(d.base.dir(), &e)).1)
            }
            _ => None,
        }
    }
    /// Returns the value before.
    pub fn insert(&mut self, k: Vec<u8>, v: Vec<u8>) -> Option<Vec<u8>> {
        let old = self.get(&k);
        if let Some(d) = &mut self.disk {
            d.gone.remove(&k);
        }
        self.mem.insert(k, v);
        old
    }
    /// Returns the value before.
    pub fn remove(&mut self, k: &Vec<u8>) -> Option<Vec<u8>> {
        let old = self.get(k);
        self.mem.remove(k);
        if let Some(d) = &mut self.disk {
            d.gone.insert(k.clone());
        }
        old
    }
    fn unchanged(&self) -> bool {
        self.mem.is_empty() && self.disk.as_ref().is_none_or(|d| d.gone.is_empty())
    }
    fn all(&self) -> &OrdMap<Vec<u8>, Vec<u8>> {
        assert!(
            self.disk.is_none(),
            "a contract's whole storage asked for, but it is on disk"
        );
        &self.mem
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Vec<u8>, &Vec<u8>)> {
        self.all().iter()
    }
    pub fn keys(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.all().keys()
    }
    pub fn len(&self) -> usize {
        self.all().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
impl FromIterator<(Vec<u8>, Vec<u8>)> for Storage {
    fn from_iter<I: IntoIterator<Item = (Vec<u8>, Vec<u8>)>>(it: I) -> Self {
        Storage {
            mem: it.into_iter().collect(),
            disk: None,
        }
    }
}
impl PartialEq for Storage {
    fn eq(&self, o: &Self) -> bool {
        self.all() == o.all()
    }
}
impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.disk.is_some() {
            f.write_str("on disk, written: ")?;
        }
        self.mem.fmt(f)
    }
}
impl Serialize for Storage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.disk {
            None => ser_map(self.mem.len(), self.mem.iter(), s),
            Some(_) => Err(S::Error::custom("the storage is on disk")),
        }
    }
}
impl<'de> Deserialize<'de> for Storage {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        BTreeMap::<Vec<u8>, Vec<u8>>::deserialize(d).map(|m| m.into_iter().collect())
    }
}

/// A changed storage entry: contract, key, value now.
pub type StorageChange<'a> = (&'a Address, &'a Vec<u8>, Option<&'a Vec<u8>>);

/// See the module documentation. Storage is changed inside the VM, so in memory the changed keys are
/// reported by the caller (`put_back`) instead of being tracked here.
pub struct StorageMap {
    /// every contract's storage, or over a base the ones written to
    map: OrdMap<Address, Arc<Storage>>,
    cache: Mutex<Cache<(Address, Vec<u8>)>>,
    disk: Option<OnDisk>,
}
struct OnDisk {
    base: Arc<TreeBase>,
    /// what was written, as changes of the tree, once computed; they hold the root
    root: Mutex<Option<Arc<Changes>>>,
}

impl StorageMap {
    pub fn on(base: Arc<TreeBase>) -> StorageMap {
        StorageMap {
            disk: Some(OnDisk {
                base,
                root: Mutex::new(None),
            }),
            ..Default::default()
        }
    }
    pub fn is_on_disk(&self) -> bool {
        self.disk.is_some()
    }
    pub fn get(&self, c: &Address) -> Option<Arc<Storage>> {
        match (self.map.get(c), &self.disk) {
            (Some(s), _) => Some(s.clone()),
            (None, Some(d)) => Some(Arc::new(Storage::on(&d.base, *c))),
            (None, None) => None,
        }
    }
    fn all(&self) -> &OrdMap<Address, Arc<Storage>> {
        assert!(
            self.disk.is_none(),
            "all contract storage asked for, but it is on disk"
        );
        &self.map
    }
    pub fn contains_key(&self, c: &Address) -> bool {
        self.all().contains_key(c)
    }
    pub fn len(&self) -> usize {
        self.all().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Address, &Arc<Storage>)> {
        self.all().iter()
    }
    /// (contract, key) pairs whose value differs from `old`, with the value here (`None`: only `old` has
    /// it). As `TMap::changed_since`, parts the two share are skipped. With a base: what was written since
    /// it, and it must be the storage of `old`.
    pub fn changed_since<'a>(&'a self, old: &'a Self) -> Vec<StorageChange<'a>> {
        use imbl::ordmap::DiffItem;
        if let Some(d) = &self.disk {
            let same = |o: &OnDisk| Arc::ptr_eq(&o.base, &d.base);
            assert!(
                old.disk.as_ref().is_some_and(same) && old.map.is_empty(),
                "changes asked for since another state than the base"
            );
            return self.written();
        }
        let mut out = vec![];
        for d in old.all().diff(&self.map) {
            let (c, was, now) = match d {
                DiffItem::Add(c, now) => (c, None, Some(now)),
                DiffItem::Update {
                    old: (_, was),
                    new: (c, now),
                } => (c, Some(was), Some(now)),
                DiffItem::Remove(c, was) => (c, Some(was), None),
            };
            match (was, now) {
                (Some(was), Some(now)) => out.extend(was.all().diff(now.all()).map(|d| match d {
                    DiffItem::Add(k, v) => (c, k, Some(v)),
                    DiffItem::Update { new: (k, v), .. } => (c, k, Some(v)),
                    DiffItem::Remove(k, _) => (c, k, None),
                })),
                (None, Some(now)) => out.extend(now.iter().map(|(k, v)| (c, k, Some(v)))),
                (Some(was), None) => out.extend(was.keys().map(|k| (c, k, None))),
                (None, None) => {}
            }
        }
        out
    }
    /// With a base: what was written over it.
    fn written(&self) -> Vec<StorageChange<'_>> {
        let mut out = vec![];
        for (c, s) in self.map.iter() {
            out.extend(s.mem.iter().map(|(k, v)| (c, k, Some(v))));
            let gone = s.disk.iter().flat_map(|d| d.gone.iter());
            out.extend(gone.map(|k| (c, k, None)));
        }
        out
    }
    /// Take a contract's storage out to run it (no change recorded).
    pub fn take(&mut self, c: &Address) -> Arc<Storage> {
        if let Some(d) = &mut self.disk {
            *d.root.get_mut().unwrap() = None;
            let s = self.map.remove(c);
            return s.unwrap_or_else(|| Arc::new(Storage::on(&d.base, *c)));
        }
        self.map.remove(c).unwrap_or_default()
    }
    /// Put a contract's storage back after a run that changed the keys in `changed`.
    pub fn put_back<'a>(
        &mut self,
        c: Address,
        mut s: Arc<Storage>,
        changed: impl IntoIterator<Item = &'a Vec<u8>>,
    ) {
        if let Some(d) = &mut self.disk {
            *d.root.get_mut().unwrap() = None;
            if s.disk.is_none() {
                // a new contract's: over the base like the others (which has nothing of it)
                let mut on = Storage::on(&d.base, c);
                on.mem = s.mem.clone();
                s = Arc::new(on);
            }
            if s.unchanged() {
                self.map.remove(&c); // it was only read
            } else {
                self.map.insert(c, s);
            }
            return;
        }
        let dirty = &mut self.cache.get_mut().unwrap().dirty;
        for k in changed {
            dirty.insert((c, k.clone()));
        }
        self.map.insert(c, s);
    }
    /// With a base: the height it is of, and what was written over it as changes of the tree.
    pub fn changes(&self) -> Option<(u64, Arc<Changes>)> {
        let d = self.disk.as_ref()?;
        let mut done = d.root.lock().unwrap();
        let c = done.get_or_insert_with(|| {
            let ups = self.written().into_iter().map(|(c, k, v)| {
                let key = (c, k);
                (tree_key(STORAGE_TAG, &key), v.map(|v| entry(&key, v, v)))
            });
            Arc::new(d.base.changes(&ups.collect()))
        });
        Some((d.base.height, c.clone()))
    }
    pub fn root(&self) -> Hash {
        if let Some((_, c)) = self.changes() {
            return c.root();
        }
        let mut c = self.cache.lock().unwrap();
        if c.stale {
            c.tree = Smt::default();
            c.dirty = keys(&self.map).collect();
            c.stale = false;
        }
        let dirty = std::mem::take(&mut c.dirty);
        if c.tree.is_empty() {
            let leaf = |(a, k): (Address, Vec<u8>)| {
                let v = self.map.get(&a)?.mem.get(&k)?;
                Some((tree_key(STORAGE_TAG, &(a, &k)), sha3(v)))
            };
            c.tree = Smt::build(dirty.into_iter().filter_map(leaf).collect());
            return c.tree.root();
        }
        for (a, k) in dirty {
            let tk = tree_key(STORAGE_TAG, &(a, &k));
            match self.map.get(&a).and_then(|s| s.mem.get(&k)) {
                Some(v) => c.tree.insert(tk, sha3(v)),
                None => {
                    c.tree.remove(&tk);
                }
            }
        }
        c.tree.root()
    }
    /// As `TMap::forget_changes`.
    pub fn forget_changes(&self) {
        let mut c = self.cache.lock().unwrap();
        c.dirty.clear();
        c.stale = true;
    }
    fn from_map(map: OrdMap<Address, Arc<Storage>>) -> Self {
        let dirty = keys(&map).collect();
        StorageMap {
            map,
            cache: Mutex::new(Cache {
                tree: Smt::default(),
                dirty,
                stale: false,
            }),
            disk: None,
        }
    }
}

fn keys(map: &OrdMap<Address, Arc<Storage>>) -> impl Iterator<Item = (Address, Vec<u8>)> + '_ {
    map.iter()
        .flat_map(|(a, s)| s.keys().map(move |k| (*a, k.clone())))
}

impl FromIterator<(Address, Arc<Storage>)> for StorageMap {
    fn from_iter<I: IntoIterator<Item = (Address, Arc<Storage>)>>(it: I) -> Self {
        Self::from_map(it.into_iter().collect())
    }
}
impl std::ops::Index<&Address> for StorageMap {
    type Output = Arc<Storage>;
    fn index(&self, c: &Address) -> &Self::Output {
        &self.all()[c]
    }
}
impl Clone for StorageMap {
    fn clone(&self) -> Self {
        let c = self.cache.lock().unwrap();
        StorageMap {
            map: self.map.clone(),
            cache: Mutex::new(Cache {
                tree: c.tree.clone(),
                dirty: c.dirty.clone(),
                stale: c.stale,
            }),
            disk: self.disk.as_ref().map(|d| OnDisk {
                base: d.base.clone(),
                root: Mutex::new(d.root.lock().unwrap().clone()),
            }),
        }
    }
}
impl Default for StorageMap {
    fn default() -> Self {
        Self::from_map(OrdMap::new())
    }
}
/// With a base on either side: by root, which commits to every entry.
impl PartialEq for StorageMap {
    fn eq(&self, o: &Self) -> bool {
        match (&self.disk, &o.disk) {
            (None, None) => self.map == o.map,
            _ => self.root() == o.root(),
        }
    }
}
impl fmt::Debug for StorageMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.map.fmt(f)
    }
}
impl Serialize for StorageMap {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.disk {
            None => ser_map(self.map.len(), self.map.iter(), s),
            Some(_) => Err(S::Error::custom("the storage is on disk")),
        }
    }
}
impl<'de> Deserialize<'de> for StorageMap {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        BTreeMap::<Address, Arc<Storage>>::deserialize(d)
            .map(|m| Self::from_map(m.into_iter().collect()))
    }
}
