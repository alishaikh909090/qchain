//! Looks for blocks that have gone bad on disk while the node runs, and gets them from other nodes again
//! (docs/STORAGE.md, "Checking old blocks").
//!
//! A disk can lose or change data long after it was written. An old block is read only when somebody asks for it,
//! so without this the damage shows when it is needed: a new node wants to sync, or the chain has to be
//! executed again. A thread reads the whole block log once a week, slowly (`--scrub-mb-s`), and checks each record's
//! checksum, height and hash. It changes nothing.
//!
//! A bad record is replaced by the node's main thread, with the block from a peer. The peer is not trusted
//! (`replacement`): the block must have the hash the database has for that height, transactions and votes that
//! fit its header, the public keys its transactions need, and exactly the length of the old record. Then it takes the
//! old one's place; what was there is kept in `quarantine/`.

use crate::chain::Block;
use crate::crypto::Address;
use crate::store::{Loc, Store};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What the thread has found, shared with the node's main thread.
#[derive(Default, Debug, Clone)]
pub struct Found {
    /// checked up to this height in the pass under way (0: resting)
    pub at: u64,
    pub passes: u64,
    pub last_done_ms: u64,
    /// height -> what is wrong with its record
    pub damaged: BTreeMap<u64, String>,
    pub repaired: u64,
}
pub type Shared = Arc<Mutex<Found>>;

/// Where the last pass got to, so that restarts do not begin again: "<height> <start ms> <done ms>". Only a hint.
const FILE: &str = "scrub.txt";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    height: u64,
    started_ms: u64,
    done_ms: u64,
}
impl Place {
    fn read(dir: &Path) -> Place {
        let t = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
        let v: Vec<u64> = t.split_whitespace().map_while(|x| x.parse().ok()).collect();
        match v[..] {
            [height, started_ms, done_ms] => Place {
                height,
                started_ms,
                done_ms,
            },
            _ => Place::default(),
        }
    }
    fn write(&self, dir: &Path) {
        let tmp = dir.join("scrub.tmp");
        let t = format!("{} {} {}\n", self.height, self.started_ms, self.done_ms);
        // a full disk is noticed elsewhere; losing this only means checking some blocks twice
        let _ = std::fs::write(&tmp, t).and_then(|_| std::fs::rename(&tmp, dir.join(FILE)));
    }
}

/// Start the thread. `every`: from the start of one pass to the start of the next.
pub fn start(name: String, dir: PathBuf, store: Arc<Store>, every: Duration, mb_s: f64) -> Shared {
    let shared: Shared = Default::default();
    let found = shared.clone();
    let body = move || {
        let mut place = Place::read(&dir);
        found.lock().unwrap().last_done_ms = place.done_ms;
        loop {
            let now = crate::node::now_ms_pub();
            if place.height == 0 {
                let next = place.started_ms.saturating_add(every.as_millis() as u64);
                // a start time in the future is a clock that was wrong
                if place.started_ms <= now && now < next {
                    thread::sleep(Duration::from_millis((next - now).min(30_000)));
                    continue;
                }
                place = Place {
                    height: 0,
                    started_ms: now,
                    done_ms: place.done_ms,
                };
            }
            pass(&name, &dir, &store, &found, &mut place, mb_s);
            place.height = 0;
            place.done_ms = crate::node::now_ms_pub();
            place.write(&dir);
            let mut f = found.lock().unwrap();
            f.at = 0;
            f.passes += 1;
            f.last_done_ms = place.done_ms;
        }
    };
    thread::Builder::new()
        .name("scrub".into())
        .spawn(body)
        .expect("start the thread that checks old blocks");
    shared
}

/// Check every block above `place.height` that the database has when the pass gets there.
fn pass(name: &str, dir: &Path, store: &Store, found: &Shared, place: &mut Place, mb_s: f64) {
    let t0 = Instant::now();
    let mut bytes = 0f64;
    let mut saved = Instant::now();
    let first = place.height + 1;
    while place.height < store.on_disk() {
        let h = place.height + 1;
        let loc = store.loc(h);
        let bad = match check(store, h, loc) {
            // once more, after a while: a read can fail for a moment
            Err(_) => {
                thread::sleep(Duration::from_millis(500));
                check(store, h, loc).err()
            }
            Ok(()) => None,
        };
        {
            let mut f = found.lock().unwrap();
            f.at = h;
            match bad {
                Some(why) => {
                    if f.damaged.insert(h, why.clone()).is_none() {
                        println!(
                            "[{name}] ERROR: stored block {h} has gone bad on disk: {why}. The chain is not in danger; \
                             asking other nodes for the block. If this happens again, replace the disk"
                        );
                    }
                }
                None => {
                    f.damaged.remove(&h);
                }
            }
        }
        place.height = h;
        bytes += loc.map_or(0.0, |l| l.len as f64);
        if saved.elapsed() > Duration::from_secs(60) {
            place.write(dir);
            saved = Instant::now();
        }
        // no faster than asked for, on average since the pass began
        let due = Duration::from_secs_f64(bytes / (mb_s.max(0.001) * 1e6));
        if let Some(wait) = due.checked_sub(t0.elapsed()) {
            thread::sleep(wait);
        }
    }
    let bad = found.lock().unwrap().damaged.len();
    println!(
        "[{name}] checked the stored blocks {first} to {}: {:.1} MB in {:.0} s, {bad} bad",
        place.height,
        bytes / 1e6,
        t0.elapsed().as_secs_f64()
    );
}

fn check(store: &Store, h: u64, loc: Option<Loc>) -> Result<(), String> {
    let loc = loc.ok_or("the database has no place for it (run `qchain db rebuild`)")?;
    store.forget_cached(&loc);
    store.read_block(h).map(|_| ()).map_err(|e| e.to_string())
}

/// The block to put in the place of a damaged record at `loc`, if `b`, which came from a stranger, is that block.
/// `genesis_keys`: the addresses whose public keys the genesis has.
///
/// The header's hash covers the transactions' ids and the votes, not the public keys that transactions carry (AUDIT_PREP
/// F55). A block with a key left out would have the right hash, and could not be executed. An account's first
/// transaction (nonce 0) must bring its key; later ones need not. With the same length as well, nothing is missing.
pub fn replacement(mut b: Block, loc: &Loc, genesis_keys: &HashSet<Address>) -> Option<Block> {
    b.votes = vec![]; // stored without them: they are in the next block
    if b.header.hash() != loc.hash || crate::store::record(&b).len() != loc.len as usize {
        return None;
    }
    // an account whose first transaction here is not its first one ever has brought its key before
    let mut first: std::collections::HashMap<Address, u64> = Default::default();
    for t in &b.txs {
        first.entry(t.body.from).or_insert(t.body.nonce);
    }
    crate::compact::body_fits(&b, |a| {
        genesis_keys.contains(a) || first.get(a).is_some_and(|n| *n > 0)
    })
    .then_some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Tx, Vote};
    use crate::crypto::Keypair;
    use crate::store::record;

    fn block(txs: Vec<Tx>) -> Block {
        let last_commit = vec![Vote {
            validator: [3; 32],
            round: 1,
            sig: vec![9; 50],
        }];
        Block {
            header: crate::chain::Header {
                chain_id: 7,
                height: 5,
                round: 0,
                prev: [2; 32],
                tx_root: crate::chain::tx_root(&txs),
                last_commit_root: crate::chain::votes_root(&last_commit),
                state_root: [4; 32],
                proposer: [5; 32],
                time: 6,
            },
            txs,
            last_commit,
            votes: vec![],
        }
    }

    /// Only the very block is taken for a damaged record, whatever a peer does to the copy it sends.
    #[test]
    fn a_strangers_block_is_checked_before_it_replaces_one() {
        let k: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let none = HashSet::new();
        // k0 and k1 send for the first time and bring their keys, k2 sent before (nonce 7) and does not
        let good = block(vec![
            Tx::new(&k[0], [1; 32], 1, 1, 0, 7),
            Tx::new(&k[1], [1; 32], 2, 1, 0, 7),
            Tx::new(&k[0], [1; 32], 3, 1, 1, 7).without_pk(),
            Tx::new(&k[2], [1; 32], 4, 1, 7, 7).without_pk(),
        ]);
        let loc = Loc {
            seg: 0,
            off: 0,
            len: record(&good).len() as u32,
            hash: good.header.hash(),
        };
        let take = |b: &Block| replacement(b.clone(), &loc, &none);
        assert_eq!(record(&take(&good).unwrap()), record(&good));
        // peers send blocks with their votes: those are not part of the record
        let mut with_votes = good.clone();
        with_votes.votes = good.last_commit.clone();
        assert_eq!(record(&take(&with_votes).unwrap()), record(&good));

        let refused = |what: &str, f: &dyn Fn(&mut Block)| {
            let mut b = good.clone();
            f(&mut b);
            assert!(take(&b).is_none(), "{what}: ACCEPTED");
        };
        refused("another header", &|b| b.header.time += 1);
        refused("a transaction less", &|b| {
            b.txs.pop();
        });
        refused("another signature", &|b| b.txs[1].sig[0] ^= 1);
        refused("a key left out", &|b| b.txs[0].pk = None);
        refused("another key", &|b| b.txs[0].pk = Some(k[3].pk.clone()));
        // the same length: the key moved from an account that needs it to one that does not
        refused("a key moved", &|b| {
            b.txs[1].pk = None;
            b.txs[3].pk = Some(k[2].pk.clone());
        });
        refused("other votes", &|b| b.last_commit[0].sig[0] ^= 1);
        refused("no votes", &|b| b.last_commit.clear());
        // a key that the genesis has need not come with the first transaction
        let v = block(vec![Tx::new(&k[3], [1; 32], 1, 1, 0, 7).without_pk()]);
        let at = Loc {
            seg: 0,
            off: 0,
            len: record(&v).len() as u32,
            hash: v.header.hash(),
        };
        assert!(replacement(v.clone(), &at, &none).is_none());
        assert!(replacement(v, &at, &[k[3].address()].into()).is_some());
    }

    #[test]
    fn the_place_survives_a_restart_and_nonsense() {
        let d = std::env::temp_dir().join(format!("qchain-scrub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(Place::read(&d), Place::default());
        let p = Place {
            height: 77,
            started_ms: 5,
            done_ms: 4,
        };
        p.write(&d);
        assert_eq!(Place::read(&d), p);
        for t in ["", "x", "1 2", "1 2 3 4", "-1 2 3"] {
            std::fs::write(d.join(FILE), t).unwrap();
            assert_eq!(Place::read(&d), Place::default(), "{t:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
