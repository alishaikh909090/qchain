//! Contracts' code, by its hash: all in memory, or on disk with only new code in memory (`--low-memory`, as
//! `accounts` for accounts).
use crate::crypto::{Hash, sha3};
use crate::mirror::read;
use crate::smt::{TMap, tree_key};
use crate::statedb::StateErr;
use crate::treebase::{TreeBase, stop};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::Error};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

pub const CODE_TAG: u8 = 8;
type Mem = TMap<Hash, Arc<Vec<u8>>, CODE_TAG>;

/// Code read lately, so that calling a contract again does not read and hash its code again. Named by hash,
/// so it is right for any state. Emptied when it holds this many bytes.
const RECENT: usize = 8 << 20;
#[derive(Default)]
pub struct Recent(Mutex<Kept>);
#[derive(Default)]
struct Kept {
    code: BTreeMap<Hash, Arc<Vec<u8>>>,
    bytes: usize,
}

#[derive(Clone)]
struct OnDisk {
    base: Arc<TreeBase>,
    recent: Arc<Recent>,
}

#[derive(Clone, Default)]
pub struct Code {
    /// all code, or over a base what was added since. Code is only ever removed in the transaction that
    /// added it (a deploy that failed), so nothing in the base is ever removed.
    mem: Mem,
    disk: Option<OnDisk>,
}

impl Code {
    pub fn on(base: Arc<TreeBase>, recent: Arc<Recent>) -> Code {
        Code {
            mem: Mem::default(),
            disk: Some(OnDisk { base, recent }),
        }
    }
    pub fn get(&self, h: &Hash) -> Option<Arc<Vec<u8>>> {
        if let Some(c) = self.mem.get(h) {
            return Some(c.clone());
        }
        let d = self.disk.as_ref()?;
        if let Some(c) = d.recent.0.lock().unwrap().code.get(h) {
            return Some(c.clone());
        }
        let k = tree_key(CODE_TAG, h);
        let e = d.base.get(&k)?;
        let c = read::<Hash, Arc<Vec<u8>>>(CODE_TAG, &k, &e, crate::smt::Leaf::leaf_bytes)
            .and_then(|(_, c)| match sha3(&c) == *h {
                true => Ok(c),
                false => Err(StateErr::Damaged(
                    "contract code is not what its hash says".into(),
                )),
            })
            .unwrap_or_else(|e| stop(d.base.dir(), &e));
        let mut r = d.recent.0.lock().unwrap();
        if r.bytes > RECENT {
            *r = Default::default();
        }
        r.bytes += c.len();
        r.code.insert(*h, c.clone());
        Some(c)
    }
    pub fn contains_key(&self, h: &Hash) -> bool {
        // the tree shows it; the code itself is not needed
        self.mem.contains_key(h)
            || (self.disk.as_ref()).is_some_and(|d| {
                d.recent.0.lock().unwrap().code.contains_key(h)
                    || d.base.get(&tree_key(CODE_TAG, h)).is_some()
            })
    }
    pub fn insert(&mut self, h: Hash, c: Arc<Vec<u8>>) {
        self.mem.insert(h, c);
    }
    /// Take back code that was added over the base.
    pub fn remove(&mut self, h: &Hash) {
        let was = self.mem.remove(h);
        assert!(
            was.is_some() || self.disk.is_none(),
            "code of the base removed"
        );
    }
    fn all(&self) -> &Mem {
        assert!(self.disk.is_none(), "all code asked for, but it is on disk");
        &self.mem
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Hash, &Arc<Vec<u8>>)> {
        self.all().iter()
    }
    pub fn len(&self) -> usize {
        self.disk.as_ref().map_or(0, |d| d.base.len()) + self.mem.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn root(&self) -> Hash {
        match &self.disk {
            None => self.mem.root(),
            Some(d) if self.mem.is_empty() => d.base.root(),
            Some(d) => {
                let ups = self.mem.iter().map(|(h, c)| {
                    let e = crate::mirror::entry(h, c, &crate::smt::Leaf::leaf_bytes(c));
                    (tree_key(CODE_TAG, h), Some(e))
                });
                d.base.root_with(&ups.collect())
            }
        }
    }
    pub fn forget_changes(&self) {
        self.mem.forget_changes();
    }
    /// What was added since `old` (or removed, in memory). With a base: since it, and it must be `old`'s.
    pub fn changed_since<'a>(&'a self, old: &'a Code) -> Vec<(&'a Hash, Option<&'a Arc<Vec<u8>>>)> {
        match &self.disk {
            None => self.mem.changed_since(old.all()).collect(),
            Some(d) => {
                let same = |o: &OnDisk| Arc::ptr_eq(&o.base, &d.base);
                assert!(
                    old.disk.as_ref().is_some_and(same) && old.mem.is_empty(),
                    "changes asked for since another state than the base"
                );
                self.mem.iter().map(|(h, c)| (h, Some(c))).collect()
            }
        }
    }
}
/// With a base on either side: by root, which commits to every entry.
impl PartialEq for Code {
    fn eq(&self, o: &Self) -> bool {
        match (&self.disk, &o.disk) {
            (None, None) => self.mem == o.mem,
            _ => self.root() == o.root(),
        }
    }
}
impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.mem.fmt(f)
    }
}
impl Serialize for Code {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.disk {
            None => self.mem.serialize(s),
            Some(_) => Err(S::Error::custom("the code is on disk")),
        }
    }
}
impl<'de> Deserialize<'de> for Code {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Mem::deserialize(d).map(|mem| Code { mem, disk: None })
    }
}
