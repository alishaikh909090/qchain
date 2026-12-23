//! Blocks without their transactions, for peers that already have those (docs/PROTOCOL_SPEC.md §12).
//!
//! A full block of 300 transfers is 1.6 MB, and every peer has had each transfer once before, as it was relayed.
//! Sent this way it is a header, the votes and 33 bytes per transaction. What a peer lacks it asks for by position.
//!
//! Nothing here is trusted: the ids give the header's `tx_root`, an id covers a transaction's content and
//! signature, and whether it carries its sender's public key is said next to the id. So the block that is put
//! together is, byte for byte, the one that was taken apart, or none.
use crate::chain::{Block, Tx, tx_root, votes_root};
use crate::crypto::{Address, Hash, address_of, sha3};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Announced to a peer in a `Peers` message, where versions before this one ignore it because it is no address.
pub const FEATURE: &str = "+compact1";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Compact {
    /// the block with no transactions
    pub block: Block,
    /// each transaction's id, and whether it carries the sender's public key
    pub txs: Vec<(Hash, bool)>,
}

impl Compact {
    pub fn of(b: &Block) -> Compact {
        Compact {
            block: Block {
                header: b.header.clone(),
                txs: vec![],
                last_commit: b.last_commit.clone(),
                votes: b.votes.clone(),
            },
            txs: b.txs.iter().map(|t| (t.id(), t.pk.is_some())).collect(),
        }
    }
    pub fn hash(&self) -> Hash {
        self.block.header.hash()
    }
    /// It is what its header says: these transactions in this order, and these votes for the block before.
    pub fn fits_header(&self) -> bool {
        let ids: Vec<u8> = self.txs.iter().flat_map(|(id, _)| *id).collect();
        let h = &self.block.header;
        self.block.txs.is_empty()
            && self.txs.len() <= crate::chain::MAX_BLOCK_TXS
            && h.tx_root == sha3(&ids)
            && h.last_commit_root == votes_root(&self.block.last_commit)
    }
}

/// A block being put together.
pub struct Partial {
    c: Compact,
    have: Vec<Option<Tx>>,
    left: usize,
}

impl Partial {
    /// `c` must fit its header.
    pub fn new(c: Compact) -> Partial {
        let left = c.txs.len();
        Partial {
            have: vec![None; left],
            left,
            c,
        }
    }
    /// Take what these known transactions fill in (ids as in the mempool, computed when they were admitted).
    /// `key` gives a public key the chain has.
    pub fn fill<'a>(
        &mut self,
        known: impl Iterator<Item = (&'a Hash, &'a Tx)>,
        key: impl Fn(&Address) -> Option<Vec<u8>>,
    ) {
        if self.left == 0 {
            return;
        }
        let mut at: HashMap<Hash, usize> = (self.missing().into_iter())
            .map(|i| (self.c.txs[i as usize].0, i as usize))
            .collect();
        for (id, t) in known {
            let Some(i) = at.remove(id) else { continue };
            let mut t = t.clone();
            // the same transaction may reach nodes with and without the key; the block has one form
            match (self.c.txs[i].1, t.pk.is_some()) {
                (false, true) => t.pk = None,
                (true, false) => t.pk = key(&t.body.from),
                _ => {}
            }
            self.put(i, t);
            if at.is_empty() {
                break;
            }
        }
    }
    /// Transactions a peer sent. Anything that is not exactly what is missing is ignored.
    pub fn take(&mut self, txs: Vec<(u32, Tx)>) {
        for (i, t) in txs {
            let i = i as usize;
            if self.c.txs.get(i).is_some_and(|(id, _)| *id == t.id()) {
                self.put(i, t);
            }
        }
    }
    /// `t` has the id at `i`. The id does not cover the key: check that it is the sender's.
    fn put(&mut self, i: usize, t: Tx) {
        let right_key = t.pk.as_ref().is_none_or(|k| address_of(k) == t.body.from);
        if self.have[i].is_none() && right_key && t.pk.is_some() == self.c.txs[i].1 {
            self.have[i] = Some(t);
            self.left -= 1;
        }
    }
    pub fn missing(&self) -> Vec<u32> {
        let all = self.have.iter().enumerate();
        all.filter(|(_, t)| t.is_none())
            .map(|(i, _)| i as u32)
            .collect()
    }
    /// The block, once nothing is missing.
    pub fn finish(self) -> Result<Block, Box<Partial>> {
        if self.left > 0 {
            return Err(Box::new(self));
        }
        let mut b = self.c.block;
        b.txs = self.have.into_iter().flatten().collect();
        Ok(b)
    }
}

/// Whether this can be the body the header was made for. The header covers the ids of the transactions and the
/// votes, but not the public keys that transactions carry. A body that fails here says nothing about the
/// block: whoever sent it may have changed it on the way, so it must be ignored and never remembered as an
/// invalid block (AUDIT_PREP F54). `known` tells whether the chain has an address's key.
pub fn body_fits(b: &Block, known: impl Fn(&Address) -> bool) -> bool {
    if b.header.tx_root != tx_root(&b.txs)
        || b.header.last_commit_root != votes_root(&b.last_commit)
    {
        return false;
    }
    let mut brought = std::collections::HashSet::new();
    b.txs.iter().all(|t| match &t.pk {
        Some(k) => {
            brought.insert(t.body.from);
            address_of(k) == t.body.from
        }
        None => brought.contains(&t.body.from) || known(&t.body.from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Header, Vote};
    use crate::codec::to_vec;
    use crate::crypto::Keypair;

    fn block(k: &[Keypair]) -> Block {
        let last_commit = vec![Vote {
            validator: [3; 32],
            round: 1,
            sig: vec![9; 50],
        }];
        let txs: Vec<Tx> = (0..12u64)
            .map(|i| {
                let t = Tx::new(&k[i as usize % 3], [1; 32], i, 1, i / 3, 7);
                // the first of each sender brings its key
                if i < 3 { t } else { t.without_pk() }
            })
            .collect();
        let header = Header {
            chain_id: 7,
            height: 5,
            round: 0,
            prev: [2; 32],
            tx_root: tx_root(&txs),
            last_commit_root: votes_root(&last_commit),
            state_root: [4; 32],
            proposer: [3; 32],
            time: 1,
        };
        Block {
            header,
            txs,
            last_commit: last_commit.clone(),
            votes: last_commit,
        }
    }

    #[test]
    fn put_together_it_is_the_same_bytes_or_nothing() {
        let k: Vec<Keypair> = (0..3).map(|_| Keypair::generate()).collect();
        let b = block(&k);
        let c = Compact::of(&b);
        assert!(c.fits_header() && c.hash() == b.header.hash());
        assert!(to_vec(&c).unwrap().len() < to_vec(&b).unwrap().len() / 20);
        let key = |a: &Address| k.iter().find(|k| k.address() == *a).map(|k| k.pk.clone());
        // the node knows some, and in the other form: with a key where the block has none and the reverse
        let known: Vec<(Hash, Tx)> = (b.txs.iter().enumerate())
            .filter(|(i, _)| i % 4 != 2)
            .map(|(_, t)| {
                let mut t = t.clone();
                t.pk = if t.pk.is_some() {
                    None
                } else {
                    key(&t.body.from)
                };
                (t.id(), t)
            })
            .collect();
        let mut p = Partial::new(c.clone());
        p.fill(known.iter().map(|(i, t)| (i, t)), key);
        assert_eq!(p.missing(), [2, 6, 10]);
        let mut p = p.finish().map(|_| ()).expect_err("not whole yet");
        // answers that are not what is missing change nothing: another transaction, another position, one it
        // has, no such position, and the right one with the key taken out, exchanged or added
        let with = |i: usize, pk: Option<Vec<u8>>| {
            let mut t = b.txs[i].clone();
            t.pk = pk;
            (i as u32, t)
        };
        p.take(vec![
            (2, b.txs[3].clone()),
            (6, b.txs[10].clone()),
            (0, b.txs[0].clone()),
            (99, b.txs[2].clone()),
            with(2, None),
            with(2, Some(k[0].pk.clone())),
            with(6, key(&b.txs[6].body.from)),
        ]);
        assert_eq!(p.missing(), [2, 6, 10]);
        p.take([2, 6, 10].map(|i| (i as u32, b.txs[i].clone())).to_vec());
        let whole = p.finish().ok().unwrap();
        assert_eq!(to_vec(&whole).unwrap(), to_vec(&b).unwrap());
        // no transactions at all
        let mut e = b.clone();
        e.txs.clear();
        e.header.tx_root = tx_root(&[]);
        let whole = Partial::new(Compact::of(&e)).finish().ok().unwrap();
        assert_eq!(to_vec(&whole).unwrap(), to_vec(&e).unwrap());
        // a list that is not the header's
        for i in 0..5 {
            let mut c = c.clone();
            match i {
                0 => c.txs.swap(0, 1),
                1 => drop(c.txs.pop()),
                2 => c.txs[4].0[0] ^= 1,
                3 => c.block.last_commit[0].sig[0] ^= 1,
                _ => c.block.txs = b.txs.clone(),
            }
            assert!(!c.fits_header(), "case {i}");
        }
    }

    #[test]
    fn a_body_changed_on_the_way_does_not_fit() {
        let k: Vec<Keypair> = (0..3).map(|_| Keypair::generate()).collect();
        let b = block(&k);
        assert!(body_fits(&b, |_| false));
        let changes: [fn(&mut Block, &[Keypair]); 7] = [
            |b, _| b.txs.swap(0, 1),
            |b, _| drop(b.txs.pop()),
            |b, _| b.txs[5].sig[0] ^= 1,
            |b, _| b.txs[5].body.fee += 1,
            |b, _| b.last_commit.clear(),
            // not covered by the header:
            |b, _| b.txs[0].pk = None,
            |b, k| b.txs[4].pk = Some(k[2].pk.clone()),
        ];
        for (i, f) in changes.iter().enumerate() {
            let mut c = b.clone();
            f(&mut c, &k);
            assert!(!body_fits(&c, |_| false), "case {i}");
        }
        // without its key a transaction is fine if the chain has it
        let mut c = b.clone();
        c.txs[0].pk = None;
        assert!(body_fits(&c, |_| true));
    }
}
