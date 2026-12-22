//! Incremental commitments for protocol 3 state roots.
//!
//! `Smt` is a Merkle crit-bit tree (a binary PATRICIA trie) over 256-bit keys: leaves hold
//! (key, value hash), and each inner node splits at the first bit where the keys below it differ.
//! For a given set of entries there is exactly one such tree, so its root is a function of the
//! contents alone, whatever order they were inserted in. Nodes are shared (`Arc`) between copies, so
//! copying a tree is O(1) and an update copies only the path it changes: O(depth) hashes, about
//! log2(n) for keys that are hashes.
//!
//! `TMap` is an ordered map that remembers which keys changed since its root was last computed and
//! applies only those to its tree. The map itself is persistent (`imbl::OrdMap`): copies share
//! structure, so copying the state (done for every block and every pending-transaction check) is
//! O(1) and a change copies O(log n) nodes. Every way to change the map goes through a method that records
//! the key, so the tree cannot fall out of step with the map.
//!
//! Hashes (SHA3-256), with `‖` concatenation:
//!   leaf   = SHA3(0x00 ‖ key ‖ value_hash)
//!   inner  = SHA3(0x01 ‖ split bit as u16 BE ‖ left hash ‖ right hash)   (left = bit 0)
//!   root of an empty tree = 32 zero bytes
//! Bit i of a key is bit (7 − i mod 8) of byte i / 8 (most significant first).

use crate::crypto::{Hash, sha3};
use imbl::OrdMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::RangeBounds;
use std::sync::{Arc, Mutex};

enum Node {
    Leaf {
        key: Hash,
        val: Hash,
        hash: Hash,
    },
    Inner {
        bit: u16,
        l: Arc<Node>,
        r: Arc<Node>,
        hash: Hash,
    },
}

impl Node {
    fn hash(&self) -> &Hash {
        match self {
            Node::Leaf { hash, .. } | Node::Inner { hash, .. } => hash,
        }
    }
    fn leaf(key: Hash, val: Hash) -> Arc<Node> {
        let mut m = [0u8; 65];
        m[1..33].copy_from_slice(&key);
        m[33..].copy_from_slice(&val);
        Arc::new(Node::Leaf {
            key,
            val,
            hash: sha3(&m),
        })
    }
    fn inner(bit: u16, l: Arc<Node>, r: Arc<Node>) -> Arc<Node> {
        let mut m = [0u8; 67];
        m[0] = 1;
        m[1..3].copy_from_slice(&bit.to_be_bytes());
        m[3..35].copy_from_slice(l.hash());
        m[35..].copy_from_slice(r.hash());
        Arc::new(Node::Inner {
            bit,
            l,
            r,
            hash: sha3(&m),
        })
    }
}

fn bit(k: &Hash, i: u16) -> bool {
    k[(i / 8) as usize] >> (7 - i % 8) & 1 == 1
}

fn first_diff(a: &Hash, b: &Hash) -> Option<u16> {
    (0..32)
        .find(|&i| a[i] != b[i])
        .map(|i| (i * 8) as u16 + (a[i] ^ b[i]).leading_zeros() as u16)
}

/// Merkle crit-bit tree; see the module documentation.
#[derive(Clone, Default)]
pub struct Smt {
    root: Option<Arc<Node>>,
    len: usize,
}

impl Smt {
    pub fn root(&self) -> Hash {
        self.root.as_ref().map(|n| *n.hash()).unwrap_or([0; 32])
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The value hash stored under `key`.
    pub fn get(&self, key: &Hash) -> Option<Hash> {
        let mut n = self.root.as_ref()?;
        loop {
            match &**n {
                Node::Leaf { key: k, val, .. } => return (k == key).then_some(*val),
                Node::Inner { bit: b, l, r, .. } => n = if bit(key, *b) { r } else { l },
            }
        }
    }

    /// The tree of these entries, built at once: one hash per node instead of one per level for each
    /// entry. The same tree as inserting them one by one (a set of entries has exactly one).
    pub fn build(mut entries: Vec<(Hash, Hash)>) -> Smt {
        entries.sort_unstable();
        assert!(
            entries.windows(2).all(|w| w[0].0 != w[1].0),
            "a key is there twice"
        );
        Smt {
            root: (!entries.is_empty()).then(|| build(&entries)),
            len: entries.len(),
        }
    }

    pub fn insert(&mut self, key: Hash, val: Hash) {
        let Some(root) = &self.root else {
            self.root = Some(Node::leaf(key, val));
            self.len = 1;
            return;
        };
        // the leaf the key would reach decides where the new split goes
        let mut n = root;
        let near = loop {
            match &**n {
                Node::Leaf { key: k, .. } => break *k,
                Node::Inner { bit: b, l, r, .. } => n = if bit(&key, *b) { r } else { l },
            }
        };
        let split = first_diff(&key, &near);
        if split.is_some() {
            self.len += 1;
        }
        self.root = Some(ins(root, key, val, split));
    }

    /// Remove `key`; returns whether it was there.
    pub fn remove(&mut self, key: &Hash) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        match rem(root, key) {
            None => false,
            Some(new) => {
                self.root = new;
                self.len -= 1;
                true
            }
        }
    }
}

/// `split` = first bit where `key` differs from the leaf it reaches (None: the key is present).
fn ins(n: &Arc<Node>, key: Hash, val: Hash, split: Option<u16>) -> Arc<Node> {
    match (&**n, split) {
        (Node::Leaf { .. }, None) => Node::leaf(key, val),
        (Node::Inner { bit: b, l, r, .. }, s) if s.is_none_or(|s| *b < s) => {
            if bit(&key, *b) {
                Node::inner(*b, l.clone(), ins(r, key, val, split))
            } else {
                Node::inner(*b, ins(l, key, val, split), r.clone())
            }
        }
        (_, Some(s)) => {
            let new = Node::leaf(key, val);
            if bit(&key, s) {
                Node::inner(s, n.clone(), new)
            } else {
                Node::inner(s, new, n.clone())
            }
        }
        (Node::Inner { .. }, None) => {
            unreachable!("guard above takes every inner node when split is None")
        }
    }
}

/// None = not found; Some(subtree without the key).
fn rem(n: &Arc<Node>, key: &Hash) -> Option<Option<Arc<Node>>> {
    match &**n {
        Node::Leaf { key: k, .. } => (k == key).then_some(None),
        Node::Inner { bit: b, l, r, .. } => {
            let right = bit(key, *b);
            let child = rem(if right { r } else { l }, key)?;
            let other = if right { l } else { r };
            Some(Some(match child {
                None => other.clone(),
                Some(c) if right => Node::inner(*b, l.clone(), c),
                Some(c) => Node::inner(*b, c, r.clone()),
            }))
        }
    }
}

/// The subtree of sorted entries (at least one, no key twice).
fn build(e: &[(Hash, Hash)]) -> Arc<Node> {
    if e.len() == 1 {
        return Node::leaf(e[0].0, e[0].1);
    }
    // sorted keys: the split is where the first and last key differ
    let s = first_diff(&e[0].0, &e[e.len() - 1].0).unwrap();
    let mid = e.partition_point(|(k, _)| !bit(k, s));
    Node::inner(s, build(&e[..mid]), build(&e[mid..]))
}

/// The same root computed from scratch (reference for tests and other implementations).
pub fn root_of(entries: &BTreeMap<Hash, Hash>) -> Hash {
    Smt::build(entries.iter().map(|(k, v)| (*k, *v)).collect()).root()
}

/// How a map entry becomes a tree leaf.
pub trait Leaf {
    /// The bytes whose hash is stored for this value.
    fn leaf_bytes(&self) -> Vec<u8>;
}

/// Tree key of a map key: SHA3("qchain/smt/v1" ‖ tag ‖ encode(key)).
pub fn tree_key<K: Serialize>(tag: u8, k: &K) -> Hash {
    let mut m = b"qchain/smt/v1".to_vec();
    m.push(tag);
    m.extend(crate::codec::to_vec(k).unwrap());
    sha3(&m)
}

struct Cache<K> {
    tree: Smt,
    dirty: BTreeSet<K>,
    /// the tree was not kept up to date (`forget_changes`): rebuild it from the map when asked
    stale: bool,
}

/// An ordered map with an incrementally maintained Merkle root (see the module documentation).
/// `TAG` keeps the trees of different maps apart. Compares, prints and encodes as the map alone
/// (encoding: as a `BTreeMap`, entries in key order).
pub struct TMap<K, V, const TAG: u8> {
    map: OrdMap<K, V>,
    cache: Mutex<Cache<K>>,
}

impl<K: Ord + Clone + Serialize, V: Leaf + Clone, const TAG: u8> TMap<K, V, TAG> {
    fn mark(&mut self, k: &K) {
        self.cache.get_mut().unwrap().dirty.insert(k.clone());
    }
    pub fn get(&self, k: &K) -> Option<&V> {
        self.map.get(k)
    }
    pub fn contains_key(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn iter(&self) -> imbl::ordmap::Iter<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        self.map.iter()
    }
    pub fn keys(&self) -> imbl::ordmap::Keys<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        self.map.keys()
    }
    pub fn values(&self) -> imbl::ordmap::Values<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        self.map.values()
    }
    pub fn range<R: RangeBounds<K>>(
        &self,
        r: R,
    ) -> imbl::ordmap::RangedIter<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        self.map.range(r)
    }
    pub fn get_mut(&mut self, k: &K) -> Option<&mut V> {
        self.mark(k);
        self.map.get_mut(k)
    }
    pub fn entry(
        &mut self,
        k: K,
    ) -> imbl::ordmap::Entry<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        self.mark(&k);
        self.map.entry(k)
    }
    pub fn insert(&mut self, k: K, v: V) -> Option<V> {
        self.mark(&k);
        self.map.insert(k, v)
    }
    pub fn remove(&mut self, k: &K) -> Option<V> {
        self.mark(k);
        self.map.remove(k)
    }
    /// Change every value in a range with `f`: each key in it counts as changed.
    pub fn update_range<R: RangeBounds<K>>(&mut self, r: R, mut f: impl FnMut(&K, &mut V)) {
        let keys: Vec<K> = self.map.range(r).map(|(k, _)| k.clone()).collect();
        for k in keys {
            self.mark(&k);
            if let Some(v) = self.map.get_mut(&k) {
                f(&k, v);
            }
        }
    }
    /// Keys whose value differs from `old`, with the value here (`None`: only `old` has it). Costs what
    /// differs when one map is a changed copy of the other: shared parts are skipped.
    pub fn changed_since<'a>(
        &'a self,
        old: &'a Self,
    ) -> impl Iterator<Item = (&'a K, Option<&'a V>)>
    where
        V: PartialEq,
    {
        use imbl::ordmap::DiffItem;
        old.map.diff(&self.map).map(|d| match d {
            DiffItem::Add(k, v) => (k, Some(v)),
            DiffItem::Update { new: (k, v), .. } => (k, Some(v)),
            DiffItem::Remove(k, _) => (k, None),
        })
    }
    /// Keep the entries for which `keep` is true (it sees values read-only).
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let gone: Vec<K> = self
            .map
            .iter()
            .filter(|(k, v)| !keep(k, v))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &gone {
            self.mark(k);
            self.map.remove(k);
        }
    }
    /// Mutable access to every value: every key counts as changed (O(n); avoid on hot paths).
    pub fn iter_mut(
        &mut self,
    ) -> imbl::ordmap::IterMut<'_, K, V, imbl::shared_ptr::DefaultSharedPtr> {
        let keys: Vec<K> = self.map.keys().cloned().collect();
        for k in &keys {
            self.mark(k);
        }
        self.map.iter_mut()
    }
    /// The Merkle root of the current contents (applies pending changes to the tree first).
    pub fn root(&self) -> Hash {
        let mut c = self.cache.lock().unwrap();
        if c.stale {
            c.tree = Smt::default();
            c.dirty = self.map.keys().cloned().collect();
            c.stale = false;
        }
        let dirty = std::mem::take(&mut c.dirty);
        if c.tree.is_empty() {
            // a map just made or loaded: everything in it is dirty
            let leaf = |k: K| Some((tree_key(TAG, &k), sha3(&self.map.get(&k)?.leaf_bytes())));
            c.tree = Smt::build(dirty.into_iter().filter_map(leaf).collect());
            return c.tree.root();
        }
        for k in dirty {
            let tk = tree_key(TAG, &k);
            match self.map.get(&k) {
                Some(v) => c.tree.insert(tk, sha3(&v.leaf_bytes())),
                None => {
                    c.tree.remove(&tk);
                }
            }
        }
        c.tree.root()
    }
    /// Stop tracking changes (for chains whose state root does not use the tree, protocols 1 and
    /// 2; keeps the change list from growing forever). If `root` is asked for later, the tree is
    /// rebuilt from the map, so it can never be out of step.
    pub fn forget_changes(&self) {
        let mut c = self.cache.lock().unwrap();
        c.dirty.clear();
        c.stale = true;
    }
}

impl<K: Ord + Clone, V: Clone, const TAG: u8> TMap<K, V, TAG> {
    fn from_map(map: OrdMap<K, V>) -> Self {
        let dirty = map.keys().cloned().collect();
        TMap {
            map,
            cache: Mutex::new(Cache {
                tree: Smt::default(),
                dirty,
                stale: false,
            }),
        }
    }
}

impl<K: Ord + Clone, V: Clone, const TAG: u8> Clone for TMap<K, V, TAG> {
    fn clone(&self) -> Self {
        let c = self.cache.lock().unwrap();
        TMap {
            map: self.map.clone(),
            cache: Mutex::new(Cache {
                tree: c.tree.clone(),
                dirty: c.dirty.clone(),
                stale: c.stale,
            }),
        }
    }
}

impl<K: Ord + Clone, V: Clone, const TAG: u8> Default for TMap<K, V, TAG> {
    fn default() -> Self {
        Self::from_map(OrdMap::new())
    }
}

impl<K: Ord + Clone, V: Clone, const TAG: u8> FromIterator<(K, V)> for TMap<K, V, TAG> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(it: I) -> Self {
        Self::from_map(it.into_iter().collect())
    }
}

impl<K: Ord + PartialEq, V: PartialEq, const TAG: u8> PartialEq for TMap<K, V, TAG> {
    fn eq(&self, o: &Self) -> bool {
        self.map == o.map
    }
}

impl<K: Ord + fmt::Debug, V: fmt::Debug, const TAG: u8> fmt::Debug for TMap<K, V, TAG> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.map.fmt(f)
    }
}

impl<K: Ord + Clone, V: Clone, const TAG: u8> std::ops::Index<&K> for TMap<K, V, TAG> {
    type Output = V;
    fn index(&self, k: &K) -> &V {
        self.map.get(k).expect("key present")
    }
}

impl<'a, K: Ord + Clone, V: Clone, const TAG: u8> IntoIterator for &'a TMap<K, V, TAG> {
    type Item = (&'a K, &'a V);
    type IntoIter = imbl::ordmap::Iter<'a, K, V, imbl::shared_ptr::DefaultSharedPtr>;
    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

/// Encode an ordered map exactly as a `BTreeMap` (length, then entries in key order).
fn ser_map<'a, K: Serialize + 'a, V: Serialize + 'a, S: Serializer>(
    len: usize,
    it: impl Iterator<Item = (&'a K, &'a V)>,
    s: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut m = s.serialize_map(Some(len))?;
    for (k, v) in it {
        m.serialize_entry(k, v)?;
    }
    m.end()
}

impl<K: Serialize + Ord + Clone, V: Serialize + Clone, const TAG: u8> Serialize
    for TMap<K, V, TAG>
{
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        ser_map(self.map.len(), self.map.iter(), s)
    }
}

impl<'de, K: Deserialize<'de> + Ord + Clone, V: Deserialize<'de> + Clone, const TAG: u8>
    Deserialize<'de> for TMap<K, V, TAG>
{
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        BTreeMap::<K, V>::deserialize(d).map(|m| Self::from_map(m.into_iter().collect()))
    }
}

/// A changed storage entry: contract, key, value now.
pub type StorageChange<'a> = (&'a crate::crypto::Address, &'a Vec<u8>, Option<&'a Vec<u8>>);

/// Contracts' storage, with one Merkle tree over every (contract, key): tree key
/// `tree_key(9, (contract, key))`, leaf value the stored bytes. Storage is changed inside the VM, so
/// the changed keys are reported by the caller (`put_back`) instead of being tracked here.
pub struct StorageMap {
    map: OrdMap<crate::crypto::Address, Arc<crate::vm::Storage>>,
    cache: Mutex<Cache<(crate::crypto::Address, Vec<u8>)>>,
}

impl StorageMap {
    pub fn get(&self, c: &crate::crypto::Address) -> Option<&Arc<crate::vm::Storage>> {
        self.map.get(c)
    }
    pub fn contains_key(&self, c: &crate::crypto::Address) -> bool {
        self.map.contains_key(c)
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn iter(
        &self,
    ) -> imbl::ordmap::Iter<
        '_,
        crate::crypto::Address,
        Arc<crate::vm::Storage>,
        imbl::shared_ptr::DefaultSharedPtr,
    > {
        self.map.iter()
    }
    /// (contract, key) pairs whose value differs from `old`, with the value here (`None`: only `old` has
    /// it). As `TMap::changed_since`, parts the two share are skipped.
    pub fn changed_since<'a>(&'a self, old: &'a Self) -> Vec<StorageChange<'a>> {
        use imbl::ordmap::DiffItem;
        let mut out = vec![];
        for d in old.map.diff(&self.map) {
            let (c, was, now) = match d {
                DiffItem::Add(c, now) => (c, None, Some(now)),
                DiffItem::Update {
                    old: (_, was),
                    new: (c, now),
                } => (c, Some(was), Some(now)),
                DiffItem::Remove(c, was) => (c, Some(was), None),
            };
            match (was, now) {
                (Some(was), Some(now)) => out.extend(was.diff(now).map(|d| match d {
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
    /// Take a contract's storage out to run it (no change recorded).
    pub fn take(&mut self, c: &crate::crypto::Address) -> Arc<crate::vm::Storage> {
        self.map.remove(c).unwrap_or_default()
    }
    /// Put a contract's storage back after a run that changed the keys in `changed`.
    pub fn put_back<'a>(
        &mut self,
        c: crate::crypto::Address,
        s: Arc<crate::vm::Storage>,
        changed: impl IntoIterator<Item = &'a Vec<u8>>,
    ) {
        let dirty = &mut self.cache.get_mut().unwrap().dirty;
        for k in changed {
            dirty.insert((c, k.clone()));
        }
        self.map.insert(c, s);
    }
    pub fn root(&self) -> Hash {
        let mut c = self.cache.lock().unwrap();
        if c.stale {
            c.tree = Smt::default();
            c.dirty = self
                .map
                .iter()
                .flat_map(|(a, s)| s.keys().map(move |k| (*a, k.clone())))
                .collect();
            c.stale = false;
        }
        let dirty = std::mem::take(&mut c.dirty);
        if c.tree.is_empty() {
            let leaf = |(a, k): (crate::crypto::Address, Vec<u8>)| {
                let v = self.map.get(&a)?.get(&k)?;
                Some((tree_key(9, &(a, &k)), sha3(v)))
            };
            c.tree = Smt::build(dirty.into_iter().filter_map(leaf).collect());
            return c.tree.root();
        }
        for (a, k) in dirty {
            let tk = tree_key(9, &(a, &k));
            match self.map.get(&a).and_then(|s| s.get(&k)) {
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
    fn from_map(map: OrdMap<crate::crypto::Address, Arc<crate::vm::Storage>>) -> Self {
        let dirty = map
            .iter()
            .flat_map(|(a, s)| s.keys().map(move |k| (*a, k.clone())))
            .collect();
        StorageMap {
            map,
            cache: Mutex::new(Cache {
                tree: Smt::default(),
                dirty,
                stale: false,
            }),
        }
    }
}

impl FromIterator<(crate::crypto::Address, Arc<crate::vm::Storage>)> for StorageMap {
    fn from_iter<I: IntoIterator<Item = (crate::crypto::Address, Arc<crate::vm::Storage>)>>(
        it: I,
    ) -> Self {
        Self::from_map(it.into_iter().collect())
    }
}

impl std::ops::Index<&crate::crypto::Address> for StorageMap {
    type Output = Arc<crate::vm::Storage>;
    fn index(&self, c: &crate::crypto::Address) -> &Self::Output {
        &self.map[c]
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
        }
    }
}
impl Default for StorageMap {
    fn default() -> Self {
        Self::from_map(OrdMap::new())
    }
}
impl PartialEq for StorageMap {
    fn eq(&self, o: &Self) -> bool {
        self.map == o.map
    }
}
impl fmt::Debug for StorageMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.map.fmt(f)
    }
}
impl Serialize for StorageMap {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        ser_map(self.map.len(), self.map.iter(), s)
    }
}
impl<'de> Deserialize<'de> for StorageMap {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        BTreeMap::<crate::crypto::Address, Arc<crate::vm::Storage>>::deserialize(d)
            .map(|m| Self::from_map(m.into_iter().collect()))
    }
}

impl Leaf for u64 {
    fn leaf_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }
}
impl Leaf for u128 {
    fn leaf_bytes(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(i: u64) -> Hash {
        sha3(&i.to_le_bytes())
    }

    #[test]
    fn root_is_the_same_whatever_the_order_and_matches_the_reference() {
        let mut reference = BTreeMap::new();
        let mut t = Smt::default();
        assert_eq!(t.root(), [0; 32]);
        // pseudo-random inserts, overwrites and removals
        let mut x = 1u64;
        for step in 0..3000u64 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let k = h(x % 700);
            if x >> 60 < 4 {
                assert_eq!(t.remove(&k), reference.remove(&k).is_some());
            } else {
                t.insert(k, h(step));
                reference.insert(k, h(step));
            }
            assert_eq!(t.len(), reference.len());
            if step % 97 == 0 {
                assert_eq!(t.root(), root_of(&reference), "step {step}");
            }
            assert_eq!(t.get(&k), reference.get(&k).copied());
        }
        assert_eq!(t.root(), root_of(&reference));
        // built at once: the same tree, which can then be changed like any other
        let mut b = Smt::build(reference.iter().map(|(k, v)| (*k, *v)).collect());
        assert_eq!((b.root(), b.len()), (t.root(), t.len()));
        for (i, k) in reference.keys().enumerate() {
            let mut c = t.clone();
            if i % 2 == 0 {
                b.insert(*k, h(7));
                c.insert(*k, h(7));
            } else {
                b.remove(k);
                c.remove(k);
            }
            assert_ne!(b.root(), t.root());
            t = c;
            assert_eq!((b.root(), b.len()), (t.root(), t.len()));
        }
        assert_eq!(Smt::build(vec![]).root(), [0; 32]);
        t = Smt::build(reference.iter().map(|(k, v)| (*k, *v)).collect());
        // the same set inserted in reverse order gives the same root
        let mut u = Smt::default();
        for (k, v) in reference.iter().rev() {
            u.insert(*k, *v);
        }
        assert_eq!(u.root(), t.root());
        // removing everything gives the empty root
        for k in reference.keys() {
            assert!(t.remove(k));
        }
        assert_eq!((t.root(), t.len()), ([0; 32], 0));
        assert!(!t.remove(&h(1)));
    }

    #[test]
    fn keys_that_share_long_prefixes() {
        let mut t = Smt::default();
        let mut reference = BTreeMap::new();
        for i in 0..=255u8 {
            let mut k = [0u8; 32];
            k[31] = i; // all keys agree on the first 248 bits
            t.insert(k, h(i as u64));
            reference.insert(k, h(i as u64));
        }
        let mut k = [0u8; 32];
        k[0] = 0x80; // differs at bit 0
        t.insert(k, h(9));
        reference.insert(k, h(9));
        assert_eq!(t.root(), root_of(&reference));
        let one = BTreeMap::from([(k, h(9))]);
        let mut m = [0u8; 65];
        m[1..33].copy_from_slice(&k);
        m[33..].copy_from_slice(&h(9));
        assert_eq!(root_of(&one), sha3(&m), "a single leaf is the root");
    }

    #[test]
    fn copies_do_not_share_changes() {
        let mut a = Smt::default();
        for i in 0..100 {
            a.insert(h(i), h(i));
        }
        let before = a.root();
        let mut b = a.clone();
        b.insert(h(5), h(500));
        b.remove(&h(6));
        assert_eq!(a.root(), before);
        assert_ne!(b.root(), before);
    }

    #[test]
    fn tmap_root_tracks_every_kind_of_change() {
        let mut m: TMap<u32, u64, 7> = TMap::default();
        let fresh = |m: &TMap<u32, u64, 7>| -> Hash {
            let c: TMap<u32, u64, 7> = m.iter().map(|(k, v)| (*k, *v)).collect();
            c.root()
        };
        for i in 0..200 {
            m.insert(i, i as u64);
        }
        assert_eq!(m.root(), fresh(&m));
        *m.get_mut(&3).unwrap() += 1;
        *m.entry(500).or_default() += 9;
        m.remove(&4);
        m.update_range(10..20, |_, v| *v *= 2);
        m.retain(|k, _| k % 7 != 0);
        assert_eq!(m.root(), fresh(&m));
        for (_, v) in m.iter_mut() {
            *v += 1;
        }
        let c = m.clone();
        m.insert(1000, 1);
        assert_eq!(c.root(), fresh(&c));
        assert_eq!(m.root(), fresh(&m));
        assert_ne!(m.root(), c.root());
        // after forget_changes (protocols 1 and 2) the tree is rebuilt when needed, never stale
        m.forget_changes();
        m.insert(2000, 5);
        m.forget_changes();
        assert_eq!(m.root(), fresh(&m));
        // encoding round trip rebuilds the same root from scratch
        let back: TMap<u32, u64, 7> =
            crate::codec::from_slice(&crate::codec::to_vec(&m).unwrap()).unwrap();
        assert_eq!(back.root(), m.root());
        assert!(back == m);
    }
}
