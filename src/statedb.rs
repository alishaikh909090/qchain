//! Phase 2, step 1 (docs/STORAGE.md): the protocol 3 Merkle trees and their entries on disk.
//!
//! The node keeps its state in memory (`smt::TMap`) and reads nothing from here; with `--state-db` it writes
//! its state here as well (`mirror`). This module is the storage layer it will move to, tested against the
//! in-memory trees: for the same entries the root here must be byte for byte the root `smt` computes,
//! because roots are consensus.
//!
//! One tree is the crit-bit tree of `smt`, kept in two redb tables (shared by all trees, told apart by a
//! tag byte). A subtree is named by where it splits: `tag ‖ prefix (32) ‖ split bit (u16 BE)`; for a single
//! entry that is its key and bit 256.
//! - `state_buckets`: every largest subtree of at most `BUCKET` entries, whole, as one record: its entries
//!   in key order, each `tree key (32) ‖ value hash (32) ‖ payload length (u32 BE) ‖ payload`, then a CRC32C.
//!   A payload over `INLINE` bytes is not in the bucket: the top bit of its length is set, and it is in
//!   `state_blobs` under `tag ‖ tree key`, with its own CRC32C. So changing a small entry never rewrites
//!   large neighbours (contract code is up to 64 KiB, a stored value up to 16 KiB).
//!   The hashes inside it are not stored; they are recomputed when it is read. The payload is whatever the
//!   caller stores for that entry (for an account: `AccountRec`).
//! - `state_nodes`: the inner nodes above the buckets -> both children, each as `prefix (32) ‖ split bit
//!   (u16 BE) ‖ entry count (u64 BE) ‖ hash (32)`, then a CRC32C.
//!
//! Which subtrees are buckets depends only on the entries, so the same state is always stored the same way.
//! Buckets exist for speed: with one record per node and entry, a block of 600 updates wrote about 6,700
//! nodes and 20 MB at 1M accounts (docs/BENCHMARKS.md). `BUCKET` is part of the file format, not of
//! consensus: roots do not depend on it.
//!
//! `state_roots` holds each tree's root reference.
//!
//! Changing a tree does not write to the database: `apply` reads the nodes on the changed paths and
//! returns `Changes` (nodes and entries to put or delete, and the new root). A proposal can therefore be
//! executed and its root checked before it is final, on top of other unwritten changes (`Layer`), and
//! dropped without a trace. `write` puts the changes of a finalized block into the caller's write
//! transaction, so state, block height and indexes can be committed together or not at all.
//!
//! Nothing read is trusted: every record carries a CRC over its key and value, and its hash is
//! recomputed and compared with the one its parent holds, up to the root. Anything that does not match is
//! `StateErr::Damaged`; it is never treated as "not there".
//!
//! Public keys (1,952 bytes, written once, never changed) go to an append-only file, `KeyFile`
//! (docs/BENCHMARKS.md: as B-tree values they leave pages half full). An account's record holds the
//! position; a key read back must hash to the account's address.

use crate::crypto::{Address, Hash, address_of, sha3};
use imbl::OrdMap;
use redb::{ReadOnlyTable, ReadTransaction, ReadableTable, TableDefinition, WriteTransaction};
use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

const NODES: TableDefinition<&[u8; 35], &[u8]> = TableDefinition::new("state_nodes");
const BUCKETS: TableDefinition<&[u8; 35], &[u8]> = TableDefinition::new("state_buckets");
const BLOBS: TableDefinition<&[u8; 33], &[u8]> = TableDefinition::new("state_blobs");
const ROOTS: TableDefinition<u8, &[u8]> = TableDefinition::new("state_roots");

/// Split bit of a subtree of one entry (others split at 0..=255).
const LEAF: u16 = 256;
/// A subtree of at most this many entries is stored as one record.
pub const BUCKET: usize = 16;
/// A payload longer than this is stored apart from its bucket.
pub const INLINE: usize = 256;
const APART: u32 = 1 << 31;
const REF_LEN: usize = 32 + 2 + 8 + 32;

#[derive(Debug)]
pub enum StateErr {
    /// Stored state is missing or does not match its hash or checksum. It must be rebuilt from the
    /// blocks; it must never be used.
    Damaged(String),
    /// The database or file could not be read or written.
    Io(String),
}

impl std::fmt::Display for StateErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateErr::Damaged(s) => write!(f, "stored state is damaged: {s}"),
            StateErr::Io(s) => write!(f, "state storage: {s}"),
        }
    }
}
impl std::error::Error for StateErr {}

/// Run something that reads or writes the database. redb can panic on a broken file instead of returning
/// an error (an index out of bounds in its allocator was seen); here that means damage like any other.
pub fn guard<T>(f: impl FnOnce() -> Result<T, StateErr>) -> Result<T, StateErr> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(e) => {
            let what = (e.downcast_ref::<String>().map(String::as_str))
                .or(e.downcast_ref::<&str>().copied())
                .unwrap_or("no message");
            damaged(format!("panic while using it: {what}"))
        }
    }
}

fn io(e: impl std::fmt::Display) -> StateErr {
    StateErr::Io(e.to_string())
}
fn damaged<T>(what: impl Into<String>) -> Result<T, StateErr> {
    Err(StateErr::Damaged(what.into()))
}

/// A subtree: where it is stored, how many entries it has, and its hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ref {
    /// the bits its keys share, then zeros (one entry: its key)
    key: Hash,
    bit: u16,
    count: u64,
    hash: Hash,
}

impl Ref {
    fn enc(&self) -> [u8; REF_LEN] {
        let mut v = [0; REF_LEN];
        v[..32].copy_from_slice(&self.key);
        v[32..34].copy_from_slice(&self.bit.to_be_bytes());
        v[34..42].copy_from_slice(&self.count.to_be_bytes());
        v[42..].copy_from_slice(&self.hash);
        v
    }
    fn dec(v: &[u8]) -> Ref {
        Ref {
            key: v[..32].try_into().unwrap(),
            bit: u16::from_be_bytes([v[32], v[33]]),
            count: u64::from_be_bytes(v[34..42].try_into().unwrap()),
            hash: v[42..REF_LEN].try_into().unwrap(),
        }
    }
    fn id(&self) -> NodeId {
        (self.key, self.bit)
    }
    /// entries below it
    pub fn count(&self) -> u64 {
        self.count
    }
    fn is_bucket(&self) -> bool {
        self.count <= BUCKET as u64
    }
}

pub type NodeId = (Hash, u16);
/// value hash, payload
pub type Entry = (Hash, Vec<u8>);
/// An entry as its bucket holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Here(Vec<u8>),
    /// this many bytes, stored apart
    Apart(u32),
}
/// The entries of a small subtree, in key order.
pub type Bucket = Vec<(Hash, (Hash, Body))>;

fn bit(k: &Hash, i: u16) -> bool {
    k[(i / 8) as usize] >> (7 - i % 8) & 1 == 1
}
/// First bit where two keys differ (256 if they are equal).
fn first_diff(a: &Hash, b: &Hash) -> u16 {
    (0..32).find(|&i| a[i] != b[i]).map_or(LEAF, |i| {
        (i * 8) as u16 + (a[i] ^ b[i]).leading_zeros() as u16
    })
}
/// The first `n` bits of `k`, then zeros.
fn prefix(k: &Hash, n: u16) -> Hash {
    let mut p = [0; 32];
    let full = (n / 8) as usize;
    p[..full].copy_from_slice(&k[..full]);
    if !n.is_multiple_of(8) {
        p[full] = k[full] & (0xffu8 << (8 - n % 8));
    }
    p
}
fn leaf_hash(key: &Hash, val: &Hash) -> Hash {
    let mut m = [0u8; 65];
    m[1..33].copy_from_slice(key);
    m[33..].copy_from_slice(val);
    sha3(&m)
}
fn inner_hash(b: u16, l: &Hash, r: &Hash) -> Hash {
    let mut m = [0u8; 67];
    m[0] = 1;
    m[1..3].copy_from_slice(&b.to_be_bytes());
    m[3..35].copy_from_slice(l);
    m[35..].copy_from_slice(r);
    sha3(&m)
}

/// Where a tree is read from: the database (`View`) or unwritten changes on top of it (`Layer`).
/// Implementations return what is stored; `apply` and `get` check it against the parent's hash.
pub trait Source {
    fn root(&self) -> Result<Option<Ref>, StateErr>;
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr>;
    fn bucket(&self, id: &NodeId) -> Result<Option<Bucket>, StateErr>;
    /// The payload of entry `key`, if it is stored apart.
    fn blob(&self, key: &Hash) -> Result<Option<Vec<u8>>, StateErr>;
    /// Where nodes and buckets that were read and checked are remembered.
    fn cache(&self) -> Option<&NodeCache> {
        None
    }
}

/// Nodes and buckets that were read and checked against their parent, by that parent's whole reference to
/// them (place, count and hash), so what is remembered is right for any tree that refers to it.
/// Bounded: two halves; when the new one is full it becomes the old one, and the old one is dropped.
pub struct NodeCache {
    nodes: Mutex<Halves<(Ref, Ref)>>,
    buckets: Mutex<Halves<Arc<Bucket>>>,
}
struct Halves<V> {
    new: HashMap<Ref, V>,
    old: HashMap<Ref, V>,
    /// about how many bytes `new` takes, and may take
    bytes: usize,
    cap: usize,
}
impl<V: Clone> Halves<V> {
    fn of(cap: usize) -> Mutex<Halves<V>> {
        Mutex::new(Halves {
            new: HashMap::new(),
            old: HashMap::new(),
            bytes: 0,
            cap,
        })
    }
    fn get(&mut self, r: &Ref, size: impl Fn(&V) -> usize) -> Option<V> {
        if let Some(v) = self.new.get(r) {
            return Some(v.clone());
        }
        let v = self.old.remove(r)?;
        self.put(*r, v.clone(), size(&v));
        Some(v)
    }
    fn put(&mut self, r: Ref, v: V, size: usize) {
        if self.bytes >= self.cap {
            self.old = std::mem::take(&mut self.new);
            self.bytes = 0;
        }
        self.bytes += size;
        self.new.insert(r, v);
    }
}
/// What an entry of each kind takes in memory, with its place in the map.
const NODE_BYTES: usize = 300;
fn bucket_bytes(b: &Arc<Bucket>) -> usize {
    let entry = |(_, (_, x)): &(Hash, (Hash, Body))| match x {
        Body::Here(p) => p.len() + 16,
        Body::Apart(_) => 0,
    };
    160 + b.len() * size_of::<(Hash, (Hash, Body))>() + b.iter().map(entry).sum::<usize>()
}

/// Most MiB of checked tree nodes and buckets in memory (`--state-cache-mb`).
pub const STATE_CACHE_MB: usize = 64;
static CACHE_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(STATE_CACHE_MB << 20);

impl NodeCache {
    /// For caches made after this (set once at start).
    pub fn set_mb(mb: usize) {
        CACHE_BYTES.store(mb << 20, std::sync::atomic::Ordering::Relaxed);
    }
    fn node(&self, r: &Ref) -> Option<(Ref, Ref)> {
        self.nodes.lock().unwrap().get(r, |_| NODE_BYTES)
    }
    fn bucket(&self, r: &Ref) -> Option<Arc<Bucket>> {
        self.buckets.lock().unwrap().get(r, bucket_bytes)
    }
}
impl Default for NodeCache {
    /// A third for inner nodes: with them in memory, a read needs one record from the database.
    fn default() -> NodeCache {
        let bytes = CACHE_BYTES.load(std::sync::atomic::Ordering::Relaxed);
        NodeCache {
            nodes: Halves::of(bytes / 6),
            buckets: Halves::of(bytes / 3),
        }
    }
}

fn at(r: &Ref) -> String {
    format!("{} at bit {}", hex::encode(&r.key[..8]), r.bit)
}

fn load_node(s: &(impl Source + ?Sized), r: &Ref) -> Result<(Ref, Ref), StateErr> {
    if let Some(n) = s.cache().and_then(|c| c.node(r)) {
        return Ok(n);
    }
    let Some((a, b)) = s.node(&r.id())? else {
        return damaged(format!("tree node {} is missing", at(r)));
    };
    let placed = |c: &Ref, side: bool| {
        c.bit > r.bit
            && c.bit <= LEAF
            && c.count > 0
            && first_diff(&c.key, &r.key) >= r.bit
            && bit(&c.key, r.bit) == side
    };
    if r.bit >= LEAF
        || inner_hash(r.bit, &a.hash, &b.hash) != r.hash
        || a.count.checked_add(b.count) != Some(r.count)
        || !placed(&a, false)
        || !placed(&b, true)
    {
        return damaged(format!("tree node {} does not match its parent", at(r)));
    }
    if let Some(c) = s.cache() {
        c.nodes.lock().unwrap().put(*r, (a, b), NODE_BYTES);
    }
    Ok((a, b))
}

fn load_bucket(s: &(impl Source + ?Sized), r: &Ref) -> Result<Bucket, StateErr> {
    shared_bucket(s, r).map(|b| Arc::try_unwrap(b).unwrap_or_else(|b| (*b).clone()))
}

fn shared_bucket(s: &(impl Source + ?Sized), r: &Ref) -> Result<Arc<Bucket>, StateErr> {
    if let Some(b) = s.cache().and_then(|c| c.bucket(r)) {
        return Ok(b);
    }
    let Some(b) = s.bucket(&r.id())? else {
        return damaged(format!("entries {} are missing", at(r)));
    };
    // in order, and exactly the subtree the parent holds: place, count and hash
    if !b.is_sorted_by(|x, y| x.0 < y.0) || subtree(&b) != Some(*r) {
        return damaged(format!("entries {} do not match their parent", at(r)));
    }
    let b = Arc::new(b);
    if let Some(c) = s.cache() {
        let size = bucket_bytes(&b);
        c.buckets.lock().unwrap().put(*r, b.clone(), size);
    }
    Ok(b)
}

/// The subtree made of these entries (sorted by key).
fn subtree(e: &[(Hash, (Hash, Body))]) -> Option<Ref> {
    match e {
        [] => None,
        [(key, (val, _))] => Some(Ref {
            key: *key,
            bit: LEAF,
            count: 1,
            hash: leaf_hash(key, val),
        }),
        _ => {
            let b = first_diff(&e[0].0, &e[e.len() - 1].0);
            let mid = e.partition_point(|(k, _)| !bit(k, b));
            Some(over(b, &subtree(&e[..mid])?, &subtree(&e[mid..])?))
        }
    }
}

/// The inner node at bit `b` over two subtrees.
fn over(b: u16, l: &Ref, r: &Ref) -> Ref {
    Ref {
        key: prefix(&l.key, b),
        bit: b,
        count: l.count + r.count,
        hash: inner_hash(b, &l.hash, &r.hash),
    }
}

/// The entry under `key`, checked against the root on the way down. `None` is also checked: the path
/// ends at a subtree the key does not belong to, or that does not hold it.
pub fn get(s: &(impl Source + ?Sized), key: &Hash) -> Result<Option<Entry>, StateErr> {
    let Some(mut r) = s.root()? else {
        return Ok(None);
    };
    while !r.is_bucket() {
        // loaded before its place is believed: only then is the node's own prefix known to be right
        let (a, b) = load_node(s, &r)?;
        if first_diff(key, &r.key) < r.bit {
            return Ok(None);
        }
        r = if bit(key, r.bit) { b } else { a };
    }
    let b = shared_bucket(s, &r)?;
    match b.binary_search_by(|x| x.0.cmp(key)) {
        Ok(i) => {
            let (val, body) = b[i].1.clone();
            Ok(Some((val, payload(s, key, body)?)))
        }
        Err(_) => Ok(None),
    }
}

fn payload(s: &(impl Source + ?Sized), key: &Hash, b: Body) -> Result<Vec<u8>, StateErr> {
    match b {
        Body::Here(v) => Ok(v),
        // its CRC and length are checked here; that it is the value the tree commits to is checked by
        // whoever decodes it, as for every payload (`from_entry` functions)
        Body::Apart(n) => match s.blob(key)? {
            Some(v) if v.len() == n as usize => Ok(v),
            _ => damaged(format!("data of entry {}", hex::encode(&key[..8]))),
        },
    }
}

/// The root hash of a source (32 zero bytes for an empty tree), as `smt::Smt::root`.
pub fn root_hash(s: &(impl Source + ?Sized)) -> Result<Hash, StateErr> {
    Ok(s.root()?.map_or([0; 32], |r| r.hash))
}

/// Hand every entry to `f`, checking every record on the way.
pub fn walk(
    s: &(impl Source + ?Sized),
    f: &mut dyn FnMut(&Hash, &Entry) -> Result<(), StateErr>,
) -> Result<(), StateErr> {
    let mut todo: Vec<Ref> = s.root()?.into_iter().collect();
    while let Some(r) = todo.pop() {
        if r.is_bucket() {
            for (k, (val, body)) in load_bucket(s, &r)? {
                f(&k, &(val, payload(s, &k, body)?))?;
            }
        } else {
            let (a, b) = load_node(s, &r)?;
            todo.extend([b, a]);
        }
    }
    Ok(())
}

/// What a set of updates changes in one tree. `None` = delete the record.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    root: Option<Ref>,
    // persistent maps: a reader keeps a copy (accounts.rs) while later blocks are merged in
    nodes: OrdMap<NodeId, Option<(Ref, Ref)>>,
    buckets: OrdMap<NodeId, Option<Bucket>>,
    blobs: OrdMap<Hash, Option<Vec<u8>>>,
}

impl Changes {
    pub fn root(&self) -> Hash {
        self.root.map_or([0; 32], |r| r.hash)
    }
    /// Entries in the tree after these changes.
    pub fn len(&self) -> u64 {
        self.root.map_or(0, |r| r.count)
    }
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }
    /// (node records, bucket records) this will put or delete.
    pub fn size(&self) -> (usize, usize) {
        (self.nodes.len(), self.buckets.len())
    }
    /// About how many bytes `write` will hand to the database.
    pub fn bytes(&self) -> usize {
        let entry = |(_, (_, b)): &(Hash, (Hash, Body))| {
            68 + match b {
                Body::Here(p) => p.len(),
                Body::Apart(_) => 0,
            }
        };
        let bucket = |b: &Option<Bucket>| 40 + b.iter().flatten().map(entry).sum::<usize>();
        self.nodes.len() * (40 + 2 * REF_LEN)
            + self.buckets.values().map(bucket).sum::<usize>()
            + (self.blobs.values())
                .map(|b| 40 + b.as_ref().map_or(0, Vec::len))
                .sum::<usize>()
    }
    /// Nothing to write.
    pub fn is_noop(&self) -> bool {
        self.nodes.is_empty() && self.buckets.is_empty() && self.blobs.is_empty()
    }
    /// Take in the changes made on top of these (by `apply` on a `Layer` over them).
    pub fn merge(&mut self, newer: Changes) {
        self.root = newer.root;
        self.nodes.extend(newer.nodes);
        self.buckets.extend(newer.buckets);
        self.blobs.extend(newer.blobs);
    }
}

/// Unwritten changes on top of another source.
pub struct Layer<'a, S: Source + ?Sized> {
    pub under: &'a S,
    pub changes: &'a Changes,
}

impl<S: Source + ?Sized> Source for Layer<'_, S> {
    fn root(&self) -> Result<Option<Ref>, StateErr> {
        Ok(self.changes.root)
    }
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr> {
        match self.changes.nodes.get(id) {
            Some(n) => Ok(*n),
            None => self.under.node(id),
        }
    }
    fn bucket(&self, id: &NodeId) -> Result<Option<Bucket>, StateErr> {
        match self.changes.buckets.get(id) {
            Some(b) => Ok(b.clone()),
            None => self.under.bucket(id),
        }
    }
    fn blob(&self, key: &Hash) -> Result<Option<Vec<u8>>, StateErr> {
        match self.changes.blobs.get(key) {
            Some(b) => Ok(b.clone()),
            None => self.under.blob(key),
        }
    }
}

type Update<'a> = (&'a Hash, Option<(Hash, Body)>);

/// Put (`Some`) or delete (`None`) entries by tree key. The result depends only on the resulting set of
/// entries, not on how the updates are grouped into calls. Deleting a key that is not there does nothing.
pub fn apply(
    s: &(impl Source + ?Sized),
    updates: &BTreeMap<Hash, Option<Entry>>,
) -> Result<Changes, StateErr> {
    let root = s.root()?;
    let mut c = Changes::default();
    let mut ups: Vec<Update> = Vec::with_capacity(updates.len());
    for (k, u) in updates {
        let u = u.as_ref().map(|(val, p)| {
            let body = if p.len() > INLINE {
                c.blobs.insert(*k, Some(p.clone()));
                Body::Apart(p.len() as u32)
            } else {
                Body::Here(p.clone())
            };
            (*val, body)
        });
        ups.push((k, u));
    }
    c.root = go(s, &mut c, root, ups)?;
    Ok(c)
}

/// The subtree `cur` after `ups` (sorted by key).
fn go(
    s: &(impl Source + ?Sized),
    c: &mut Changes,
    cur: Option<Ref>,
    mut ups: Vec<Update>,
) -> Result<Option<Ref>, StateErr> {
    if ups.is_empty() {
        return Ok(cur);
    }
    let Some(r) = cur else {
        let new = ups
            .into_iter()
            .filter_map(|(k, v)| Some((*k, v?)))
            .collect();
        return Ok(put(c, new));
    };
    if r.is_bucket() {
        let old = load_bucket(s, &r)?;
        let mut now: BTreeMap<Hash, (Hash, Body)> = old.iter().cloned().collect();
        for (k, v) in ups {
            let apart = matches!(v, Some((_, Body::Apart(_))));
            let was = match v {
                Some(e) => now.insert(*k, e),
                None => now.remove(k),
            };
            if !apart && matches!(was, Some((_, Body::Apart(_)))) {
                c.blobs.insert(*k, None);
            }
        }
        let now: Bucket = now.into_iter().collect();
        if now == old {
            return Ok(cur);
        }
        c.buckets.insert(r.id(), None); // `put` writes it again if it keeps its place
        return Ok(put(c, now));
    }
    let (a, b) = load_node(s, &r)?;
    // deleting a key that cannot be in this subtree does nothing
    ups.retain(|(k, v)| v.is_some() || first_diff(k, &r.key) >= r.bit);
    let Some(split) = ups.iter().map(|(k, _)| first_diff(k, &r.key)).min() else {
        return Ok(cur);
    };
    if split < r.bit {
        // a new key leaves the path above this subtree: a new inner node there
        let (with, other): (Vec<Update>, Vec<Update>) = ups
            .into_iter()
            .partition(|(k, _)| bit(k, split) == bit(&r.key, split));
        let same = go(s, c, cur, with)?;
        let new = go(s, c, None, other)?;
        let (l, r) = if bit(&r.key, split) {
            (new, same)
        } else {
            (same, new)
        };
        return join(s, c, split, l, r);
    }
    let (right, left): (Vec<Update>, Vec<Update>) =
        ups.into_iter().partition(|(k, _)| bit(k, r.bit));
    let na = go(s, c, Some(a), left)?;
    let nb = go(s, c, Some(b), right)?;
    if (na, nb) == (Some(a), Some(b)) {
        return Ok(cur);
    }
    c.nodes.insert(r.id(), None); // `join` writes it again if it is still a node
    join(s, c, r.bit, na, nb)
}

/// An inner node at bit `b` over two subtrees; the one that is left; or, if together they are small
/// enough, one bucket in place of both.
fn join(
    s: &(impl Source + ?Sized),
    c: &mut Changes,
    b: u16,
    l: Option<Ref>,
    r: Option<Ref>,
) -> Result<Option<Ref>, StateErr> {
    let (Some(l), Some(r)) = (l, r) else {
        return Ok(l.or(r));
    };
    let n = over(b, &l, &r);
    if !n.is_bucket() {
        c.nodes.insert(n.id(), Some((l, r)));
        return Ok(Some(n));
    }
    let mut all = Bucket::new();
    for x in [l, r] {
        // written a moment ago in this `apply`, or untouched and still in the source
        all.extend(match c.buckets.insert(x.id(), None) {
            Some(Some(b)) => b,
            _ => load_bucket(s, &x)?,
        });
    }
    Ok(put(c, all))
}

/// Store new entries (sorted by key) that nothing stored refers to yet: one bucket, or inner nodes over
/// several.
fn put(c: &mut Changes, e: Bucket) -> Option<Ref> {
    if e.len() <= BUCKET {
        let r = subtree(&e)?;
        c.buckets.insert(r.id(), Some(e));
        return Some(r);
    }
    let b = first_diff(&e[0].0, &e[e.len() - 1].0);
    let mut left = e;
    let right = left.split_off(left.partition_point(|(k, _)| !bit(k, b)));
    let (l, r) = (put(c, left)?, put(c, right)?);
    let n = over(b, &l, &r);
    c.nodes.insert(n.id(), Some((l, r)));
    Some(n)
}

fn rec_key(tag: u8, id: &NodeId) -> [u8; 35] {
    let mut k = [0; 35];
    k[0] = tag;
    k[1..33].copy_from_slice(&id.0);
    k[33..].copy_from_slice(&id.1.to_be_bytes());
    k
}
fn blob_key(tag: u8, key: &Hash) -> [u8; 33] {
    let mut k = [0; 33];
    k[0] = tag;
    k[1..].copy_from_slice(key);
    k
}
/// `body ‖ CRC32C(key ‖ body)`: a value moved to another key is caught too.
fn seal(key: &[u8], mut body: Vec<u8>) -> Vec<u8> {
    let crc = crc32c::crc32c_append(crc32c::crc32c(key), &body);
    body.extend(crc.to_be_bytes());
    body
}
fn unseal<'a>(key: &[u8], v: &'a [u8]) -> Option<&'a [u8]> {
    let (body, crc) = v.split_at_checked(v.len().checked_sub(4)?)?;
    let want = crc32c::crc32c_append(crc32c::crc32c(key), body);
    (crc == want.to_be_bytes()).then_some(body)
}

/// Start the given trees empty, in a new database. A tree that was never started, or whose root record
/// is gone, is damage when read, not an empty tree.
pub fn create(w: &WriteTransaction, tags: &[u8]) -> Result<(), StateErr> {
    for t in tags {
        write(w, *t, &Changes::default())?;
    }
    Ok(())
}

/// Drop every tree and start the given ones empty.
pub fn reset(w: &WriteTransaction, tags: &[u8]) -> Result<(), StateErr> {
    w.delete_table(NODES).map_err(io)?;
    w.delete_table(BUCKETS).map_err(io)?;
    w.delete_table(BLOBS).map_err(io)?;
    w.delete_table(ROOTS).map_err(io)?;
    create(w, tags)
}

/// Write one tree's changes into the caller's transaction. They must have been made by `apply` on the
/// state this transaction starts from.
pub fn write(w: &WriteTransaction, tag: u8, c: &Changes) -> Result<(), StateErr> {
    let mut nodes = w.open_table(NODES).map_err(io)?;
    for (id, n) in &c.nodes {
        let k = rec_key(tag, id);
        match n {
            Some((a, b)) => {
                let v = seal(&k, [a.enc(), b.enc()].concat());
                nodes.insert(&k, v.as_slice()).map_err(io)?;
            }
            None => {
                nodes.remove(&k).map_err(io)?;
            }
        }
    }
    let mut buckets = w.open_table(BUCKETS).map_err(io)?;
    for (id, b) in &c.buckets {
        let k = rec_key(tag, id);
        match b {
            Some(b) => {
                let mut body = Vec::new();
                for (key, (val, payload)) in b {
                    body.extend(key);
                    body.extend(val);
                    match payload {
                        Body::Here(p) => {
                            body.extend((p.len() as u32).to_be_bytes());
                            body.extend(p);
                        }
                        Body::Apart(n) => body.extend((APART | n).to_be_bytes()),
                    }
                }
                buckets.insert(&k, seal(&k, body).as_slice()).map_err(io)?;
            }
            None => {
                buckets.remove(&k).map_err(io)?;
            }
        }
    }
    let mut blobs = w.open_table(BLOBS).map_err(io)?;
    for (key, b) in &c.blobs {
        let k = blob_key(tag, key);
        match b {
            Some(b) => {
                let v = seal(&k, b.clone());
                blobs.insert(&k, v.as_slice()).map_err(io)?;
            }
            None => {
                blobs.remove(&k).map_err(io)?;
            }
        }
    }
    let body = c.root.map_or(vec![], |r| r.enc().to_vec());
    let mut roots = w.open_table(ROOTS).map_err(io)?;
    roots
        .insert(tag, seal(&[tag], body).as_slice())
        .map_err(io)?;
    Ok(())
}

/// The entries in a bucket record's body.
fn split_bucket(mut b: &[u8]) -> Option<Bucket> {
    let mut v = Bucket::new();
    while !b.is_empty() {
        let (key, rest) = b.split_first_chunk::<32>()?;
        let (val, rest) = rest.split_first_chunk::<32>()?;
        let (len, rest) = rest.split_first_chunk::<4>()?;
        let len = u32::from_be_bytes(*len);
        if len & APART != 0 {
            let n = len & !APART;
            if n as usize <= INLINE {
                return None;
            }
            v.push((*key, (*val, Body::Apart(n))));
            b = rest;
            continue;
        }
        let (payload, rest) = rest.split_at_checked(len as usize)?;
        v.push((*key, (*val, Body::Here(payload.to_vec()))));
        b = rest;
    }
    Some(v)
}

/// One tree as of a read transaction: later commits do not change what it shows.
pub struct View {
    tag: u8,
    nodes: ReadOnlyTable<&'static [u8; 35], &'static [u8]>,
    buckets: ReadOnlyTable<&'static [u8; 35], &'static [u8]>,
    blobs: ReadOnlyTable<&'static [u8; 33], &'static [u8]>,
    root: Option<Ref>,
}

impl View {
    pub fn open(r: &ReadTransaction, tag: u8) -> Result<View, StateErr> {
        let roots = r.open_table(ROOTS).map_err(io)?;
        let Some(v) = roots.get(tag).map_err(io)? else {
            return damaged(format!("root record of tree {tag} is missing"));
        };
        let root = match unseal(&[tag], v.value()) {
            Some([]) => None,
            Some(b) if b.len() == REF_LEN => Some(Ref::dec(b)),
            _ => return damaged(format!("root record of tree {tag}")),
        };
        if root.is_some_and(|r| r.count == 0 || r.bit > LEAF) {
            return damaged(format!("root record of tree {tag}"));
        }
        Ok(View {
            tag,
            nodes: r.open_table(NODES).map_err(io)?,
            buckets: r.open_table(BUCKETS).map_err(io)?,
            blobs: r.open_table(BLOBS).map_err(io)?,
            root,
        })
    }

    /// Walk the whole tree and check every record; also that nothing else is stored under this tag.
    /// `f` sees each entry. Returns the number of entries.
    pub fn verify(
        &self,
        mut f: impl FnMut(&Hash, &Entry) -> Result<(), StateErr>,
    ) -> Result<u64, StateErr> {
        let (mut nodes, mut buckets, mut blobs) = (0u64, 0u64, 0u64);
        let mut todo: Vec<Ref> = self.root.into_iter().collect();
        while let Some(r) = todo.pop() {
            if r.is_bucket() {
                buckets += 1;
                for (k, (val, body)) in load_bucket(self, &r)? {
                    blobs += matches!(body, Body::Apart(_)) as u64;
                    f(&k, &(val, payload(self, &k, body)?))?;
                }
            } else {
                nodes += 1;
                let (a, b) = load_node(self, &r)?;
                todo.extend([b, a]);
            }
        }
        let (lo, hi) = (
            rec_key(self.tag, &([0; 32], 0)),
            rec_key(self.tag, &([255; 32], u16::MAX)),
        );
        let stored = |t: &ReadOnlyTable<&'static [u8; 35], &'static [u8]>| {
            t.range(&lo..=&hi)
                .map_err(io)?
                .try_fold(0u64, |n, x| x.map(|_| n + 1))
                .map_err(io)
        };
        let (lo, hi) = (blob_key(self.tag, &[0; 32]), blob_key(self.tag, &[255; 32]));
        let (n, b) = (stored(&self.nodes)?, stored(&self.buckets)?);
        let x = (self.blobs.range(&lo..=&hi).map_err(io)?)
            .try_fold(0u64, |n, x| x.map(|_| n + 1))
            .map_err(io)?;
        if (nodes, buckets, blobs) != (n, b, x) {
            return damaged(format!(
                "tree {}: {nodes} nodes, {buckets} buckets and {blobs} blobs belong to it, {n}, {b} \
                 and {x} are stored",
                self.tag
            ));
        }
        Ok(self.root.map_or(0, |r| r.count)) // each count was checked against its children
    }
}

impl Source for View {
    fn root(&self) -> Result<Option<Ref>, StateErr> {
        Ok(self.root)
    }
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr> {
        let k = rec_key(self.tag, id);
        let Some(v) = self.nodes.get(&k).map_err(io)? else {
            return Ok(None);
        };
        match unseal(&k, v.value()) {
            Some(b) if b.len() == 2 * REF_LEN => Ok(Some((Ref::dec(b), Ref::dec(&b[REF_LEN..])))),
            _ => damaged(format!("checksum of tree node {}", hex::encode(&id.0[..8]))),
        }
    }
    fn bucket(&self, id: &NodeId) -> Result<Option<Bucket>, StateErr> {
        let k = rec_key(self.tag, id);
        let Some(v) = self.buckets.get(&k).map_err(io)? else {
            return Ok(None);
        };
        match unseal(&k, v.value()).and_then(split_bucket) {
            Some(b) => Ok(Some(b)),
            None => damaged(format!("checksum of entries {}", hex::encode(&id.0[..8]))),
        }
    }
    fn blob(&self, key: &Hash) -> Result<Option<Vec<u8>>, StateErr> {
        let k = blob_key(self.tag, key);
        let Some(v) = self.blobs.get(&k).map_err(io)? else {
            return Ok(None);
        };
        match unseal(&k, v.value()) {
            Some(b) => Ok(Some(b.to_vec())),
            None => damaged(format!("checksum of data {}", hex::encode(&key[..8]))),
        }
    }
}

const KEYS_MAGIC: &[u8; 8] = b"QKEYS\0\0\x01";
/// ML-DSA-65 public key.
const PK_LEN: usize = 1952;

/// Public keys, appended once each: an 8-byte header, then keys of 1,952 bytes. Keys are numbered from 0.
/// Append and `sync` before committing a record that names them; keys after the last committed one are
/// left from a crash and are cut at the next `open`.
pub struct KeyFile {
    f: File,
    path: std::path::PathBuf,
    count: u64,
}

impl KeyFile {
    /// `committed`: how many keys the database refers to.
    pub fn open(path: &Path, committed: u64) -> Result<KeyFile, StateErr> {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(io)?;
        let len = f.metadata().map_err(io)?.len();
        let want = 8 + committed * PK_LEN as u64;
        if len < want && (committed > 0 || len > 8) {
            return damaged(format!("key file has {len} bytes, {want} are committed"));
        }
        let mut head = [0; 8];
        if len < 8 {
            f.set_len(0).map_err(io)?;
            f.write_all(KEYS_MAGIC).map_err(io)?;
            if let Some(d) = path.parent() {
                crate::store::sync_dir(d).map_err(io)?; // the new file's name must survive too
            }
        } else {
            f.read_exact(&mut head).map_err(io)?;
            if &head != KEYS_MAGIC {
                return damaged("key file header");
            }
            f.set_len(want).map_err(io)?;
        }
        f.sync_all().map_err(io)?;
        Ok(KeyFile {
            f,
            path: path.into(),
            count: committed,
        })
    }
    /// For checking only: changes nothing, and ignores keys after the committed ones.
    pub fn open_read(path: &Path, committed: u64) -> Result<KeyFile, StateErr> {
        let mut f = File::open(path).map_err(io)?;
        let len = f.metadata().map_err(io)?.len();
        let want = 8 + committed * PK_LEN as u64;
        let mut head = [0; 8];
        if len < want {
            return damaged(format!("key file has {len} bytes, {want} are committed"));
        }
        f.read_exact(&mut head).map_err(io)?;
        if &head != KEYS_MAGIC {
            return damaged("key file header");
        }
        Ok(KeyFile {
            f,
            path: path.into(),
            count: committed,
        })
    }
    pub fn count(&self) -> u64 {
        self.count
    }
    /// Append a key (not durable until `sync`); returns its number.
    pub fn append(&mut self, pk: &[u8]) -> Result<u64, StateErr> {
        if pk.len() != PK_LEN {
            return Err(StateErr::Io(format!("public key of {} bytes", pk.len())));
        }
        self.f
            .seek(SeekFrom::Start(8 + self.count * PK_LEN as u64))
            .and_then(|_| self.f.write_all(pk))
            .map_err(io)?;
        self.count += 1;
        Ok(self.count - 1)
    }
    pub fn sync(&self) -> Result<(), StateErr> {
        self.f.sync_data().map_err(io)
    }
    /// Another handle to the file, to `sync_data` it from another thread.
    pub fn handle(&self) -> Result<File, StateErr> {
        crate::dbfile::sync_handle(&self.f, &self.path).map_err(io)
    }
    /// A reader of the keys there are now.
    pub fn reader(&self) -> Result<KeyReader, StateErr> {
        let f = File::open(&self.path).map_err(io)?;
        Ok(KeyReader {
            f: Arc::new(Mutex::new(f)),
            count: self.count,
        })
    }
    /// Key number `i`, which must be the key of `owner`.
    pub fn get(&mut self, i: u64, owner: &Address) -> Result<Vec<u8>, StateErr> {
        read_key(&mut self.f, self.count, i, owner)
    }
}

/// Reads keys while others are appended.
#[derive(Clone)]
pub struct KeyReader {
    f: Arc<Mutex<File>>,
    count: u64,
}
impl KeyReader {
    /// The same file, with the keys `f` has now.
    pub fn upto(&self, f: &KeyFile) -> KeyReader {
        KeyReader {
            f: self.f.clone(),
            count: f.count,
        }
    }
    pub fn get(&self, i: u64, owner: &Address) -> Result<Vec<u8>, StateErr> {
        read_key(&mut self.f.lock().unwrap(), self.count, i, owner)
    }
}

fn read_key(f: &mut File, count: u64, i: u64, owner: &Address) -> Result<Vec<u8>, StateErr> {
    if i >= count {
        return damaged(format!(
            "public key {i} is not in the file, which has {count}"
        ));
    }
    let mut pk = vec![0; PK_LEN];
    f.seek(SeekFrom::Start(8 + i * PK_LEN as u64))
        .and_then(|_| f.read_exact(&mut pk))
        .map_err(io)?;
    if address_of(&pk) != *owner {
        return damaged(format!("public key {i} is not the key of its account"));
    }
    Ok(pk)
}

/// An account as stored: the public key is a number in the `KeyFile`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountRec {
    pub address: Address,
    pub balance: u64,
    pub nonce: u64,
    pub key: Option<u64>,
}

impl AccountRec {
    /// Tree key in the accounts tree (`chain::Accounts`, tag 1).
    pub fn tree_key(a: &Address) -> Hash {
        crate::smt::tree_key(ACCOUNTS_TAG, a)
    }
    /// The hash the state root commits to: the same bytes as `Account::leaf_bytes`.
    fn value_hash(&self) -> Hash {
        sha3(&crate::codec::to_vec(&(self.balance, self.nonce, self.key.is_some())).unwrap())
    }
    pub fn entry(&self) -> Entry {
        (self.value_hash(), crate::codec::to_vec(self).unwrap())
    }
    /// Decode an entry returned by `get` and check that its fields are what the tree commits to.
    pub fn from_entry(key: &Hash, e: &Entry) -> Result<AccountRec, StateErr> {
        let Ok(r) = crate::codec::from_slice::<AccountRec>(&e.1) else {
            return damaged("account record cannot be decoded");
        };
        if r.value_hash() != e.0 || AccountRec::tree_key(&r.address) != *key {
            return damaged("account record does not match its tree entry");
        }
        Ok(r)
    }
}
/// Tag of the accounts tree, as in `chain::Accounts`.
pub const ACCOUNTS_TAG: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Account, Accounts};
    use crate::smt::Smt;
    use redb::{Database, ReadableDatabase};

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("qchain-statedb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn db(d: &Path) -> Database {
        let db = Database::create(d.join("s.redb")).unwrap();
        let w = db.begin_write().unwrap();
        create(&w, &[1, 2, 3, 255]).unwrap();
        w.commit().unwrap();
        db
    }
    fn view(db: &Database, tag: u8) -> View {
        View::open(&db.begin_read().unwrap(), tag).unwrap()
    }
    fn commit(db: &Database, tag: u8, c: &Changes) {
        let w = db.begin_write().unwrap();
        write(&w, tag, c).unwrap();
        w.commit().unwrap();
    }
    fn h(i: u64) -> Hash {
        sha3(&i.to_le_bytes())
    }
    fn e(i: u64) -> Entry {
        (h(i), i.to_le_bytes().to_vec())
    }
    /// Some payloads are just at, some over the length that is stored apart.
    fn any(i: u64) -> Entry {
        let n = [8, INLINE, INLINE + 1, 5000][(i % 4) as usize];
        (h(i), vec![i as u8; n])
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
    }
    /// Keys as in real trees, or crowded ones that share long prefixes.
    fn key(crowded: bool, i: u64) -> Hash {
        if crowded {
            let mut k = [0; 32];
            k[0] = (i % 3) as u8;
            k[30..].copy_from_slice(&(i as u16).to_be_bytes());
            k
        } else {
            h(i)
        }
    }

    #[test]
    fn roots_equal_the_in_memory_tree_through_batches_layers_and_commits() {
        for crowded in [false, true] {
            let d = dir(&format!("eq{crowded}"));
            let db = db(&d);
            let (mut mem, mut model) = (Smt::default(), BTreeMap::<Hash, Entry>::new());
            let mut rng = Rng(7);
            for round in 0..150u64 {
                let v = view(&db, 3);
                let mut pending: Option<Changes> = None;
                // one to three unwritten steps on top of each other, then one commit
                for _ in 0..1 + rng.next() % 3 {
                    let mut ups = BTreeMap::new();
                    // every tenth round removes a lot, so nodes collapse and the tree empties
                    let dels = if round % 10 == 9 { 90 } else { 30 };
                    for _ in 0..rng.next() % 60 {
                        let k = key(crowded, rng.next() % 200);
                        let put = rng.next() % 100 >= dels;
                        ups.insert(k, put.then(|| any(rng.next())));
                    }
                    for (k, u) in &ups {
                        match u {
                            Some(x) => {
                                mem.insert(*k, x.0);
                                model.insert(*k, x.clone());
                            }
                            None => {
                                mem.remove(k);
                                model.remove(k);
                            }
                        }
                    }
                    let c = match &pending {
                        None => apply(&v, &ups).unwrap(),
                        Some(p) => apply(
                            &Layer {
                                under: &v,
                                changes: p,
                            },
                            &ups,
                        )
                        .unwrap(),
                    };
                    assert_eq!(c.root(), mem.root(), "round {round} crowded {crowded}");
                    assert_eq!(c.len(), mem.len() as u64);
                    match &mut pending {
                        None => pending = Some(c),
                        Some(p) => p.merge(c),
                    }
                }
                let p = pending.unwrap();
                let over = Layer {
                    under: &v,
                    changes: &p,
                };
                for i in 0..210 {
                    let k = key(crowded, i);
                    assert_eq!(get(&over, &k).unwrap().as_ref(), model.get(&k));
                }
                commit(&db, 3, &p);
                let after = view(&db, 3);
                assert_eq!(root_hash(&after).unwrap(), mem.root());
                let mut seen = BTreeMap::new();
                after
                    .verify(|k, x| {
                        seen.insert(*k, x.clone());
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(seen, model, "exactly the model's entries are stored");
            }
            // delete everything: nothing is left behind
            let all = model.keys().map(|k| (*k, None)).collect();
            commit(&db, 3, &apply(&view(&db, 3), &all).unwrap());
            assert_eq!(root_hash(&view(&db, 3)).unwrap(), [0; 32]);
            assert_eq!(view(&db, 3).verify(|_, _| Ok(())).unwrap(), 0);
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    #[test]
    fn trees_with_different_tags_do_not_mix() {
        let d = dir("tags");
        let db = db(&d);
        for t in [1u8, 2, 255] {
            let ups = (0..50).map(|i| (h(i), Some(e(i * t as u64)))).collect();
            commit(&db, t, &apply(&view(&db, t), &ups).unwrap());
        }
        let gone = (0..50).map(|i| (h(i), None)).collect();
        commit(&db, 2, &apply(&view(&db, 2), &gone).unwrap());
        assert_eq!(view(&db, 1).verify(|_, _| Ok(())).unwrap(), 50);
        assert_eq!(view(&db, 2).verify(|_, _| Ok(())).unwrap(), 0);
        assert_eq!(view(&db, 255).verify(|_, _| Ok(())).unwrap(), 50);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_dropped_transaction_changes_nothing_and_old_views_stay() {
        let d = dir("drop");
        let db = db(&d);
        let a = (0..100).map(|i| (h(i), Some(e(i)))).collect();
        commit(&db, 1, &apply(&view(&db, 1), &a).unwrap());
        let old = view(&db, 1);
        let before = root_hash(&old).unwrap();
        let b = (50..150)
            .map(|i| (h(i), (i % 2 == 0).then(|| e(i + 1000))))
            .collect();
        let c = apply(&old, &b).unwrap();
        let w = db.begin_write().unwrap();
        write(&w, 1, &c).unwrap();
        drop(w); // aborted
        assert_eq!(root_hash(&view(&db, 1)).unwrap(), before);
        assert_eq!(view(&db, 1).verify(|_, _| Ok(())).unwrap(), 100);
        commit(&db, 1, &c);
        assert_eq!(root_hash(&view(&db, 1)).unwrap(), c.root());
        assert_eq!(root_hash(&old).unwrap(), before);
        assert_eq!(old.verify(|_, _| Ok(())).unwrap(), 100);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Change stored bytes directly, with and without a matching checksum: every read that passes
    /// through them must fail, and none may return a wrong answer.
    #[test]
    fn changed_or_missing_records_are_never_believed() {
        type Table = TableDefinition<'static, &'static [u8; 35], &'static [u8]>;
        let d = dir("damage");
        let db = db(&d);
        let n = 120u64;
        let ups = (0..n).map(|i| (h(i), Some(e(i)))).collect();
        commit(&db, 1, &apply(&view(&db, 1), &ups).unwrap());
        let dump = |t: Table| -> Vec<([u8; 35], Vec<u8>)> {
            let r = db.begin_read().unwrap().open_table(t).unwrap();
            let it = r.iter().unwrap();
            it.map(|x| x.map(|(k, v)| (*k.value(), v.value().to_vec())).unwrap())
                .collect()
        };
        let (nodes, buckets) = (dump(NODES), dump(BUCKETS));
        assert_eq!(buckets.len(), nodes.len() + 1);
        assert!(nodes.len() > 6);
        let set = |t: Table, k: &[u8; 35], v: Option<&[u8]>| {
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(t).unwrap();
                match v {
                    Some(v) => drop(t.insert(k, v).unwrap()),
                    None => drop(t.remove(k).unwrap()),
                }
            }
            w.commit().unwrap();
        };
        let mut cases = 0;
        let mut check = |what: String| {
            let v = view(&db, 1);
            let mut hit = 0;
            for i in 0..n + 20 {
                match get(&v, &h(i)) {
                    Ok(x) => assert_eq!(x, (i < n).then(|| e(i)), "{what}: wrong answer for {i}"),
                    Err(StateErr::Damaged(_)) => hit += 1,
                    Err(x) => panic!("{what}: {x}"),
                }
            }
            assert!(hit > 0, "{what}: no read noticed");
            assert!(v.verify(|_, _| Ok(())).is_err(), "{what}: verify passed");
            // an update through it must fail as well, not build on it
            let all = (0..n).map(|i| (h(i), Some(e(i + 1)))).collect();
            assert!(apply(&v, &all).is_err(), "{what}: apply passed");
            cases += 1;
        };
        for (j, (k, v)) in nodes.iter().enumerate() {
            set(NODES, k, None);
            check(format!("node {j} missing"));
            // every byte of the record in turn over the nodes, several in each (all of them would take minutes in a debug build)
            for at in (j % 13..2 * REF_LEN).step_by(13) {
                let mut bad = v.clone();
                bad[at] ^= 1 << (j % 8);
                set(NODES, k, Some(&bad));
                check(format!("node {j} byte {at}"));
                // same change with a correct checksum: hash, count and placement must catch it
                bad.truncate(bad.len() - 4);
                set(NODES, k, Some(&seal(k, bad)));
                check(format!("node {j} byte {at}, checksum fixed"));
            }
            set(NODES, k, Some(v));
        }
        for (j, (k, v)) in buckets.iter().enumerate() {
            set(BUCKETS, k, None);
            check(format!("bucket {j} missing"));
            let body = &v[..v.len() - 4];
            // one entry is 32 + 32 + 4 + 8 bytes here; the payload is not in the hash, so only the
            // record's CRC protects it (typed readers check it: `AccountRec::from_entry`)
            let entry = 76 * (j % (body.len() / 76));
            for at in (j % 11..76).step_by(11) {
                let mut bad = v.clone();
                bad[entry + at] ^= 1 << (j % 8);
                set(BUCKETS, k, Some(&bad));
                check(format!("bucket {j} byte {at}"));
                if at < 68 {
                    bad.truncate(bad.len() - 4);
                    set(BUCKETS, k, Some(&seal(k, bad)));
                    check(format!("bucket {j} byte {at}, checksum fixed"));
                }
            }
            // an entry dropped, repeated, or two swapped, with a correct checksum
            let e0 = body[..76].to_vec();
            set(BUCKETS, k, Some(&seal(k, body[76..].to_vec())));
            check(format!("bucket {j}: entry dropped"));
            set(BUCKETS, k, Some(&seal(k, [&e0, body].concat())));
            check(format!("bucket {j}: entry repeated"));
            if body.len() > 76 {
                let swapped = [&body[76..152], &e0, &body[152..]].concat();
                set(BUCKETS, k, Some(&seal(k, swapped)));
                check(format!("bucket {j}: entries out of order"));
            }
            let other = &buckets[(j + 1) % buckets.len()].1;
            set(BUCKETS, k, Some(other));
            check(format!("bucket {j} replaced by another"));
            set(
                BUCKETS,
                k,
                Some(&seal(k, other[..other.len() - 4].to_vec())),
            );
            check(format!("bucket {j} replaced by another, checksum fixed"));
            set(BUCKETS, k, Some(v));
        }
        assert!(cases > 300, "{cases}");
        assert_eq!(view(&db, 1).verify(|_, _| Ok(())).unwrap(), n);
        // a tree whose root record is gone or changed is damage, not an empty tree
        for bad in [None, Some(seal(&[1], vec![])), Some(vec![0; 78])] {
            let w = db.begin_write().unwrap();
            let had = {
                let mut t = w.open_table(ROOTS).unwrap();
                let had = t.get(1).unwrap().unwrap().value().to_vec();
                match &bad {
                    Some(v) => drop(t.insert(1, v.as_slice()).unwrap()),
                    None => drop(t.remove(1).unwrap()),
                }
                had
            };
            w.commit().unwrap();
            // an "empty" root with a good checksum opens, but verify finds the records it hides
            let r = View::open(&db.begin_read().unwrap(), 1).and_then(|v| v.verify(|_, _| Ok(())));
            assert!(matches!(r, Err(StateErr::Damaged(_))), "{r:?}");
            let w = db.begin_write().unwrap();
            w.open_table(ROOTS)
                .unwrap()
                .insert(1, had.as_slice())
                .unwrap();
            w.commit().unwrap();
        }
        assert_eq!(view(&db, 1).verify(|_, _| Ok(())).unwrap(), n);
        // data stored apart: missing, changed, of another length, of another entry
        let ups = (0..3)
            .map(|i| (h(i), Some((h(i), vec![i as u8; 1000]))))
            .collect();
        commit(&db, 2, &apply(&view(&db, 2), &ups).unwrap());
        let ks: Vec<[u8; 33]> = (0..3).map(|i| blob_key(2, &h(i))).collect();
        let put = |v: Option<Vec<u8>>| {
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(BLOBS).unwrap();
                match v {
                    Some(v) => drop(t.insert(&ks[0], v.as_slice()).unwrap()),
                    None => drop(t.remove(&ks[0]).unwrap()),
                }
            }
            w.commit().unwrap();
        };
        let mut raw = seal(&ks[0], vec![0; 1000]);
        raw[500] ^= 1;
        for bad in [
            None,
            Some(raw),
            Some(seal(&ks[0], vec![0; 999])),
            Some(seal(&ks[1], vec![0; 1000])),
        ] {
            put(bad);
            let v = view(&db, 2);
            assert!(matches!(get(&v, &h(0)), Err(StateErr::Damaged(_))));
            assert_eq!(get(&v, &h(1)).unwrap().unwrap().1, vec![1; 1000]);
            assert!(v.verify(|_, _| Ok(())).is_err());
        }
        put(Some(seal(&ks[0], vec![0; 1000])));
        assert_eq!(view(&db, 2).verify(|_, _| Ok(())).unwrap(), 3);
        // a stray record (nothing points to it) is found by verify
        let mut k = buckets[0].0;
        k[32] ^= 1;
        set(BUCKETS, &k, Some(&seal(&k, vec![0; 76])));
        assert!(view(&db, 1).verify(|_, _| Ok(())).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn accounts_give_the_chain_state_root_and_read_back() {
        let d = dir("accounts");
        let db = db(&d);
        let mut keys = KeyFile::open(&d.join("keys.dat"), 0).unwrap();
        let mut mem = Accounts::default();
        let mut key_no = BTreeMap::<Address, u64>::new();
        let mut rng = Rng(3);
        let pk = |i: u64| -> Vec<u8> { (0..61).flat_map(|j| h(i * 100 + j)).collect() };
        for block in 0..40u64 {
            let mut ups = BTreeMap::new();
            for _ in 0..25 {
                let i = rng.next() % 300;
                let a = address_of(&pk(i));
                let spends = rng.next().is_multiple_of(2);
                let acct = mem.entry(a).or_default();
                acct.balance = rng.next();
                if spends {
                    acct.nonce += 1;
                    acct.pk = Some(pk(i));
                    key_no
                        .entry(a)
                        .or_insert_with(|| keys.append(&pk(i)).unwrap());
                }
                let r = AccountRec {
                    address: a,
                    balance: acct.balance,
                    nonce: acct.nonce,
                    key: key_no.get(&a).copied(),
                };
                ups.insert(AccountRec::tree_key(&a), Some(r.entry()));
            }
            keys.sync().unwrap();
            let c = apply(&view(&db, ACCOUNTS_TAG), &ups).unwrap();
            assert_eq!(c.root(), mem.root(), "block {block}");
            commit(&db, ACCOUNTS_TAG, &c);
        }
        let v = view(&db, ACCOUNTS_TAG);
        for (a, want) in &mem {
            let k = AccountRec::tree_key(a);
            let r = AccountRec::from_entry(&k, &get(&v, &k).unwrap().unwrap()).unwrap();
            let got = Account {
                balance: r.balance,
                nonce: r.nonce,
                pk: r.key.map(|i| keys.get(i, a).unwrap()),
            };
            assert_eq!(&got, want);
        }
        assert_eq!(
            v.verify(|k, x| AccountRec::from_entry(k, x).map(|_| ()))
                .unwrap(),
            mem.len() as u64
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn key_file_cuts_what_was_not_committed_and_refuses_the_rest() {
        let d = dir("keys");
        let p = d.join("keys.dat");
        let pk = |i: u8| vec![i; PK_LEN];
        let mut f = KeyFile::open(&p, 0).unwrap();
        for i in 0..5 {
            assert_eq!(f.append(&pk(i)).unwrap(), i as u64);
        }
        assert!(f.append(&[0; 10]).is_err());
        f.sync().unwrap();
        drop(f);
        // the database had committed three keys, and the fifth write was torn
        OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(8 + 4 * PK_LEN as u64 + 100)
            .unwrap();
        let mut f = KeyFile::open(&p, 3).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 8 + 3 * PK_LEN as u64);
        assert_eq!(f.get(2, &address_of(&pk(2))).unwrap(), pk(2));
        assert!(matches!(
            f.get(2, &address_of(&pk(1))),
            Err(StateErr::Damaged(_))
        ));
        assert!(matches!(
            f.get(3, &address_of(&pk(3))),
            Err(StateErr::Damaged(_))
        ));
        assert_eq!(f.append(&pk(9)).unwrap(), 3);
        drop(f);
        // fewer keys than committed, or another file: refused, not repaired
        assert!(matches!(KeyFile::open(&p, 5), Err(StateErr::Damaged(_))));
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 8 + 4 * PK_LEN as u64);
        let mut raw = std::fs::read(&p).unwrap();
        raw[0] ^= 1;
        std::fs::write(&p, &raw).unwrap();
        assert!(matches!(KeyFile::open(&p, 4), Err(StateErr::Damaged(_))));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
