//! Phase 2, step 2 (docs/STORAGE.md): a running node also keeps its accounts on disk (`--state-db`, off
//! by default, protocol 3 only).
//!
//! The state in memory stays the one the node uses: blocks are executed and checked against it, and
//! nothing is read from here to decide anything. This writes the same accounts through `statedb` in the
//! same database transaction as the block, and compares the two accounts roots at every block. A
//! difference, or any error reading the stored tree, is a bug or damage: it is logged, the mirror is
//! switched off until the next start, and the node goes on from memory.
//!
//! At start the stored accounts are used if they are of the chain's height and have its accounts root;
//! otherwise they are written again from memory. Files: the `state_*` tables in `state.redb`, and
//! `keys.dat` (public keys).

use crate::chain::{Account, Accounts};
use crate::crypto::{Address, Hash};
use crate::statedb::{self, ACCOUNTS_TAG, AccountRec, Changes, KeyFile, Source, StateErr, View};
use crate::store::Store;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const KEY_FILE: &str = "keys.dat";
/// Accounts written per transaction when all of them are written.
const BATCH: usize = 20_000;

/// The accounts as of one block, ready to be written with it (`Store::commit`).
pub struct Pending {
    pub height: u64,
    /// public keys in the key file, all synced
    pub keys: u64,
    pub accounts: Changes,
}

pub struct Mirror {
    keys: KeyFile,
    pub height: u64,
    /// time the last block and the slowest one took here (without the database commit)
    pub last: Duration,
    pub slowest: Duration,
}

/// Tree updates for `changed` accounts (`None` = gone). New public keys are appended to the key file.
fn updates<'a>(
    stored: &(impl Source + ?Sized),
    keys: &mut KeyFile,
    changed: impl Iterator<Item = (&'a Address, Option<&'a Account>)>,
) -> Result<BTreeMap<Hash, Option<statedb::Entry>>, StateErr> {
    let mut ups = BTreeMap::new();
    for (a, acct) in changed {
        let k = AccountRec::tree_key(a);
        let Some(acct) = acct else {
            ups.insert(k, None);
            continue;
        };
        let key = match &acct.pk {
            None => None,
            Some(pk) => {
                // written once: the number stays as long as the account has its key
                let had = match statedb::get(stored, &k)? {
                    Some(e) => AccountRec::from_entry(&k, &e)?.key,
                    None => None,
                };
                Some(match had {
                    Some(i) => i,
                    None => keys.append(pk)?,
                })
            }
        };
        let r = AccountRec {
            address: *a,
            balance: acct.balance,
            nonce: acct.nonce,
            key,
        };
        ups.insert(k, Some(r.entry()));
    }
    Ok(ups)
}

impl Mirror {
    /// Bring the stored accounts to `accounts`, the state after block `height`. Returns the mirror and
    /// what was done, for the log.
    pub fn open(
        store: &Store,
        accounts: &Accounts,
        height: u64,
    ) -> Result<(Mirror, String), StateErr> {
        let path = store.dir().join(KEY_FILE);
        let why = match store.state_meta() {
            None => "none stored yet".to_string(),
            Some((h, _)) if h != height => format!("stored accounts are of block {h}"),
            Some((_, keys)) => {
                let same = || -> Result<bool, StateErr> {
                    let root = statedb::root_hash(&store.state_view(ACCOUNTS_TAG)?)?;
                    Ok(root == accounts.root())
                };
                match same() {
                    Err(e) => e.to_string(),
                    Ok(false) => "stored accounts have another root".into(),
                    Ok(true) => match KeyFile::open(&path, keys) {
                        Err(e) => e.to_string(),
                        Ok(keys) => {
                            let what = format!("{} accounts, up to date", accounts.len());
                            return Ok((Mirror::with(keys, height), what));
                        }
                    },
                }
            }
        };
        // write all of them again. First the database forgets the old ones (and the keys it refers
        // to), then the key file is emptied: a stop at any point leaves "none stored yet"
        store.state_reset()?;
        let mut keys = match KeyFile::open(&path, 0) {
            Ok(k) => k,
            Err(StateErr::Damaged(_)) => {
                std::fs::remove_file(&path).map_err(|e| StateErr::Io(e.to_string()))?;
                KeyFile::open(&path, 0)?
            }
            Err(e) => return Err(e),
        };
        let t = Instant::now();
        let mut it = accounts.iter().map(|(a, x)| (a, Some(x))).peekable();
        while it.peek().is_some() {
            let view = store.state_view(ACCOUNTS_TAG)?;
            let ups = updates(&view, &mut keys, it.by_ref().take(BATCH))?;
            keys.sync()?;
            let p = Pending {
                height,
                keys: keys.count(),
                accounts: statedb::apply(&view, &ups)?,
            };
            store.state_write(&p, it.peek().is_none())?;
        }
        if accounts.is_empty() {
            let p = Pending {
                height,
                keys: 0,
                accounts: Changes::default(),
            };
            store.state_write(&p, true)?;
        }
        let root = statedb::root_hash(&store.state_view(ACCOUNTS_TAG)?)?;
        if root != accounts.root() {
            return Err(StateErr::Damaged(
                "accounts just written have another root than the ones in memory".into(),
            ));
        }
        let what = format!(
            "{why}; wrote {} accounts in {:.1} s",
            accounts.len(),
            t.elapsed().as_secs_f64()
        );
        Ok((Mirror::with(keys, height), what))
    }

    fn with(keys: KeyFile, height: u64) -> Mirror {
        Mirror {
            keys,
            height,
            last: Duration::ZERO,
            slowest: Duration::ZERO,
        }
    }

    /// What block `height` changed, from the accounts before and after it. Compares the roots; writes
    /// nothing but new public keys. The caller commits the result with the block.
    pub fn step(
        &mut self,
        store: &Store,
        before: &Accounts,
        after: &Accounts,
        height: u64,
    ) -> Result<Pending, StateErr> {
        let t = Instant::now();
        if height != self.height + 1 {
            return Err(StateErr::Damaged(format!(
                "block {height} after accounts of block {}",
                self.height
            )));
        }
        let view = store.state_view(ACCOUNTS_TAG)?;
        let ups = updates(&view, &mut self.keys, after.changed_since(before))?;
        let accounts = statedb::apply(&view, &ups)?;
        if accounts.root() != after.root() {
            return Err(StateErr::Damaged(format!(
                "accounts root on disk {} differs from memory {} at block {height}",
                hex::encode(accounts.root()),
                hex::encode(after.root())
            )));
        }
        self.keys.sync()?;
        crate::failpoint::hit("after_state_keys", || {});
        self.height = height;
        self.last = t.elapsed();
        self.slowest = self.slowest.max(self.last);
        Ok(Pending {
            height,
            keys: self.keys.count(),
            accounts,
        })
    }
}

/// Check stored accounts without changing anything (`qchain db verify`): every tree record, every
/// account record and every public key. Returns their height, number and root; `None` if the directory
/// has none.
pub fn verify(store: &Store) -> Result<Option<(u64, u64, Hash)>, StateErr> {
    let Some((height, n)) = store.state_meta() else {
        return Ok(None);
    };
    let mut keys = KeyFile::open_read(&store.dir().join(KEY_FILE), n)?;
    let view: View = store.state_view(ACCOUNTS_TAG)?;
    let mut used = std::collections::HashSet::new();
    let count = view.verify(|k, e| {
        let r = AccountRec::from_entry(k, e)?;
        if let Some(i) = r.key {
            keys.get(i, &r.address)?;
            if !used.insert(i) {
                return Err(StateErr::Damaged(format!(
                    "two accounts use public key {i}"
                )));
            }
        }
        Ok(())
    })?;
    Ok(Some((height, count, statedb::root_hash(&view)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Role, Store};

    fn pk(i: u64) -> Vec<u8> {
        (0..61)
            .flat_map(|j| crate::crypto::sha3(&(i * 100 + j).to_le_bytes()))
            .collect()
    }
    fn acct(i: u64, balance: u64, spent: bool) -> (Address, Account) {
        let a = Account {
            balance,
            nonce: spent as u64,
            pk: spent.then(|| pk(i)),
        };
        (crate::crypto::address_of(&pk(i)), a)
    }
    fn store(d: &std::path::Path) -> Store {
        Store::open(d, 7, [9; 32], Some(Role::Validator), true).unwrap()
    }
    fn write(s: &Store, p: &Pending) {
        s.state_write(p, true).unwrap();
    }

    #[test]
    fn follows_the_accounts_restarts_and_rebuilds() {
        let d = std::env::temp_dir().join(format!("qchain-mirror-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = store(&d);
        assert!(verify(&s).unwrap().is_none());
        let mut now: Accounts = (0..500).map(|i| acct(i, i, i % 3 == 0)).collect();
        let (mut m, what) = Mirror::open(&s, &now, 10).unwrap();
        assert!(what.contains("none stored yet"), "{what}");
        for h in 11..60u64 {
            let before = now.clone();
            for j in 0..20 {
                let i = (h * 31 + j * 17) % 700;
                let (a, x) = acct(i, h * 1000 + j, j % 2 == 0);
                let e = now.entry(a).or_default();
                e.balance = x.balance;
                e.nonce += x.nonce;
                e.pk = e.pk.take().or(x.pk);
            }
            if h % 5 == 0 {
                now.remove(&acct(h, 0, false).0);
            }
            let p = m.step(&s, &before, &now, h).unwrap();
            write(&s, &p);
            assert_eq!(
                verify(&s).unwrap().unwrap(),
                (h, now.len() as u64, now.root())
            );
            if h % 7 == 0 {
                // stop and start: nothing is written again
                drop((m, s));
                s = store(&d);
                let what;
                (m, what) = Mirror::open(&s, &now, h).unwrap();
                assert!(what.contains("up to date"), "{what}");
            }
        }
        // a step that was computed but never committed (a crash): keys it appended are cut
        let before = now.clone();
        let (a, x) = acct(9_999, 1, true);
        now.insert(a, x);
        let _ = m.step(&s, &before, &now, 60).unwrap();
        drop((m, s));
        s = store(&d);
        let (m2, what) = Mirror::open(&s, &before, 59).unwrap();
        assert!(what.contains("up to date"), "{what}");
        drop(m2);
        // the chain is elsewhere than the stored accounts: written again
        let (mut m, what) = Mirror::open(&s, &now, 60).unwrap();
        assert!(what.contains("are of block 59"), "{what}");
        assert_eq!(verify(&s).unwrap().unwrap().2, now.root());
        // a skipped block is refused
        assert!(m.step(&s, &now, &now, 62).is_err());
        // an account that differs on disk: the next block that is mirrored sees another root
        let view = s.state_view(ACCOUNTS_TAG).unwrap();
        let wrong = AccountRec {
            address: a,
            balance: 777,
            nonce: 1,
            key: None,
        };
        let ups = BTreeMap::from([(AccountRec::tree_key(&a), Some(wrong.entry()))]);
        let p = Pending {
            height: 60,
            keys: m.keys.count(),
            accounts: statedb::apply(&view, &ups).unwrap(),
        };
        write(&s, &p);
        let before = now.clone();
        let (b, y) = acct(1, 5, false);
        now.insert(b, y);
        let e = m.step(&s, &before, &now, 61).err().unwrap().to_string();
        assert!(e.contains("differs from memory"), "{e}");
        // and the next start notices and writes them again
        drop((m, s));
        s = store(&d);
        let (_, what) = Mirror::open(&s, &before, 60).unwrap();
        assert!(what.contains("another root"), "{what}");
        // a damaged key file is found by verify, which leaves it alone
        let p = d.join(KEY_FILE);
        let mut raw = std::fs::read(&p).unwrap();
        let n = raw.len();
        raw[n / 2] ^= 1;
        std::fs::write(&p, &raw).unwrap();
        assert!(matches!(verify(&s), Err(StateErr::Damaged(_))));
        assert_eq!(std::fs::read(&p).unwrap(), raw);
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
