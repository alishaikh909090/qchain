//! One tree of the state on disk, as of one block, for reading (`--low-memory`): used by `accounts`,
//! `storage` and `code`.
//!
//! Everything read is checked up to the tree's root, which the node has compared with a finalized block's
//! header: a damaged file cannot give a wrong value, and "not there" is only believed when the tree shows
//! it. A state that cannot be read is neither: going on would let this node disagree with the others. The
//! process stops (`stop`), and a damaged file is marked so that the next start writes the state again.
use crate::crypto::Hash;
use crate::statedb::{self, Changes, Entry, Layer, NodeCache, Source, StateErr, View};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct TreeBase {
    pub height: u64,
    view: View,
    /// changes over the view that may not be written yet, oldest first; at most two (`mirror`)
    over: Vec<Changes>,
    cache: Arc<NodeCache>,
    dir: PathBuf,
}

/// Remembers what was read and checked, for the trees of all blocks: a node is named by its hash.
struct Cached<'a> {
    under: &'a dyn Source,
    cache: &'a NodeCache,
}
impl Source for Cached<'_> {
    fn root(&self) -> Result<Option<statedb::Ref>, StateErr> {
        self.under.root()
    }
    fn node(&self, id: &statedb::NodeId) -> Result<Option<(statedb::Ref, statedb::Ref)>, StateErr> {
        self.under.node(id)
    }
    fn bucket(&self, id: &statedb::NodeId) -> Result<Option<statedb::Bucket>, StateErr> {
        self.under.bucket(id)
    }
    fn blob(&self, key: &Hash) -> Result<Option<Vec<u8>>, StateErr> {
        self.under.blob(key)
    }
    fn cache(&self) -> Option<&NodeCache> {
        Some(self.cache)
    }
}

impl TreeBase {
    pub fn new(
        dir: &Path,
        height: u64,
        view: View,
        over: Vec<Changes>,
        cache: Arc<NodeCache>,
    ) -> TreeBase {
        assert!(over.len() <= 2);
        TreeBase {
            height,
            view,
            over,
            cache,
            dir: dir.into(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Use the tree; an error stops the node.
    pub fn with<T>(&self, f: impl FnOnce(&dyn Source) -> Result<T, StateErr>) -> T {
        self.try_with(f).unwrap_or_else(|e| stop(&self.dir, &e))
    }

    pub fn try_with<T>(
        &self,
        f: impl FnOnce(&dyn Source) -> Result<T, StateErr>,
    ) -> Result<T, StateErr> {
        statedb::guard(|| {
            let cache = &*self.cache;
            let top = |under: &dyn Source| f(&Cached { under, cache });
            match &self.over[..] {
                [] => top(&self.view),
                [changes, rest @ ..] => {
                    let under = &Layer {
                        under: &self.view,
                        changes,
                    };
                    match rest {
                        [] => top(under),
                        [changes, ..] => top(&Layer { under, changes }),
                    }
                }
            }
        })
    }

    pub fn get(&self, key: &Hash) -> Option<Entry> {
        self.with(|s| statedb::get(s, key))
    }
    pub fn root(&self) -> Hash {
        self.with(|s| statedb::root_hash(s))
    }
    /// What `ups` change in the tree. Nothing is written.
    pub fn changes(&self, ups: &BTreeMap<Hash, Option<Entry>>) -> Changes {
        self.with(|s| statedb::apply(s, ups))
    }
    /// The root after `ups`. Nothing is written.
    pub fn root_with(&self, ups: &BTreeMap<Hash, Option<Entry>>) -> Hash {
        if ups.is_empty() {
            return self.root();
        }
        self.with(|s| Ok(statedb::apply(s, ups)?.root()))
    }
    /// Entries in the tree.
    pub fn len(&self) -> usize {
        self.with(|s| Ok(s.root()?.map_or(0, |r| r.count() as usize)))
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Every entry, in tree order.
    pub fn walk(
        &self,
        f: &mut dyn FnMut(&Hash, &Entry) -> Result<(), StateErr>,
    ) -> Result<(), StateErr> {
        self.try_with(|s| statedb::walk(s, f))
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
