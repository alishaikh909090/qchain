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
use crate::statedb::{self, Changes, NodeCache, StateErr, View, guard};
use crate::treebase::TreeBase;
use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FILE: &str = "trees.redb";
const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");

enum Stored {
    Nothing,
    Older,
    This(Box<StateMeta>),
}

/// `StateMeta` as v0.21.3 wrote it, without the sum of the balances. Only to tell it from damage.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MetaV0213 {
    pub height: u64,
    pub keys: u64,
    pub rest: Vec<u8>,
    pub parent: Option<crate::mirror::Parent>,
}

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
    /// Open it, or start it empty. `Damaged` if redb finds the file broken. Only what redb needs to work is
    /// read, not the whole file: every record is checked when it is used, up to a block's state root, and
    /// a panic of redb on a broken file counts as damage (`statedb::guard`).
    pub fn open(dir: &Path) -> Result<StateFile, StateErr> {
        StateFile::open_with(dir, false)
    }

    /// Open it if it is there, and have redb check all of it first (`db verify`).
    pub fn open_existing(dir: &Path) -> Result<Option<StateFile>, StateErr> {
        match dir.join(FILE).exists() {
            true => StateFile::open_with(dir, true).map(Some),
            false => Ok(None),
        }
    }

    fn open_with(dir: &Path, check: bool) -> Result<StateFile, StateErr> {
        let f = crate::dbfile::DbFile::open(&dir.join(FILE)).map_err(io)?;
        let db = guard(|| {
            let mut b = Database::builder();
            b.set_cache_size(crate::store::Store::db_cache_bytes());
            b.set_check_integrity_on_open(check);
            b.create_with_backend(f).map_err(|e| match e {
                redb::DatabaseError::DatabaseAlreadyOpen => {
                    StateErr::Io(format!("{FILE} is open elsewhere"))
                }
                e => StateErr::Damaged(format!("{FILE}: {e}")),
            })
        })?;
        crate::store::sync_dir(dir).map_err(io)?;
        Ok(StateFile {
            dir: dir.to_path_buf(),
            db,
            nodes: Default::default(),
            code: Default::default(),
        })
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

    /// What the stored state is of; `None` if there is none, or not all of it, or if v0.21.3 wrote it
    /// (`older`): then it is written again, like one that is missing.
    pub fn meta(&self) -> Result<Option<StateMeta>, StateErr> {
        Ok(match self.stored()? {
            Stored::This(m) => Some(*m),
            Stored::Nothing | Stored::Older => None,
        })
    }

    /// The stored state is in the layout of v0.21.3, which this version does not use.
    pub fn older(&self) -> bool {
        matches!(self.stored(), Ok(Stored::Older))
    }

    fn stored(&self) -> Result<Stored, StateErr> {
        guard(|| {
            let r = self.db.begin_read().map_err(io)?;
            let t = match r.open_table(META) {
                Ok(t) => t,
                Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Stored::Nothing),
                Err(e) => return Err(StateErr::Damaged(e.to_string())),
            };
            match t.get("state").map_err(io)? {
                None => Ok(Stored::Nothing),
                Some(v) => match crate::codec::from_slice(v.value()) {
                    Ok(m) => Ok(Stored::This(Box::new(m))),
                    Err(_) if crate::codec::from_slice::<MetaV0213>(v.value()).is_ok() => {
                        Ok(Stored::Older)
                    }
                    Err(_) => Err(StateErr::Damaged("what it is of cannot be decoded".into())),
                },
            }
        })
    }

    /// The trees with these tags, all as of the same commit.
    pub fn views(&self, tags: &[u8]) -> Result<Vec<View>, StateErr> {
        guard(|| {
            let r = self.db.begin_read().map_err(io)?;
            tags.iter().map(|t| View::open(&r, *t)).collect()
        })
    }

    /// One of these trees, to read a state from.
    pub fn tree(&self, height: u64, view: View, over: Vec<Changes>) -> TreeBase {
        TreeBase::new(&self.dir, height, view, over, self.nodes.clone())
    }
    pub fn recent_code(&self) -> Arc<Recent> {
        self.code.clone()
    }

    #[cfg(test)]
    pub(crate) fn put_raw_meta(&self, bytes: &[u8]) {
        let w = self.begin().unwrap();
        w.open_table(META).unwrap().insert("state", bytes).unwrap();
        w.commit().unwrap();
    }

    /// Forget the stored state and start every tree empty.
    pub fn reset(&self) -> Result<(), StateErr> {
        guard(|| {
            let w = self.begin()?;
            w.delete_table(META).map_err(io)?;
            statedb::reset(&w, &TAGS)?;
            w.commit().map_err(io)
        })
    }

    /// Write tree changes, and what the state is now of, in one durable transaction.
    pub fn write<'a>(
        &self,
        trees: impl IntoIterator<Item = (u8, &'a Changes)>,
        meta: Option<&StateMeta>,
    ) -> Result<(), StateErr> {
        guard(|| {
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
        })
    }
}
