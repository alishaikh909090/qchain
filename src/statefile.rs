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
use crate::dbfile::{Closable, DbFile};
use crate::mirror::{KEY_FILE, StateMeta, TAGS};
use crate::statedb::{self, Changes, NodeCache, StateErr, View, guard};
use crate::treebase::TreeBase;
use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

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
    /// closed by `Drop` below
    db: Option<Database>,
    file: Closable,
    /// damage was found in it
    broken: AtomicBool,
    /// for reading trees in use (`treebase`, `code`)
    nodes: Arc<NodeCache>,
    code: Arc<Recent>,
}

/// redb writes once more when it closes a database. In a broken file that can end in a panic, and in a second one while the first is being
/// cleaned up, which ends the program. So a file known to be broken is not closed by redb: its memory is given up, and the file is
/// closed under it. Nothing is lost: what counted was committed before, and the file is set aside anyway.
impl Drop for StateFile {
    fn drop(&mut self) {
        let db = self.db.take();
        if self.broken.load(Relaxed) {
            std::mem::forget(db);
            self.file.close_now();
            return;
        }
        let _ = guard(|| {
            drop(db);
            Ok(())
        });
    }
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
        let file = Closable::new(DbFile::open(&dir.join(FILE)).map_err(io)?);
        let f = file.clone();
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
            db: Some(db),
            file,
            broken: AtomicBool::new(false),
            nodes: Default::default(),
            code: Default::default(),
        })
    }

    /// The file is broken: whoever found that out in what was read from it says so before the file is dropped.
    pub fn give_up(&self) {
        self.broken.store(true, Relaxed);
    }
    /// `guard`, and remembers damage.
    fn guarded<T>(&self, f: impl FnOnce() -> Result<T, StateErr>) -> Result<T, StateErr> {
        let r = guard(f);
        if matches!(r, Err(StateErr::Damaged(_))) {
            self.give_up();
        }
        r
    }
    fn db(&self) -> &Database {
        self.db.as_ref().expect("open until it is dropped")
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Accounts' public keys.
    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    fn begin(&self) -> Result<redb::WriteTransaction, StateErr> {
        let mut w = self.db().begin_write().map_err(io)?;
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
        self.guarded(|| {
            let r = self.db().begin_read().map_err(io)?;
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
        self.guarded(|| {
            let r = self.db().begin_read().map_err(io)?;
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
        self.guarded(|| {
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
        self.guarded(|| {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A file damaged at random is opened, asked what it is of, and closed. redb writes when it closes a database, and that ran into the damage
    /// too: until v0.27.0 the node ended there, instead of setting the file aside.
    #[test]
    fn closing_a_damaged_file_does_not_end_the_program() {
        let d = std::env::temp_dir().join(format!("qchain-close-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let v = crate::crypto::Keypair::from_seed(&[1; 32]);
        let g = crate::chain::Genesis {
            chain_id: 1,
            validators: vec![(v.pk.clone(), 100_000)],
            alloc: (0..400u32)
                .map(|i| (crate::crypto::sha3(&i.to_le_bytes()), i as u64 + 1))
                .collect(),
        };
        let state = crate::chain::Chain::from_genesis_protocol(&g, 3).state;
        let f = Arc::new(StateFile::open(&d).unwrap());
        drop(crate::mirror::Mirror::open(&f, None, &state, 5).unwrap());
        assert_eq!(f.meta().unwrap().unwrap().height, 5);
        drop(f);
        let whole = std::fs::read(d.join(FILE)).unwrap();
        let (mut x, mut refused) = (4u64, 0);
        let cases = if cfg!(debug_assertions) { 100 } else { 3_000 };
        for case in 0..cases {
            let mut t = whole.clone();
            for _ in 0..200 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let at = (x >> 8) as usize % t.len();
                t[at] = x as u8;
            }
            std::fs::write(d.join(FILE), &t).unwrap();
            // as a start does it (node.rs)
            let used = std::panic::catch_unwind(|| {
                if case % 4 == 0 {
                    drop(StateFile::open_existing(&d)?); // as `db verify`: redb checks all of it
                }
                let f = Arc::new(StateFile::open(&d)?);
                let r = crate::mirror::load(&f).map(drop);
                f.give_up(); // damage in a part that was not read may show only when it is closed
                r
            });
            match used {
                Ok(r) => refused += r.is_err() as u32,
                Err(_) => panic!("case {case}: a panic got out"),
            }
            // free for the next one
            std::fs::rename(d.join(FILE), d.join("aside")).unwrap();
        }
        println!("{refused} of {cases} damaged files refused");
        assert!(refused > cases / 10);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
