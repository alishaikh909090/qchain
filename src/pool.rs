//! The pending transactions of a node (mempool): which come next, and which go when there are too many. All of it is
//! what a node decides for itself, nothing here is a rule of the chain.
//!
//! What a transaction pays is compared as a **price**: its fee in thousandths of the lowest fee it could have. So a
//! payment and a call of a contract that both pay just enough are equal, however much gas the call buys.
use crate::chain::{Tx, TxKind, contract_load, free_of_charge};
use crate::crypto::{Address, Hash};
use crate::rules::Rules;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::time::{Duration, Instant};

/// A transaction takes a place for every 8 KB it has. A payment has 3.4 or 5.4 KB, one with a new contract up to 70: with one place for each, 10,000 of those
/// that pay just enough were 700 MB in every node (AUDIT_PREP F74).
const PLACE: usize = 8 << 10;
pub fn places(tx: &Tx) -> usize {
    let evidence = match &tx.body.kind {
        TxKind::Evidence(_) | TxKind::ProposalEvidence(_) => 2 * 3309,
        _ => 0,
    };
    let rest = tx.sig.len() + tx.pk.as_ref().map_or(0, |k| k.len()) + 300;
    (contract_load(tx).1 + evidence + rest).div_ceil(PLACE)
}

/// The price of a transaction that pays just enough.
pub const PLAIN: u64 = 1000;
/// Evidence and `unjail` cost nothing, and come first.
const FREE: u64 = u64::MAX;

/// The lowest fee nodes take for this transaction.
pub fn lowest_fee(tx: &Tx, r: &Rules) -> u64 {
    match contract_load(tx).0 {
        0 => r.relay_fee,
        gas => r.gas_fee(gas).max(r.relay_fee),
    }
}
pub fn price(tx: &Tx, r: &Rules) -> u64 {
    if free_of_charge(&tx.body.kind) {
        return FREE;
    }
    let p = tx.body.fee as u128 * PLAIN as u128 / lowest_fee(tx, r).max(1) as u128;
    p.min(FREE as u128 - 1) as u64
}
/// The fee that has at least this price, for a transaction whose lowest fee is `lowest`.
pub fn fee_at(price: u64, lowest: u64) -> u64 {
    let f = (price as u128 * lowest as u128).div_ceil(PLAIN as u128);
    f.min(u64::MAX as u128) as u64
}

struct Pending {
    tx: Tx,
    price: u64,
    /// the order in which they came
    seq: u64,
    came: Instant,
}

/// The pending transactions of one sender, and its account as of the last block.
struct Row {
    nonce: u64,
    balance: u64,
    txs: BTreeMap<u64, Hash>,
}

pub struct Pool {
    /// places there are, and places taken
    max: usize,
    taken: usize,
    txs: HashMap<Hash, Pending>,
    rows: HashMap<Address, Row>,
    seq: u64,
    /// the next ones to go if there are too many, the first of them last; empty: not known
    cheapest: Vec<(u64, Hash)>,
    /// how many of them to look for at a time (`CHEAPEST`)
    look: usize,
}

/// A transaction waits this long for a missing one before it.
const GAP: Duration = Duration::from_secs(600);

/// Sorted at once when there are too many, so that not each new one means sorting all.
const CHEAPEST: usize = 256;

impl Pool {
    pub fn new(max: usize) -> Pool {
        Pool {
            max,
            taken: 0,
            txs: HashMap::new(),
            rows: HashMap::new(),
            seq: 0,
            cheapest: vec![],
            look: CHEAPEST,
        }
    }
    pub fn len(&self) -> usize {
        self.txs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.txs.is_empty()
    }
    pub fn contains(&self, id: &Hash) -> bool {
        self.txs.contains_key(id)
    }
    pub fn get(&self, id: &Hash) -> Option<&Tx> {
        self.txs.get(id).map(|p| &p.tx)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Hash, &Tx)> {
        self.txs.iter().map(|(id, p)| (id, &p.tx))
    }
    /// Is there one that can go into the next block? One that waits for a missing one before it cannot.
    pub fn any_ready(&self) -> bool {
        self.rows.values().any(|r| r.txs.contains_key(&r.nonce))
    }
    /// The ids for a peer that has none yet: those worth most first, a sender's in the order of their nonces.
    pub fn ids(&self) -> Vec<Hash> {
        let mut l = vec![];
        for a in self.rows.keys() {
            let row = self.worths(a).into_iter().enumerate();
            l.extend(row.map(|(i, (w, id))| (Reverse(w), i, self.txs[&id].seq, id)));
        }
        l.sort_unstable();
        l.into_iter().map(|x| x.3).collect()
    }
    /// How many of this sender are pending.
    pub fn count(&self, a: &Address) -> usize {
        self.rows.get(a).map_or(0, |r| r.txs.len())
    }
    /// The one of this sender with this nonce, and its price.
    pub fn at(&self, a: &Address, nonce: u64) -> Option<(Hash, u64)> {
        let id = self.rows.get(a)?.txs.get(&nonce)?;
        Some((*id, self.txs[id].price))
    }

    /// Put a transaction in; `nonce` and `balance` are its sender's as of the last block. Another one with the same nonce goes.
    pub fn insert(&mut self, tx: Tx, price: u64, nonce: u64, balance: u64) {
        let (id, a, n) = (tx.id(), tx.sender(), tx.body.nonce);
        if let Some((old, _)) = self.at(&a, n) {
            self.remove(&old);
        }
        let row = self.rows.entry(a).or_insert_with(|| Row {
            nonce,
            balance,
            txs: BTreeMap::new(),
        });
        (row.nonce, row.balance) = (nonce, balance);
        row.txs.insert(n, id);
        self.taken += places(&tx);
        let seq = self.seq;
        self.seq += 1;
        let came = Instant::now();
        let p = Pending {
            tx,
            price,
            seq,
            came,
        };
        self.txs.insert(id, p);
        if self.cheapest.is_empty() {
            return;
        }
        // still the cheapest after this one came? It can change what the others of its row are worth, both ways
        let highest = self.cheapest[0].0;
        let row = self.worths(&a);
        if (row.iter()).any(|(w, id)| *w <= highest || self.cheapest.iter().any(|c| c.1 == *id)) {
            self.cheapest.clear();
        }
    }
    pub fn remove(&mut self, id: &Hash) {
        let Some(p) = self.txs.remove(id) else {
            return;
        };
        self.taken -= places(&p.tx);
        let a = p.tx.sender();
        if let Some(r) = self.rows.get_mut(&a) {
            r.txs.remove(&p.tx.body.nonce);
            if r.txs.is_empty() {
                self.rows.remove(&a);
            }
        }
        self.cheapest.clear();
    }

    /// After a block: keep those for which `keep` says yes, asked in the order of their nonces, and note the senders' accounts.
    /// Those that have waited too long for a missing one go, too.
    pub fn after_block(
        &mut self,
        now: Instant,
        mut keep: impl FnMut(&Hash, &Tx) -> bool,
        account: impl Fn(&Address) -> (u64, u64),
    ) {
        let mut l: Vec<(u64, u64, Hash)> = (self.txs.iter())
            .map(|(id, p)| (p.tx.body.nonce, p.seq, *id))
            .collect();
        l.sort_unstable();
        for (_, _, id) in l {
            if !keep(&id, &self.txs[&id].tx) {
                self.remove(&id);
            }
        }
        for (a, r) in &mut self.rows {
            (r.nonce, r.balance) = account(a);
        }
        let mut old = vec![];
        for r in self.rows.values() {
            let mut next = r.nonce;
            for (n, id) in &r.txs {
                if *n == next {
                    next += 1;
                } else if now.saturating_duration_since(self.txs[id].came) > GAP {
                    old.push(*id);
                }
            }
        }
        for id in old {
            self.remove(&id);
        }
        self.cheapest.clear();
    }

    /// What each transaction of a sender is worth to a leader: no more than any before it, since it cannot go first, and nothing
    /// if one before it is missing or the sender's coins do not reach.
    fn worths(&self, a: &Address) -> Vec<(u64, Hash)> {
        let Some(r) = self.rows.get(a) else {
            return vec![];
        };
        let (mut next, mut left, mut low) = (r.nonce, r.balance, FREE);
        let one = |(n, id): (&u64, &Hash)| {
            let p = &self.txs[id];
            let rest = p.tx.body.cost().and_then(|c| left.checked_sub(c));
            low = match rest {
                Some(rest) if *n == next => {
                    left = rest;
                    low.min(p.price)
                }
                _ => 0,
            };
            next = n.wrapping_add(1);
            (low, *id)
        };
        r.txs.iter().map(one).collect()
    }

    /// The worth of the next one to go, if there are too many and it is known: what pays no more is turned away at once.
    pub fn least(&self) -> Option<u64> {
        let l = self.cheapest.last().map(|c| c.0);
        l.filter(|_| self.taken >= self.max)
    }

    /// Make room for a transaction with this price, if there are too many. The one worth least goes, and of one sender the last
    /// one first, so that no gap is left. It has to be worth less than the new one. Err: the price that is not enough.
    pub fn make_room(
        &mut self,
        tx: &Tx,
        price: u64,
        nonce: u64,
        balance: u64,
    ) -> Result<Vec<Hash>, u64> {
        let (a, n) = (tx.sender(), tx.body.nonce);
        // one in the place of another with the same nonce needs only what it is larger
        let mut need = places(tx);
        if let Some((old, _)) = self.at(&a, n) {
            need = need.saturating_sub(places(&self.txs[&old].tx));
        }
        if need == 0 || self.taken + need <= self.max {
            return Ok(vec![]);
        }
        let old = self.at(&a, n).map(|x| x.0);
        let mut worth = if tx.body.cost().is_some_and(|c| c <= balance) {
            price
        } else {
            0
        };
        if n > nonce {
            let (row, seen) = (self.worths(&a), self.rows.get(&a));
            // the one just before it, whose worth counts all before that one
            let i = seen.and_then(|r| r.txs.keys().position(|k| *k + 1 == n));
            worth = i.map_or(0, |i| worth.min(row[i].0));
            let spent: Option<u64> = seen.and_then(|r| {
                (r.txs.range(..n)).try_fold(0u64, |s, (_, id)| {
                    s.checked_add(self.txs[id].tx.body.cost()?)
                })
            });
            if spent
                .and_then(|s| s.checked_add(tx.body.cost()?))
                .is_none_or(|s| s > balance)
            {
                worth = 0;
            }
        }
        // each takes at least one place, so more than this many need not go
        let most = self.taken + need - self.max;
        if self.cheapest.len() < most.min(self.txs.len()) {
            let mut l: Vec<(u64, Reverse<usize>, Reverse<u64>, Hash)> = vec![];
            for a in self.rows.keys() {
                let row = self.worths(a).into_iter().enumerate();
                l.extend(row.map(|(i, (w, id))| (w, Reverse(i), Reverse(self.txs[&id].seq), id)));
            }
            let k = self.look.max(most).min(l.len());
            if k < l.len() {
                l.select_nth_unstable(k);
                l.truncate(k);
            }
            l.sort_unstable_by(|a, b| b.cmp(a));
            self.cheapest = l.into_iter().map(|(w, _, _, id)| (w, id)).collect();
        }
        // all that have to go, or none
        let (mut free, mut go) = (0, 0);
        for (w, id) in self.cheapest.iter().rev() {
            if free >= most {
                break;
            }
            if *w >= worth {
                return Err(*w);
            }
            go += 1;
            if Some(*id) != old {
                free += places(&self.txs[id].tx);
            }
        }
        if free < most {
            return Err(0);
        }
        let mut rest = std::mem::take(&mut self.cheapest);
        let gone: Vec<Hash> = (rest.split_off(rest.len() - go).into_iter().rev())
            .map(|x| x.1)
            .filter(|id| Some(*id) != old)
            .collect();
        for id in &gone {
            self.remove(id);
        }
        self.cheapest = rest;
        Ok(gone)
    }

    /// The transactions for a block, at most `n`: the best paid first, and of equal ones each sender's first before anybody's second,
    /// then those that came first. A sender's always in the order of their nonces and without a gap. Those that are not `spread`, not
    /// everybody has them, cost 5 KB to every peer while the round's time runs: only `few` of them, or `few / 2` if any is spread.
    pub fn choose(&self, n: usize, few: usize, spread: impl Fn(&Hash) -> bool) -> Vec<Tx> {
        let spread: HashSet<&Hash> = self.txs.keys().filter(|id| spread(id)).collect();
        let mut few = if spread.is_empty() { few } else { few / 2 };
        let mut heap = BinaryHeap::new();
        let mut rows: Vec<_> = vec![];
        for r in self.rows.values() {
            let mut l = r.txs.iter();
            if let Some((k, id)) = l.next().filter(|(k, _)| **k == r.nonce) {
                let p = &self.txs[id];
                heap.push((p.price, Reverse(0usize), Reverse(p.seq), *id, rows.len()));
                rows.push((*k, l));
            }
        }
        let mut out = vec![];
        while out.len() < n
            && let Some((_, Reverse(at), _, id, row)) = heap.pop()
        {
            if !spread.contains(&id) {
                if few == 0 {
                    continue; // its later ones cannot go before it
                }
                few -= 1;
            }
            out.push(self.txs[&id].tx.clone());
            let (last, l) = &mut rows[row];
            if let Some((k, id)) = l.next().filter(|(k, _)| **k == *last + 1) {
                *last = *k;
                let p = &self.txs[id];
                heap.push((p.price, Reverse(at + 1), Reverse(p.seq), *id, row));
            }
        }
        out
    }

    /// The price with which a transaction is among the next `n`: just enough, or a tenth more than the last of them is worth now.
    /// What cannot go into a block is worth nothing here, or anybody could drive this up with fees that are never paid.
    pub fn price_for(&self, n: usize) -> u64 {
        if self.txs.len() < n || n == 0 {
            return PLAIN;
        }
        let mut l: Vec<u64> = (self.rows.keys().flat_map(|a| self.worths(a)))
            .map(|w| w.0)
            .filter(|w| *w != FREE)
            .collect();
        if l.len() < n {
            return PLAIN;
        }
        let (_, p, _) = l.select_nth_unstable_by(n - 1, |a, b| b.cmp(a));
        p.saturating_add((*p / 10).max(1)).max(PLAIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{TxBody, TxKind};
    use crate::rules::rules;

    fn tx(from: u8, nonce: u64, fee: u64, amount: u64) -> Tx {
        let kind = TxKind::Transfer {
            to: [9; 32],
            amount,
        };
        Tx {
            body: TxBody {
                scheme: 1,
                chain_id: 1,
                from: [from; 32],
                nonce,
                fee,
                kind,
            },
            pk: None,
            sig: vec![],
        }
    }
    /// As the node does it: price, room, in. True if it is in.
    fn put(p: &mut Pool, t: Tx, nonce: u64, balance: u64) -> bool {
        let r = price(&t, rules(3));
        let ok = p.make_room(&t, r, nonce, balance).is_ok();
        if ok {
            p.insert(t, r, nonce, balance);
        }
        check(p);
        ok
    }
    /// The parts agree with each other.
    fn check(p: &Pool) {
        assert_eq!(p.rows.values().map(|r| r.txs.len()).sum::<usize>(), p.len());
        let taken: usize = p.txs.values().map(|x| places(&x.tx)).sum();
        assert_eq!(taken, p.taken);
        for (a, r) in &p.rows {
            assert!(!r.txs.is_empty());
            for (n, id) in &r.txs {
                let t = &p.txs[id].tx;
                assert_eq!((t.sender(), t.body.nonce, t.id()), (*a, *n, *id));
            }
        }
        assert!(p.cheapest.iter().all(|c| p.txs.contains_key(&c.1)));
        assert!(p.cheapest.windows(2).all(|w| w[0].0 >= w[1].0));
    }
    fn who(l: &[Tx]) -> Vec<(u8, u64)> {
        l.iter().map(|t| (t.body.from[0], t.body.nonce)).collect()
    }

    #[test]
    fn a_price_is_a_multiple_of_the_lowest_fee() {
        let call = |fee, gas| {
            let mut t = tx(1, 0, fee, 0);
            t.body.kind = TxKind::Call {
                contract: [7; 32],
                method: "m".into(),
                input: vec![],
                gas,
                amount: 0,
            };
            t
        };
        let r = rules(3);
        assert_eq!(price(&tx(1, 0, 1, 5), r), PLAIN);
        assert_eq!(price(&call(5, 5_000_000), r), PLAIN);
        assert_eq!(price(&call(1, 100), r), PLAIN);
        assert_eq!(price(&call(10, 5_000_000), r), 2 * PLAIN);
        assert_eq!(price(&tx(1, 0, u64::MAX, 0), r), FREE - 1);
        let mut free = tx(1, 0, 0, 0);
        free.body.kind = TxKind::Unjail;
        assert_eq!(price(&free, r), FREE);
        // the draft's lowest fee is a tenth of a coin
        let r = rules(5);
        assert_eq!(price(&tx(1, 0, 100_000, 5), r), PLAIN);
        assert_eq!(price(&call(5_000_000, 5_000_000), r), PLAIN);
        for (lowest, p) in [(1, 1000), (1, 1001), (1, 1100), (100_000, 1101), (7, 2999)] {
            let f = fee_at(p, lowest);
            assert!(f * 1000 / lowest >= p && (f - 1) * 1000 / lowest < p, "{f}");
        }
        assert_eq!(fee_at(u64::MAX, u64::MAX), u64::MAX);
    }

    #[test]
    fn a_block_takes_the_best_paid_and_leaves_no_gap() {
        let mut p = Pool::new(1000);
        // an old account with high nonces is not behind new ones with low nonces
        for n in 500..503 {
            assert!(put(&mut p, tx(1, n, 1, 0), 500, 100));
        }
        for a in 2..5 {
            assert!(put(&mut p, tx(a, 0, 1, 0), 0, 100));
            assert!(put(&mut p, tx(a, 1, 1, 0), 0, 100));
        }
        let all = |_: &Hash| true;
        assert_eq!(
            who(&p.choose(5, 20, all)),
            [(1, 500), (2, 0), (3, 0), (4, 0), (1, 501)]
        );
        assert_eq!(p.choose(99, 20, all).len(), 9);
        // who pays more comes first, but not before its own earlier ones
        assert!(put(&mut p, tx(6, 0, 1, 0), 0, 100));
        assert!(put(&mut p, tx(6, 1, 9, 0), 0, 100));
        assert!(put(&mut p, tx(7, 0, 3, 0), 0, 100));
        assert_eq!(who(&p.choose(1, 20, all)), [(7, 0)]);
        let l = who(&p.choose(99, 20, all));
        assert_eq!(l[5..7], [(6, 0), (6, 1)]);
        // a gap: neither the ones after it, nor an account's whose first is missing
        assert!(put(&mut p, tx(8, 1, 50, 0), 0, 100));
        assert!(put(&mut p, tx(7, 2, 50, 0), 0, 100));
        assert_eq!(who(&p.choose(99, 20, all)), l);
    }

    #[test]
    fn a_block_takes_what_is_spread_and_a_few_others() {
        let mut p = Pool::new(1000);
        for n in 0..40 {
            assert!(put(&mut p, tx(1, n, 1, 0), 0, 100));
            assert!(put(&mut p, tx(2, n, 1, 0), 0, 100));
        }
        let five = p.at(&[1; 32], 5).unwrap().0;
        let a_but_5: HashSet<Hash> = (p.iter())
            .filter(|(id, t)| t.sender() == [1; 32] && **id != five)
            .map(|(id, _)| *id)
            .collect();
        let l = who(&p.choose(300, 20, |id| a_but_5.contains(id)));
        let of = |a: u8| -> Vec<u64> { l.iter().filter(|t| t.0 == a).map(|t| t.1).collect() };
        // ten that are still on their way: number 5 of the first, and the first nine of the second
        assert_eq!((of(1).len(), of(2).len()), (40, 9));
        for a in [1, 2] {
            assert!(of(a).into_iter().eq(0..of(a).len() as u64), "gap");
        }
        assert_eq!(p.choose(300, 20, |_| false).len(), 20);
        assert_eq!(p.choose(300, 20, |_| true).len(), 80);
        assert_eq!(p.choose(70, 20, |_| true).len(), 70);
        assert!(p.choose(0, 20, |_| true).is_empty());
    }

    #[test]
    fn a_full_pool_lets_the_least_worth_go() {
        let mut p = Pool::new(6);
        for a in 1..4 {
            assert!(put(&mut p, tx(a, 0, 5, 0), 0, 100));
            assert!(put(&mut p, tx(a, 1, 5, 0), 0, 100));
        }
        assert!(!put(&mut p, tx(9, 0, 5, 0), 0, 100), "equal is not enough");
        assert_eq!(p.make_room(&tx(9, 0, 5, 0), 5000, 0, 100), Err(5000));
        // the last of a row goes, never one that others follow
        assert!(put(&mut p, tx(9, 0, 6, 0), 0, 100));
        assert_eq!((p.len(), p.count(&[9; 32])), (6, 1));
        assert!((1..4).all(|a| p.at(&[a; 32], 0).is_some()));
        assert!(put(&mut p, tx(9, 1, 6, 0), 0, 100));
        assert!(put(&mut p, tx(9, 2, 6, 0), 0, 100));
        assert!(
            (1..4).all(|a| p.count(&[a; 32]) == 1),
            "seconds go before firsts"
        );
        // a high fee behind a low one is worth no more than the low one, and does not protect it
        let mut p = Pool::new(3);
        assert!(put(&mut p, tx(1, 0, 1, 0), 0, 1000));
        assert!(put(&mut p, tx(1, 1, 500, 0), 0, 1000));
        assert!(put(&mut p, tx(2, 0, 2, 0), 0, 1000));
        assert!(put(&mut p, tx(3, 0, 3, 0), 0, 1000));
        assert_eq!((p.count(&[1; 32]), p.count(&[2; 32])), (1, 1));
        assert!(
            !put(&mut p, tx(1, 1, 500, 0), 0, 1000),
            "nor does it get in"
        );
        // free ones are not turned away, nor do they go
        let mut t = tx(4, 0, 0, 0);
        t.body.kind = TxKind::Unjail;
        assert!(put(&mut p, t, 0, 0));
        assert!(p.at(&[1; 32], 0).is_none());
        for a in 5..8 {
            put(&mut p, tx(a, 0, 1000, 0), 0, 1000);
        }
        assert_eq!(p.count(&[4; 32]), 1);
    }

    #[test]
    fn what_cannot_be_paid_or_misses_one_goes_first() {
        let mut p = Pool::new(4);
        assert!(put(&mut p, tx(1, 0, 1, 90), 0, 100));
        assert!(put(&mut p, tx(1, 1, 9, 90), 0, 100)); // its coins are gone by then
        assert!(put(&mut p, tx(2, 3, 9, 0), 0, 100)); // 0 to 2 are missing
        assert!(put(&mut p, tx(3, 0, 1, 0), 0, 100));
        for (a, left) in [(4, 3), (5, 2)] {
            assert!(put(&mut p, tx(a, 0, 1, 0), 0, 100));
            let old = [(1, 0), (1, 1), (2, 3), (3, 0)];
            let n = old.iter().filter(|(a, n)| p.at(&[*a; 32], *n).is_some());
            assert_eq!(n.count(), left);
        }
        assert!(p.at(&[1; 32], 0).is_some() && p.at(&[3; 32], 0).is_some());
        assert!(!put(&mut p, tx(6, 1, 99, 0), 0, 100), "a gap");
        assert!(!put(&mut p, tx(6, 0, 99, 2), 0, 100), "more than it has");
        assert!(!put(&mut p, tx(1, 1, 9, 5), 0, 100), "more than is left");
        // such ones do not drive the price up either
        let mut p = Pool::new(99);
        for a in 0..20 {
            assert!(put(&mut p, tx(a, 1, 90, 0), 0, 100));
        }
        assert_eq!(p.price_for(10), PLAIN);
        for a in 20..30 {
            assert_eq!(p.price_for(10), PLAIN);
            assert!(put(&mut p, tx(a, 0, 2 + (a % 2) as u64, 0), 0, 100));
        }
        assert_eq!((p.price_for(10), p.price_for(5)), (2200, 3300));
    }

    #[test]
    fn after_a_block_the_accounts_are_new() {
        let mut p = Pool::new(4);
        for n in 0..3 {
            assert!(put(&mut p, tx(1, n, 1, 0), 0, 100));
        }
        assert!(put(&mut p, tx(2, 4, 1, 0), 0, 100));
        let mut asked = vec![];
        p.after_block(
            Instant::now(),
            |_, t| {
                asked.push(t.body.nonce);
                t.body.nonce > 0
            },
            |a| if a[0] == 1 { (1, 50) } else { (4, 7) },
        );
        check(&p);
        assert_eq!(asked, [0, 1, 2, 4]);
        assert_eq!(who(&p.choose(9, 20, |_| true)), [(1, 1), (2, 4), (1, 2)]);
        // the same nonce again: the new one is there instead
        let old = p.at(&[1; 32], 1).unwrap().0;
        assert!(put(&mut p, tx(1, 1, 7, 0), 1, 50));
        assert!(p.len() == 3 && !p.contains(&old) && p.at(&[1; 32], 1).unwrap().1 == 7000);
        assert_eq!(p.ids().len(), 3);
    }

    #[test]
    fn one_behind_a_gap_waits_ten_minutes_and_makes_no_block() {
        let mut p = Pool::new(99);
        assert!(!p.any_ready());
        assert!(put(&mut p, tx(1, 1, 9, 0), 0, 100));
        assert!(!p.any_ready());
        assert!(put(&mut p, tx(2, 0, 1, 0), 0, 100));
        assert!(put(&mut p, tx(2, 1, 1, 0), 0, 100));
        for n in [3, 4, 6] {
            assert!(put(&mut p, tx(2, n, 1, 0), 0, 100));
        }
        assert!(p.any_ready());
        let later = |p: &mut Pool, secs| {
            let now = Instant::now() + Duration::from_secs(secs);
            p.after_block(now, |_, _| true, |_| (0, 100));
            check(p);
        };
        later(&mut p, 590);
        assert_eq!(p.len(), 6);
        later(&mut p, 610);
        assert_eq!((p.count(&[1; 32]), p.count(&[2; 32])), (0, 2));
        // the missing one came: the others are no longer behind it
        assert!(put(&mut p, tx(3, 1, 9, 0), 0, 100));
        assert!(put(&mut p, tx(3, 0, 5, 0), 0, 100));
        later(&mut p, 9999);
        assert_eq!(p.len(), 4);
        // a peer is told of those worth most first, and of each sender's in order
        let l: Vec<Tx> = p
            .ids()
            .iter()
            .map(|id| p.get(id).unwrap().clone())
            .collect();
        assert_eq!(who(&l), [(3, 0), (3, 1), (2, 0), (2, 1)]);
    }

    /// Any order of coming, going and blocks: never too many, none goes for one that is worth less, what is chosen has no gap,
    /// and remembering the cheapest gives what sorting all of them again gives.
    #[test]
    fn random_use() {
        let mut x = 88172645463325252u64;
        let mut die = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..60 {
            let max = 5 + die(60) as usize;
            let mut p = Pool::new(max);
            p.look = 4;
            let mut acc: Vec<(u64, u64)> = (0..40).map(|_| (die(5), die(60))).collect();
            for _ in 0..800 {
                let a = die(40) as u8;
                let (nonce, balance) = acc[a as usize];
                match die(20) {
                    0 => {
                        let l = p.choose(1 + die(9) as usize, 20, |_| true);
                        for t in &l {
                            let c = &mut acc[t.body.from[0] as usize];
                            assert_eq!(t.body.nonce, c.0, "in order, without a gap");
                            *c = (c.0 + 1, c.1.saturating_sub(t.body.cost().unwrap()) + 2);
                        }
                        let gone: HashSet<Hash> = l.iter().map(|t| t.id()).collect();
                        p.after_block(
                            Instant::now(),
                            |id, _| !gone.contains(id),
                            |a| acc[a[0] as usize],
                        );
                    }
                    2 => {
                        // a block that has none of these, but coins for somebody
                        for c in &mut acc {
                            c.1 = if die(4) == 0 { die(60) } else { c.1 };
                        }
                        p.after_block(Instant::now(), |_, _| true, |a| acc[a[0] as usize]);
                    }
                    1 => {
                        if let Some(id) = p.ids().first().copied() {
                            p.remove(&id);
                        }
                    }
                    _ => {
                        let mut t = tx(a, nonce + die(6), 1 + die(8), die(9));
                        if die(10) == 0 {
                            t.body.kind = TxKind::Deploy {
                                code: vec![0; die(65_000) as usize],
                                input: vec![],
                                gas: 1,
                                admin: None,
                            };
                        }
                        if p.at(&t.sender(), t.body.nonce)
                            .is_some_and(|o| o.1 >= price(&t, rules(3)))
                        {
                            continue;
                        }
                        let r = price(&t, rules(3));
                        let mut again = Pool::new(max);
                        let mut old: Vec<&Pending> = p.txs.values().collect();
                        old.sort_by_key(|o| o.seq);
                        for o in old {
                            let (n, b) = acc[o.tx.body.from[0] as usize];
                            again.insert(o.tx.clone(), o.price, n, b);
                        }
                        let before: Vec<(u64, Hash)> =
                            p.rows.keys().flat_map(|a| p.worths(a)).collect();
                        let sizes: HashMap<Hash, usize> =
                            p.iter().map(|(i, t)| (*i, places(t))).collect();
                        let got = p.make_room(&t, r, nonce, balance);
                        assert_eq!(got, again.make_room(&t, r, nonce, balance));
                        let (id, need) = (t.id(), places(&t));
                        let old = p.at(&t.sender(), t.body.nonce).map(|o| o.0);
                        let Ok(gone) = got else {
                            assert!(p.taken + need > max);
                            assert_eq!(p.len(), before.len(), "all or nothing");
                            continue;
                        };
                        p.insert(t, r, nonce, balance);
                        assert!(p.taken <= max);
                        let worth = p.worths(&[a; 32]).iter().find(|w| w.1 == id).unwrap().0;
                        let w = |g: &Hash| before.iter().find(|b| b.1 == *g).unwrap().0;
                        let most = gone.iter().map(w).max();
                        for (w, i) in &before {
                            let stays = !gone.contains(i) && Some(*i) != old;
                            assert!(!stays || most.is_none_or(|m| m <= *w));
                        }
                        assert!(most.is_none_or(|m| m < worth));
                        // not one more than had to go
                        if let Some(last) = gone.last() {
                            assert!(p.taken + sizes[last] > max, "{} of {max}", p.taken);
                        }
                    }
                }
                check(&p);
                assert!(p.taken <= max);
            }
        }
    }

    /// 10,000 contracts of 64 KB would be 700 MB: they take as many places as they have room.
    #[test]
    fn large_ones_take_more_places() {
        let deploy = |from, fee, len| {
            let mut t = tx(from, 0, fee, 0);
            t.body.kind = TxKind::Deploy {
                code: vec![0; len],
                input: vec![],
                gas: 1,
                admin: None,
            };
            t.sig = vec![0; 3309];
            t.pk = Some(vec![0; 1952]);
            t
        };
        assert_eq!(places(&deploy(1, 1, 0)), 1);
        assert_eq!(places(&deploy(1, 1, 64 << 10)), 9);
        let mut p = Pool::new(20);
        assert!(put(&mut p, deploy(1, 1, 64 << 10), 0, 100));
        assert!(put(&mut p, deploy(2, 3, 64 << 10), 0, 100));
        assert!(!put(&mut p, deploy(3, 1, 64 << 10), 0, 100));
        assert!(put(&mut p, tx(4, 0, 1, 0), 0, 100));
        assert!(put(&mut p, tx(5, 0, 1, 0), 0, 100));
        // a large one that pays more: the small and the large one that pay least go, no more
        assert!(put(&mut p, deploy(6, 2, 64 << 10), 0, 100));
        let left = who(&p.choose(9, 20, |_| true));
        assert!(left.contains(&(6, 0)) && left.contains(&(2, 0)) && !left.contains(&(1, 0)));
        // one for which two that pay more would have to go does not get in, and nobody goes for it
        let n = p.len();
        assert!(!put(&mut p, deploy(7, 3, 64 << 10), 0, 100) || p.len() <= n);
        // in the place of its own with the same nonce it needs only the difference
        assert!(put(&mut p, deploy(2, 9, 60 << 10), 0, 100));
    }

    /// How long it takes when 10,000 wait and each new one pays a little more: `cargo test --release pool_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pool_speed() {
        let from = |i: u64| {
            let mut a = [0u8; 32];
            a[..8].copy_from_slice(&i.to_le_bytes());
            a
        };
        let mut p = Pool::new(10_000);
        for i in 0..10_000u64 {
            let mut t = tx(0, i % 20, 1, 0);
            t.body.from = from(i / 20);
            p.insert(t, PLAIN, 0, 1 << 40);
        }
        let t0 = std::time::Instant::now();
        for i in 0..5_000u64 {
            let mut t = tx(0, 0, 2 + i, 0);
            t.body.from = from(1 << 32 | i);
            let r = price(&t, rules(3));
            p.make_room(&t, r, 0, 1 << 40).unwrap();
            p.insert(t, r, 0, 1 << 40);
        }
        println!("one in, one out: {:?}", t0.elapsed() / 5_000);
        let t = tx(1, 0, 1, 0);
        let t0 = std::time::Instant::now();
        for _ in 0..5_000 {
            assert!(p.make_room(&t, PLAIN, 0, 1 << 40).is_err());
        }
        println!("turned away: {:?}", t0.elapsed() / 5_000);
        let t0 = std::time::Instant::now();
        let n = p.choose(300, 20, |_| true).len();
        println!("{n} for a block: {:?}", t0.elapsed());
        let t0 = std::time::Instant::now();
        println!("price {}: {:?}", p.price_for(300), t0.elapsed());
    }
}
