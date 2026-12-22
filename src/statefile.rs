//! `trees.redb`: the state trees on disk (`statedb`) and what they are of (`StateMeta`), in a database of
//! their own.
//!
//! Apart from `state.redb` because the two are written differently. Block locations and indexes are
//! committed with every block. The state is written every few blocks by another thread (`mirror`): it can
//! always be made again from the blocks, and a disk that takes seconds to sync, as a laptop's was seen to
//! do, must not hold up a block. redb allows one writer per database, so in one file the next block's commit
//! would wait for the state.
//!
//! The state here is therefore of a block at or before the newest one, never after it: it is handed to the
//! writer only when its block is committed.
use crate::code::Recent;
use crate::mirror::{KEY_FILE, StateMeta, TAGS};
use crate::statedb::{self, Changes, NodeCache, StateErr, View};
use crate::treebase::TreeBase;
use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FILE: &str = "trees.redb";
const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");

pub struct StateFile {
    dir: PathBuf,
    db: Database,
    /// for reading trees in use (`treebase`, `code`)
    nodes: Arc<NodeCache>,
    code: Arc<Recent>,
}

fn io(e: impl std::fmt::Display) -> StateErr {
    StateErr::Io(e.to_string())
}

impl StateFile {
    /// Open it, or start it empty. `Damaged` if redb finds the file broken.
    pub fn open(dir: &Path) -> Result<StateFile, StateErr> {
        // As for state.redb: redb checks every page at open, and may panic on a broken file. The whole
        // file is read again by `mirror::load`; step 5 needs something cheaper.
        let path = dir.join(FILE);
        let f = crate::dbfile::DbFile::open(&path).map_err(io)?;
        let opened = std::panic::catch_unwind(move || {
            Database::builder()
                .set_cache_size(crate::store::Store::db_cache_bytes())
                .set_check_integrity_on_open(true)
                .create_with_backend(f)
        });
        let db = match opened {
            Ok(Ok(db)) => db,
            Ok(Err(redb::DatabaseError::DatabaseAlreadyOpen)) => {
                return Err(StateErr::Io(format!("{FILE} is open elsewhere")));
            }
            Ok(Err(e)) => return Err(StateErr::Damaged(format!("{FILE}: {e}"))),
            Err(_) => return Err(StateErr::Damaged(format!("{FILE}: redb panicked on it"))),
        };
        crate::store::sync_dir(dir).map_err(io)?;
        let dir = dir.to_path_buf();
        Ok(StateFile {
            dir,
            db,
            nodes: Default::default(),
            code: Default::default(),
        })
    }

    /// Open it if it is there (`db verify`).
    pub fn open_existing(dir: &Path) -> Result<Option<StateFile>, StateErr> {
        match dir.join(FILE).exists() {
            true => StateFile::open(dir).map(Some),
            false => Ok(None),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Accounts' public keys.
    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    fn begin(&self) -> Result<redb::WriteTransaction, StateErr> {
        let mut w = self.db.begin_write().map_err(io)?;
        w.set_durability(Durability::Immediate).map_err(io)?;
        w.set_quick_repair(true); // as in store.rs
        Ok(w)
    }

    /// What the stored state is of; `None` if there is none, or not all of it.
    pub fn meta(&self) -> Option<StateMeta> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(META).ok()?;
        crate::codec::from_slice(t.get("state").ok()??.value()).ok()
    }

    /// The trees with these tags, all as of the same commit.
    pub fn views(&self, tags: &[u8]) -> Result<Vec<View>, StateErr> {
        let r = self.db.begin_read().map_err(io)?;
        tags.iter().map(|t| View::open(&r, *t)).collect()
    }

    /// One of these trees, to read a state from.
    pub fn tree(&self, height: u64, view: View, over: Vec<Changes>) -> TreeBase {
        TreeBase::new(&self.dir, height, view, over, self.nodes.clone())
    }
    pub fn recent_code(&self) -> Arc<Recent> {
        self.code.clone()
    }

    /// Forget the stored state and start every tree empty.
    pub fn reset(&self) -> Result<(), StateErr> {
        let w = self.begin()?;
        w.delete_table(META).map_err(io)?;
        statedb::reset(&w, &TAGS)?;
        w.commit().map_err(io)
    }

    /// Write tree changes, and what the state is now of, in one durable transaction.
    pub fn write<'a>(
        &self,
        trees: impl IntoIterator<Item = (u8, &'a Changes)>,
        meta: Option<&StateMeta>,
    ) -> Result<(), StateErr> {
        let w = self.begin()?;
        for (tag, c) in trees {
            if !c.is_noop() {
                statedb::write(&w, tag, c)?;
            }
        }
        if let Some(m) = meta {
            let v = crate::codec::to_vec(m).map_err(io)?;
            let mut t = w.open_table(META).map_err(io)?;
            t.insert("state", v.as_slice()).map_err(io)?;
        }
        crate::failpoint::hit("before_state_commit", || {});
        w.commit().map_err(io)?;
        crate::failpoint::hit("after_state_commit", || {});
        Ok(())
    }
}
