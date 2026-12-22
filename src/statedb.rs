//! Phase 2, step 1 (docs/STORAGE.md): the protocol 3 Merkle trees and their entries on disk.
//!
//! **Not used by the node yet.** The node still keeps its state in memory (`smt::TMap`). This module is
//! the storage layer it will move to, tested against the in-memory trees: for the same entries the root
//! here must be byte for byte the root `smt` computes, because roots are consensus. The table layout is not
//! final: at 10M accounts its commits are slower than the block time (docs/BENCHMARKS.md).
//!
//! One tree is the crit-bit tree of `smt`, kept in two redb tables (shared by all trees, told apart by a
//! tag byte):
//! - `state_nodes`: inner nodes, `tag ‖ prefix (32) ‖ split bit (u16 BE)` -> both children, each as
//!   `prefix or leaf key (32) ‖ split bit (u16 BE, 256 = leaf) ‖ hash (32)`, then a CRC32C;
//! - `state_entries`: leaves, `tag ‖ tree key (32)` -> `value hash (32) ‖ payload ‖ CRC32C`. The payload
//!   is whatever the caller stores for that entry (for an account: `AccountRec`).
//!
//! `state_roots` holds each tree's root reference and entry count.
//!
//! Changing a tree does not write to the database: `apply` reads the nodes on the changed paths and
//! returns `Changes` (nodes and entries to put or delete, and the new root). A proposal can therefore be
//! executed and its root checked before it is final, on top of other unwritten changes (`Layer`), and
//! dropped without a trace. `write` puts the changes of a finalized block into the caller's write
//! transaction, so state, block height and indexes can be committed together or not at all.
//!
//! Nothing read is trusted: every node and entry carries a CRC over its key and value, and its hash is
//! recomputed and compared with the one its parent holds, up to the root. Anything that does not match is
//! `StateErr::Damaged`; it is never treated as "not there".
//!
//! Public keys (1,952 bytes, written once, never changed) go to an append-only file, `KeyFile`
//! (docs/BENCHMARKS.md: as B-tree values they leave pages half full). An account's record holds the
//! position; a key read back must hash to the account's address.

use crate::crypto::{Address, Hash, address_of, sha3};
use redb::{ReadOnlyTable, ReadTransaction, ReadableTable, TableDefinition, WriteTransaction};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const NODES: TableDefinition<&[u8; 35], &[u8]> = TableDefinition::new("state_nodes");
const ENTRIES: TableDefinition<&[u8; 33], &[u8]> = TableDefinition::new("state_entries");
const ROOTS: TableDefinition<u8, &[u8]> = TableDefinition::new("state_roots");

/// Split bit of a leaf reference (inner nodes split at 0..=255).
const LEAF: u16 = 256;
const REF_LEN: usize = 32 + 2 + 32;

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

fn io(e: impl std::fmt::Display) -> StateErr {
    StateErr::Io(e.to_string())
}
fn damaged<T>(what: impl Into<String>) -> Result<T, StateErr> {
    Err(StateErr::Damaged(what.into()))
}

/// A subtree: where it is stored and its hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ref {
    /// leaf: its key; inner node: the bits its keys share, then zeros
    key: Hash,
    bit: u16,
    hash: Hash,
}

impl Ref {
    fn enc(&self) -> [u8; REF_LEN] {
        let mut v = [0; REF_LEN];
        v[..32].copy_from_slice(&self.key);
        v[32..34].copy_from_slice(&self.bit.to_be_bytes());
        v[34..].copy_from_slice(&self.hash);
        v
    }
    fn dec(v: &[u8]) -> Ref {
        Ref {
            key: v[..32].try_into().unwrap(),
            bit: u16::from_be_bytes([v[32], v[33]]),
            hash: v[34..REF_LEN].try_into().unwrap(),
        }
    }
}

type NodeId = (Hash, u16);
/// value hash, payload
pub type Entry = (Hash, Vec<u8>);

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
    fn root(&self) -> Result<(Option<Ref>, u64), StateErr>;
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr>;
    fn entry(&self, key: &Hash) -> Result<Option<Entry>, StateErr>;
}

fn load_node(s: &(impl Source + ?Sized), r: &Ref) -> Result<(Ref, Ref), StateErr> {
    let at = || format!("tree node {} at bit {}", hex::encode(&r.key[..8]), r.bit);
    let Some((a, b)) = s.node(&(r.key, r.bit))? else {
        return damaged(format!("{} is missing", at()));
    };
    let placed = |c: &Ref, side: bool| {
        c.bit > r.bit
            && c.bit <= LEAF
            && first_diff(&c.key, &r.key) >= r.bit
            && bit(&c.key, r.bit) == side
    };
    if inner_hash(r.bit, &a.hash, &b.hash) != r.hash || !placed(&a, false) || !placed(&b, true) {
        return damaged(format!("{} does not match its parent", at()));
    }
    Ok((a, b))
}

/// The entry under `key`, checked against the root on the way down. `None` is also checked: the path
/// ends at another key.
pub fn get(s: &(impl Source + ?Sized), key: &Hash) -> Result<Option<Entry>, StateErr> {
    let (Some(mut r), _) = s.root()? else {
        return Ok(None);
    };
    while r.bit < LEAF {
        if first_diff(key, &r.key) < r.bit {
            // the node's own hash vouches for its place only once it is loaded
            load_node(s, &r)?;
            return Ok(None);
        }
        let (a, b) = load_node(s, &r)?;
        r = if bit(key, r.bit) { b } else { a };
    }
    let Some(e) = s.entry(&r.key)? else {
        return damaged(format!("entry {} is missing", hex::encode(&r.key[..8])));
    };
    if leaf_hash(&r.key, &e.0) != r.hash {
        return damaged(format!(
            "entry {} does not match its tree",
            hex::encode(&r.key[..8])
        ));
    }
    Ok((r.key == *key).then_some(e))
}

/// The root hash of a source (32 zero bytes for an empty tree), as `smt::Smt::root`.
pub fn root_hash(s: &(impl Source + ?Sized)) -> Result<Hash, StateErr> {
    Ok(s.root()?.0.map_or([0; 32], |r| r.hash))
}

/// What a set of updates changes in one tree. `None` = delete.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    root: Option<Ref>,
    len: u64,
    nodes: BTreeMap<NodeId, Option<(Ref, Ref)>>,
    entries: BTreeMap<Hash, Option<Entry>>,
}

impl Changes {
    pub fn root(&self) -> Hash {
        self.root.map_or([0; 32], |r| r.hash)
    }
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// (tree nodes, entries) this will put or delete.
    pub fn size(&self) -> (usize, usize) {
        (self.nodes.len(), self.entries.len())
    }
    /// Take in the changes made on top of these (by `apply` on a `Layer` over them).
    pub fn merge(&mut self, newer: Changes) {
        self.root = newer.root;
        self.len = newer.len;
        self.nodes.extend(newer.nodes);
        self.entries.extend(newer.entries);
    }
}

/// Unwritten changes on top of another source.
pub struct Layer<'a, S: Source + ?Sized> {
    pub under: &'a S,
    pub changes: &'a Changes,
}

impl<S: Source + ?Sized> Source for Layer<'_, S> {
    fn root(&self) -> Result<(Option<Ref>, u64), StateErr> {
        Ok((self.changes.root, self.changes.len))
    }
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr> {
        match self.changes.nodes.get(id) {
            Some(n) => Ok(*n),
            None => self.under.node(id),
        }
    }
    fn entry(&self, key: &Hash) -> Result<Option<Entry>, StateErr> {
        match self.changes.entries.get(key) {
            Some(e) => Ok(e.clone()),
            None => self.under.entry(key),
        }
    }
}

type Update<'a> = (&'a Hash, &'a Option<Entry>);

/// Put (`Some`) or delete (`None`) entries by tree key. The result depends only on the resulting set of
/// entries, not on how the updates are grouped into calls. Deleting a key that is not there does nothing.
pub fn apply(
    s: &(impl Source + ?Sized),
    updates: &BTreeMap<Hash, Option<Entry>>,
) -> Result<Changes, StateErr> {
    let (root, len) = s.root()?;
    let mut c = Changes {
        root,
        len,
        ..Default::default()
    };
    let ups: Vec<Update> = updates.iter().collect();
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
    let Some(r) = cur else {
        ups.retain(|u| u.1.is_some());
        return Ok(build(c, &ups));
    };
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
        let (a, b) = if bit(&r.key, split) {
            (new, same)
        } else {
            (same, new)
        };
        return Ok(join(c, split, a, b));
    }
    if r.bit == LEAF {
        // every remaining key is this leaf's key, so there is exactly one update
        return Ok(match ups[0].1 {
            Some(e) => Some(put_leaf(c, &r.key, e, false)),
            None => {
                c.entries.insert(r.key, None);
                c.len -= 1;
                None
            }
        });
    }
    let (a, b) = load_node(s, &r)?;
    let (right, left): (Vec<Update>, Vec<Update>) =
        ups.into_iter().partition(|(k, _)| bit(k, r.bit));
    let na = go(s, c, Some(a), left)?;
    let nb = go(s, c, Some(b), right)?;
    if (na, nb) == (Some(a), Some(b)) {
        return Ok(cur);
    }
    if na.is_none() || nb.is_none() {
        c.nodes.insert((r.key, r.bit), None);
    }
    Ok(join(c, r.bit, na, nb))
}

fn put_leaf(c: &mut Changes, key: &Hash, e: &Entry, new: bool) -> Ref {
    c.entries.insert(*key, Some(e.clone()));
    c.len += new as u64;
    Ref {
        key: *key,
        bit: LEAF,
        hash: leaf_hash(key, &e.0),
    }
}

/// An inner node at bit `b` over two subtrees, or the one that is left.
fn join(c: &mut Changes, b: u16, l: Option<Ref>, r: Option<Ref>) -> Option<Ref> {
    let (Some(l), Some(r)) = (l, r) else {
        return l.or(r);
    };
    let key = prefix(&l.key, b);
    c.nodes.insert((key, b), Some((l, r)));
    Some(Ref {
        key,
        bit: b,
        hash: inner_hash(b, &l.hash, &r.hash),
    })
}

/// A tree of new entries only (sorted by key, all `Some`).
fn build(c: &mut Changes, ups: &[Update]) -> Option<Ref> {
    match ups {
        [] => None,
        [(k, e)] => Some(put_leaf(c, k, e.as_ref().unwrap(), true)),
        _ => {
            let b = first_diff(ups[0].0, ups[ups.len() - 1].0);
            let mid = ups.partition_point(|(k, _)| !bit(k, b));
            let l = build(c, &ups[..mid]);
            let r = build(c, &ups[mid..]);
            join(c, b, l, r)
        }
    }
}

fn node_key(tag: u8, id: &NodeId) -> [u8; 35] {
    let mut k = [0; 35];
    k[0] = tag;
    k[1..33].copy_from_slice(&id.0);
    k[33..].copy_from_slice(&id.1.to_be_bytes());
    k
}
fn entry_key(tag: u8, key: &Hash) -> [u8; 33] {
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

/// Write one tree's changes into the caller's transaction. They must have been made by `apply` on the
/// state this transaction starts from.
pub fn write(w: &WriteTransaction, tag: u8, c: &Changes) -> Result<(), StateErr> {
    let mut nodes = w.open_table(NODES).map_err(io)?;
    for (id, n) in &c.nodes {
        let k = node_key(tag, id);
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
    let mut entries = w.open_table(ENTRIES).map_err(io)?;
    for (key, e) in &c.entries {
        let k = entry_key(tag, key);
        match e {
            Some((h, payload)) => {
                let v = seal(&k, [&h[..], payload].concat());
                entries.insert(&k, v.as_slice()).map_err(io)?;
            }
            None => {
                entries.remove(&k).map_err(io)?;
            }
        }
    }
    let mut body = c.len.to_be_bytes().to_vec();
    if let Some(r) = &c.root {
        body.extend(r.enc());
    }
    let mut roots = w.open_table(ROOTS).map_err(io)?;
    roots
        .insert(tag, seal(&[tag], body).as_slice())
        .map_err(io)?;
    Ok(())
}

/// One tree as of a read transaction: later commits do not change what it shows.
pub struct View {
    tag: u8,
    nodes: ReadOnlyTable<&'static [u8; 35], &'static [u8]>,
    entries: ReadOnlyTable<&'static [u8; 33], &'static [u8]>,
    root: Option<Ref>,
    len: u64,
}

impl View {
    pub fn open(r: &ReadTransaction, tag: u8) -> Result<View, StateErr> {
        let roots = r.open_table(ROOTS).map_err(io)?;
        let (root, len) = match roots.get(tag).map_err(io)? {
            None => return damaged(format!("root record of tree {tag} is missing")),
            Some(v) => {
                let b = unseal(&[tag], v.value()).filter(|b| [8, 8 + REF_LEN].contains(&b.len()));
                let Some(b) = b else {
                    return damaged(format!("root record of tree {tag}"));
                };
                let len = u64::from_be_bytes(b[..8].try_into().unwrap());
                let root = (b.len() > 8).then(|| Ref::dec(&b[8..]));
                if root.is_some() != (len > 0) || root.is_some_and(|r| r.bit > LEAF) {
                    return damaged(format!("root record of tree {tag}"));
                }
                (root, len)
            }
        };
        Ok(View {
            tag,
            nodes: r.open_table(NODES).map_err(io)?,
            entries: r.open_table(ENTRIES).map_err(io)?,
            root,
            len,
        })
    }

    /// Walk the whole tree and check every node and entry; also that nothing else is stored under this
    /// tag. `f` sees each entry. Returns the number of entries.
    pub fn verify(
        &self,
        mut f: impl FnMut(&Hash, &Entry) -> Result<(), StateErr>,
    ) -> Result<u64, StateErr> {
        let (mut leaves, mut inner) = (0u64, 0u64);
        let mut todo: Vec<Ref> = self.root.into_iter().collect();
        while let Some(r) = todo.pop() {
            if r.bit < LEAF {
                let (a, b) = load_node(self, &r)?;
                inner += 1;
                todo.extend([b, a]);
                continue;
            }
            match self.entry(&r.key)? {
                Some(e) if leaf_hash(&r.key, &e.0) == r.hash => {
                    leaves += 1;
                    f(&r.key, &e)?;
                }
                _ => return damaged(format!("entry {}", hex::encode(&r.key[..8]))),
            }
        }
        let (lo, hi) = (
            node_key(self.tag, &([0; 32], 0)),
            node_key(self.tag, &([255; 32], u16::MAX)),
        );
        let nodes = self
            .nodes
            .range(&lo..=&hi)
            .map_err(io)?
            .try_fold(0u64, |n, x| x.map(|_| n + 1))
            .map_err(io)?;
        let (lo, hi) = (
            entry_key(self.tag, &[0; 32]),
            entry_key(self.tag, &[255; 32]),
        );
        let entries = self
            .entries
            .range(&lo..=&hi)
            .map_err(io)?
            .try_fold(0u64, |n, x| x.map(|_| n + 1))
            .map_err(io)?;
        if (leaves, inner, entries) != (self.len, nodes, self.len) {
            return damaged(format!(
                "tree {}: {leaves} entries and {inner} nodes reachable, {entries} and {nodes} stored, \
                 {} expected",
                self.tag, self.len
            ));
        }
        Ok(leaves)
    }
}

impl Source for View {
    fn root(&self) -> Result<(Option<Ref>, u64), StateErr> {
        Ok((self.root, self.len))
    }
    fn node(&self, id: &NodeId) -> Result<Option<(Ref, Ref)>, StateErr> {
        let k = node_key(self.tag, id);
        let Some(v) = self.nodes.get(&k).map_err(io)? else {
            return Ok(None);
        };
        match unseal(&k, v.value()) {
            Some(b) if b.len() == 2 * REF_LEN => Ok(Some((Ref::dec(b), Ref::dec(&b[REF_LEN..])))),
            _ => damaged(format!("checksum of tree node {}", hex::encode(&id.0[..8]))),
        }
    }
    fn entry(&self, key: &Hash) -> Result<Option<Entry>, StateErr> {
        let k = entry_key(self.tag, key);
        let Some(v) = self.entries.get(&k).map_err(io)? else {
            return Ok(None);
        };
        match unseal(&k, v.value()).and_then(|b| b.split_first_chunk::<32>()) {
            Some((h, payload)) => Ok(Some((*h, payload.to_vec()))),
            None => damaged(format!("checksum of entry {}", hex::encode(&key[..8]))),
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
    /// Key number `i`, which must be the key of `owner`.
    pub fn get(&mut self, i: u64, owner: &Address) -> Result<Vec<u8>, StateErr> {
        if i >= self.count {
            return damaged(format!(
                "public key {i} of {} is not in the file",
                self.count
            ));
        }
        let mut pk = vec![0; PK_LEN];
        self.f
            .seek(SeekFrom::Start(8 + i * PK_LEN as u64))
            .and_then(|_| self.f.read_exact(&mut pk))
            .map_err(io)?;
        if address_of(&pk) != *owner {
            return damaged(format!("public key {i} is not the key of its account"));
        }
        Ok(pk)
    }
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
                        ups.insert(k, put.then(|| e(rng.next())));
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
        let d = dir("damage");
        let db = db(&d);
        let n = 40u64;
        let ups = (0..n).map(|i| (h(i), Some(e(i)))).collect();
        commit(&db, 1, &apply(&view(&db, 1), &ups).unwrap());
        let nodes: Vec<([u8; 35], Vec<u8>)> = view(&db, 1)
            .nodes
            .iter()
            .unwrap()
            .map(|x| x.map(|(k, v)| (*k.value(), v.value().to_vec())).unwrap())
            .collect();
        let entries: Vec<([u8; 33], Vec<u8>)> = view(&db, 1)
            .entries
            .iter()
            .unwrap()
            .map(|x| x.map(|(k, v)| (*k.value(), v.value().to_vec())).unwrap())
            .collect();
        assert_eq!((nodes.len(), entries.len()), (39, 40));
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
            cases += 1;
        };
        let set_node = |k: &[u8; 35], v: Option<&[u8]>| {
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(NODES).unwrap();
                match v {
                    Some(v) => drop(t.insert(k, v).unwrap()),
                    None => drop(t.remove(k).unwrap()),
                }
            }
            w.commit().unwrap();
        };
        let set_entry = |k: &[u8; 33], v: Option<&[u8]>| {
            let w = db.begin_write().unwrap();
            {
                let mut t = w.open_table(ENTRIES).unwrap();
                match v {
                    Some(v) => drop(t.insert(k, v).unwrap()),
                    None => drop(t.remove(k).unwrap()),
                }
            }
            w.commit().unwrap();
        };
        for (j, (k, v)) in nodes.iter().enumerate() {
            set_node(k, None);
            check(format!("node {j} missing"));
            // one byte in each field, a different place for each node
            for field in [0, 33, 34, 66, 99, 100] {
                let at = field
                    + if field % 33 == 0 || field == 34 || field == 100 {
                        j % 31
                    } else {
                        0
                    };
                let mut bad = v[..v.len() - 4].to_vec();
                bad[at] ^= 1 << (j % 8);
                let mut plain = bad.clone();
                plain.extend(&v[v.len() - 4..]);
                set_node(k, Some(&plain));
                check(format!("node {j} byte {at}"));
                // same change with a correct checksum: the hashes and the placement must catch it
                set_node(k, Some(&seal(k, bad)));
                check(format!("node {j} byte {at}, checksum fixed"));
            }
            set_node(k, Some(v));
        }
        for (j, (k, v)) in entries.iter().enumerate() {
            set_entry(k, None);
            check(format!("entry {j} missing"));
            let mut bad = v[..v.len() - 4].to_vec();
            bad[j % 32] ^= 1;
            set_entry(k, Some(&seal(k, bad)));
            check(format!("entry {j} value hash, checksum fixed"));
            let mut bad = v.clone();
            bad[33] ^= 1; // payload
            set_entry(k, Some(&bad));
            check(format!("entry {j} payload"));
            let other = &entries[(j + 1) % entries.len()].1;
            set_entry(k, Some(other));
            check(format!("entry {j} replaced by another entry"));
            set_entry(k, Some(v));
        }
        assert_eq!(cases, 39 * 13 + 40 * 4);
        assert_eq!(view(&db, 1).verify(|_, _| Ok(())).unwrap(), n);
        // a tree whose root record is gone or changed is damage, not an empty tree
        for bad in [None, Some(seal(&[1], vec![0; 8])), Some(vec![0; 78])] {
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
            // an "empty" root with a good checksum opens, but verify finds the entries it hides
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
        // a stray record (nothing points to it) is found by verify
        let mut k = entries[0].0;
        k[32] ^= 1;
        set_entry(&k, Some(&seal(&k, entries[0].1[..40].to_vec())));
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
