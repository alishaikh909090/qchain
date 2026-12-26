//! Which pending transactions to fetch from which peer. A node tells its peers the ids of the transactions it took
//! in; a peer asks for those it lacks, each from one peer at a time. So a transaction crosses a line once and never
//! goes back where it came from (only its id does, which tells that it arrived). Each side asks only for as much as
//! arrives soon, so votes and blocks never wait behind a long row of transactions in some buffer on the way. And
//! it asks in an order of its own: two nodes in one place, both far from the rest, then fetch different ones
//! over the slow line and the others from each other.
//!
//! What a stranger announces may not exist, or he may keep it to himself (AUDIT_PREP F75). So nobody can take all the room; whoever has not
//! brought anything yet is asked a moment later than the others; and whoever is asked twice and brings nothing is not listened to for a while.
use crate::crypto::Hash;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Ids in one message.
pub const IDS: usize = 1000;
/// Announced transactions remembered, in all and of one peer. More are ignored: a block that has them asks.
const MAX_WANTED: usize = 20_000;
/// Transactions asked of one peer and not here yet: at first, at least, at most.
const WINDOW: (usize, usize, usize) = (16, 8, 256);
/// The answer took less than this: ask for more at a time. More than that: for half.
const QUICK: Duration = Duration::from_millis(400);
const SLOW: Duration = Duration::from_millis(1000);
/// Asked for next is any of the first so many of a row.
const MIX: usize = 256;
/// Asked and no answer for this long: another peer that has it is asked.
const GIVE_UP: Duration = Duration::from_secs(10);
/// A peer that has not brought anything yet is asked this much later: by then those that are known have announced the same.
const UNKNOWN_WAITS: Duration = Duration::from_millis(250);
/// So often in a row nothing came of what a peer was asked for, and it is not listened to for that long.
const FAILS: u32 = 2;
const MUTE: Duration = Duration::from_secs(120);

struct Wanted {
    /// peers that announced it
    from: Vec<u64>,
    asked: Option<(u64, Instant)>,
    since: Instant,
}

struct Line {
    /// announced by this peer, in its order; some may have come from elsewhere since
    row: VecDeque<Hash>,
    out: usize,
    window: usize,
    /// the window changes once per answer time, not once per transaction in the answer
    changed: Instant,
    /// an active validator or a node the operator named
    first: bool,
    /// it has brought something it was asked for
    good: bool,
    fails: u32,
    mute: Option<Instant>,
}

#[derive(Default)]
pub struct Relay {
    salt: u64,
    wanted: HashMap<Hash, Wanted>,
    lines: HashMap<u64, Line>,
}

impl Relay {
    /// `salt` makes the order in which this node asks: anything, but not the same everywhere.
    pub fn new(salt: u64) -> Relay {
        Relay {
            salt,
            ..Relay::default()
        }
    }
    /// Peer `pid` has these. `first`: it is an active validator or a node the operator named. `have` tells which this node needs no more.
    pub fn announced(
        &mut self,
        pid: u64,
        first: bool,
        ids: Vec<Hash>,
        have: impl Fn(&Hash) -> bool,
        now: Instant,
    ) {
        let line = self.lines.entry(pid).or_insert_with(|| Line {
            row: VecDeque::new(),
            out: 0,
            window: WINDOW.0,
            changed: now,
            first,
            good: false,
            fails: 0,
            mute: None,
        });
        line.first = first;
        if line.mute.is_some_and(|until| until > now) {
            return;
        }
        line.mute = None;
        for id in ids.into_iter().take(IDS) {
            if have(&id) || self.lines[&pid].row.len() >= MAX_WANTED {
                continue;
            }
            if !self.wanted.contains_key(&id) {
                if self.wanted.len() >= MAX_WANTED && !self.make_room(pid) {
                    continue;
                }
                let new = Wanted {
                    from: vec![],
                    asked: None,
                    since: now,
                };
                self.wanted.insert(id, new);
            }
            let w = self.wanted.get_mut(&id).expect("just put in");
            if !w.from.contains(&pid) {
                w.from.push(pid);
                self.lines.get_mut(&pid).expect("above").row.push_back(id);
            }
        }
    }

    /// Everything is taken: the peer with the longest row gives up what it announced last, if its row is longer than that of `pid`.
    fn make_room(&mut self, pid: u64) -> bool {
        let mine = self.lines[&pid].row.len();
        let most = (self.lines.iter())
            .filter(|(p, l)| **p != pid && l.row.len() > mine)
            .max_by_key(|(p, l)| (l.row.len(), **p))
            .map(|(p, _)| *p);
        let Some(most) = most else { return false };
        // some in the row may be gone, or be wanted of others, too
        while let Some(id) = self.lines.get_mut(&most).and_then(|l| l.row.pop_back()) {
            let Some(w) = self.wanted.get_mut(&id) else {
                continue;
            };
            if w.asked.is_some_and(|a| a.0 == most) {
                continue;
            }
            w.from.retain(|p| *p != most);
            if w.from.is_empty() {
                self.wanted.remove(&id);
                return true;
            }
        }
        false
    }

    /// The transaction is here (from whomever). Returns the peers that are known to have it.
    pub fn arrived(&mut self, id: &Hash, now: Instant) -> Vec<u64> {
        let Some(w) = self.wanted.remove(id) else {
            return vec![];
        };
        if let Some((pid, at)) = w.asked
            && let Some(l) = self.lines.get_mut(&pid)
        {
            l.out -= 1;
            (l.good, l.fails) = (true, 0);
            let took = now.duration_since(at);
            if now.duration_since(l.changed) >= took {
                l.changed = now;
                if took < QUICK {
                    l.window = (l.window * 2).min(WINDOW.2);
                } else if took > SLOW {
                    l.window = (l.window / 2).max(WINDOW.1);
                }
            }
        }
        w.from
    }

    /// `pid` does not have these any more.
    pub fn refused(&mut self, pid: u64, ids: &[Hash]) {
        for id in ids {
            if self
                .wanted
                .get(id)
                .and_then(|w| w.asked)
                .is_some_and(|a| a.0 == pid)
            {
                self.not_from(pid, *id);
            }
        }
    }

    /// `pid`, which was asked for `id`, will not send it: leave it to the others that have it.
    fn not_from(&mut self, pid: u64, id: Hash) {
        if let Some(l) = self.lines.get_mut(&pid) {
            l.out -= 1;
        }
        let Some(w) = self.wanted.get_mut(&id) else {
            return;
        };
        w.asked = None;
        w.from.retain(|p| *p != pid);
        for p in &w.from {
            if let Some(l) = self.lines.get_mut(p) {
                l.row.push_front(id);
            }
        }
        if w.from.is_empty() {
            self.wanted.remove(&id);
        }
    }

    /// The connection to `pid` ended.
    pub fn gone(&mut self, pid: u64) {
        if self.lines.remove(&pid).is_none() {
            return;
        }
        let mut asked = vec![];
        self.wanted.retain(|id, w| {
            if w.asked.is_some_and(|a| a.0 == pid) {
                asked.push(*id);
                return true;
            }
            w.from.retain(|p| *p != pid);
            !w.from.is_empty()
        });
        for id in asked {
            self.not_from(pid, id);
        }
    }

    /// What to ask of whom now.
    pub fn asks(&mut self, now: Instant) -> Vec<(u64, Vec<Hash>)> {
        let mut r = vec![];
        // those that are known come first, so that they are asked for what others say they have, too
        let mut order: Vec<(bool, u64)> = (self.lines.iter())
            .map(|(p, l)| (!(l.first || l.good), *p))
            .collect();
        order.sort_unstable();
        for (unknown, pid) in order {
            let l = self.lines.get_mut(&pid).expect("just seen");
            let pid = &pid;
            let mut later = vec![];
            let free = l.window.saturating_sub(l.out);
            // a few at a time, not one message for each that arrives
            if l.row.is_empty() || (free < l.window / 4 && l.out > 0) {
                continue;
            }
            let mut ids = vec![];
            while ids.len() < free
                && let Some(id) = l
                    .row
                    .swap_remove_front(self.salt as usize % l.row.len().clamp(1, MIX))
            {
                // xorshift: only has to differ between nodes
                self.salt ^= self.salt << 13;
                self.salt ^= self.salt >> 7;
                self.salt ^= self.salt << 17;
                if let Some(w) = self.wanted.get_mut(&id)
                    && w.asked.is_none()
                    && w.from.contains(pid)
                {
                    if unknown && now.duration_since(w.since) < UNKNOWN_WAITS {
                        later.push(id);
                        continue;
                    }
                    w.asked = Some((*pid, now));
                    ids.push(id);
                }
            }
            l.row.extend(later);
            if !ids.is_empty() {
                l.out += ids.len();
                r.push((*pid, ids));
            }
        }
        r
    }

    /// Stop waiting for answers that did not come. Goes through everything: call it about once a second.
    pub fn give_up(&mut self, now: Instant) {
        let late: Vec<(u64, Hash)> = (self.wanted.iter())
            .filter_map(|(id, w)| {
                let (pid, at) = w.asked?;
                (now.duration_since(at) > GIVE_UP).then_some((pid, *id))
            })
            .collect();
        let mut who: Vec<u64> = late.iter().map(|l| l.0).collect();
        who.sort_unstable();
        who.dedup();
        for (pid, id) in late {
            self.not_from(pid, id);
        }
        for pid in who {
            let Some(l) = self.lines.get_mut(&pid) else {
                continue;
            };
            l.fails += 1;
            if l.fails >= FAILS && !l.first {
                self.gone(pid); // what it announced is left to the others
                self.lines.insert(
                    pid,
                    Line {
                        row: VecDeque::new(),
                        out: 0,
                        window: WINDOW.0,
                        changed: now,
                        first: false,
                        good: false,
                        fails: 0,
                        mute: Some(now + MUTE),
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(i: u32) -> Hash {
        let mut h = [0; 32];
        h[..4].copy_from_slice(&i.to_be_bytes());
        h
    }
    fn ids(r: std::ops::Range<u32>) -> Vec<Hash> {
        r.map(id).collect()
    }
    /// nothing is counted twice or forgotten
    fn check(r: &Relay) {
        for (pid, l) in &r.lines {
            let out = r
                .wanted
                .values()
                .filter(|w| w.asked.is_some_and(|a| a.0 == *pid));
            assert_eq!(l.out, out.count());
        }
        for (id, w) in &r.wanted {
            assert!(!w.from.is_empty());
            if w.asked.is_none() {
                assert!(w.from.iter().all(|p| r.lines[p].row.contains(id)));
            }
        }
    }

    #[test]
    fn each_transaction_is_asked_of_one_peer_at_a_time() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut r = Relay::default();
        r.announced(1, true, ids(0..65), |i| *i == id(5), t);
        r.announced(2, true, ids(0..65), |i| *i == id(5), t);
        let a = r.asks(t);
        check(&r);
        let mut all: Vec<Hash> = a.iter().flat_map(|(_, i)| i.clone()).collect();
        assert_eq!((a.len(), all.len()), (2, 32)); // a window each, nothing in both
        all.sort();
        all.dedup();
        assert!(all.len() == 32 && !all.contains(&id(5)));
        assert!(r.asks(t).is_empty());
        // answers at once: more at a time. They came from 1 and 2 has them too: neither is told of them
        let first = a.iter().find(|x| x.0 == 1).unwrap().1.clone();
        for i in &first {
            let mut from = r.arrived(i, at(100));
            from.sort();
            assert_eq!(from, [1, 2]);
        }
        check(&r);
        assert_eq!((r.lines[&1].window, r.lines[&1].out), (32, 0));
        let a = r.asks(at(100));
        assert!(a.len() == 1 && a[0].0 == 1 && a[0].1.len() == 32);
        // slow answers: fewer
        for i in &a[0].1 {
            r.arrived(i, at(2100));
        }
        assert_eq!(r.lines[&1].window, 16);
        check(&r);
        // one that came from elsewhere without being asked
        r.announced(1, true, ids(200..201), |_| false, at(2100));
        assert_eq!(r.arrived(&id(200), at(2100)), [1]);
        assert!(r.asks(at(2100)).is_empty() && r.arrived(&id(200), at(2100)).is_empty());
        check(&r);
    }

    #[test]
    fn who_does_not_answer_is_replaced() {
        let t = Instant::now();
        let mut r = Relay::default();
        r.announced(1, true, ids(0..10), |_| false, t);
        assert_eq!(r.asks(t)[0].1.len(), 10);
        r.announced(2, true, ids(0..8), |_| false, t);
        assert!(r.asks(t).is_empty()); // 1 is asked already
        r.refused(2, &[id(0)]); // was not asked: means nothing
        r.refused(1, &[id(0), id(9), id(77)]);
        check(&r);
        assert_eq!(r.asks(t), [(2, vec![id(0)])]); // nobody else has 9
        r.give_up(t + GIVE_UP);
        assert!(r.asks(t).is_empty());
        let late = t + GIVE_UP + Duration::from_millis(1);
        r.announced(3, true, ids(1..3), |_| false, t);
        r.give_up(late);
        check(&r);
        let mut n: Vec<Hash> = r.asks(late).into_iter().flat_map(|a| a.1).collect();
        n.sort();
        assert_eq!(n, ids(1..8)); // 0 was asked of 2, which was the last to have it, 8 only of 1
        r.gone(2);
        r.gone(3);
        r.gone(1);
        r.gone(9);
        check(&r);
        assert!(r.wanted.is_empty() && r.lines.is_empty());
    }

    #[test]
    fn a_peer_cannot_make_it_remember_without_end() {
        let t = Instant::now();
        let mut r = Relay::default();
        for i in 0..100 {
            r.announced(1, true, ids(i * 1000..i * 1000 + 1500), |_| false, t);
        }
        assert!(r.wanted.len() <= MAX_WANTED && r.lines[&1].row.len() <= MAX_WANTED);
        check(&r);
        // random events
        let mut x = 7u64;
        let mut rnd = |n: u64| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 33) % n
        };
        let mut r = Relay::new(7);
        let mut now = t;
        for _ in 0..20_000 {
            now += Duration::from_millis(rnd(300));
            let (p, i) = (rnd(5), rnd(400) as u32);
            match rnd(12) {
                0..4 => r.announced(p, p < 2, ids(i..i + 20), |h| h[3] == 9, now),
                4..8 => drop(r.arrived(&id(i), now)),
                8 => r.refused(p, &ids(i..i + 5)),
                9 => drop(r.asks(now)),
                10 => r.give_up(now),
                _ if rnd(10) == 0 => r.gone(p),
                _ => {}
            }
            check(&r);
        }
    }

    #[test]
    fn who_brings_the_next_one_is_forgiven() {
        let t = Instant::now();
        let mut r = Relay::default();
        let mut now = t;
        // every other one does not come, never two in a row
        for i in 0..20u32 {
            r.announced(1, false, ids(i..i + 1), |_| false, now);
            now += UNKNOWN_WAITS + Duration::from_millis(1);
            assert_eq!(r.asks(now), vec![(1, ids(i..i + 1))], "{i}");
            if i % 2 == 0 {
                r.arrived(&id(i), now);
            } else {
                now += GIVE_UP + Duration::from_millis(1);
                r.give_up(now);
            }
        }
    }

    /// Strangers with invented ids, or with real ones they keep to themselves (tests/abuse.py I).
    #[test]
    fn liars_do_not_stop_the_others() {
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let mut r = Relay::default();
        // 10 liars fill everything with invented ones
        for p in 10..20 {
            for k in 0..30 {
                let from = p as u32 * 1_000_000 + k * 1000;
                r.announced(p, false, ids(from..from + 1000), |_| false, t);
            }
        }
        assert_eq!(r.wanted.len(), MAX_WANTED);
        check(&r);
        // a stranger that is honest: what it has gets in all the same
        r.announced(1, false, ids(0..300), |_| false, at(10));
        assert!((0..300).all(|i| r.wanted.contains_key(&id(i))) && r.wanted.len() == MAX_WANTED);
        check(&r);
        let a = r.asks(at(400));
        let mine = a.iter().find(|x| x.0 == 1).unwrap();
        assert_eq!(mine.1.len(), WINDOW.0);
        for i in &mine.1 {
            r.arrived(i, at(500));
        }
        // the liars say they have what 1 has: 1 is known by now and is asked first
        for p in 10..20 {
            r.announced(p, false, ids(1000..1010), |_| false, at(600));
        }
        r.announced(1, false, ids(1000..1010), |_| false, at(700));
        for i in 0..300 {
            r.arrived(&id(i), at(700)); // the others came meanwhile
        }
        assert!((1000..1010).all(|i| r.wanted[&id(i)].asked.is_none()));
        let a = r.asks(at(701));
        assert!(a.iter().all(|x| x.0 == 1) && a[0].1.len() == 10);
        check(&r);
        // they bring nothing, twice: not listened to for a while
        let mut now = at(1000);
        for _ in 0..4 {
            r.asks(now);
            now += GIVE_UP + Duration::from_millis(1);
            r.give_up(now);
            check(&r);
        }
        assert!((10..20).all(|p| r.lines[&p].mute.is_some() && r.lines[&p].row.is_empty()));
        r.announced(10, false, ids(5000..5001), |_| false, now);
        assert!(!r.wanted.contains_key(&id(5000)));
        r.announced(10, false, ids(5000..5001), |_| false, now + MUTE);
        assert!(r.wanted.contains_key(&id(5000)));
        // a validator is never left out
        let mut r = Relay::default();
        r.announced(1, true, ids(0..9), |_| false, t);
        for k in 1..9 {
            r.asks(t + GIVE_UP * k * 2);
            r.give_up(t + GIVE_UP * (2 * k + 1) + Duration::from_millis(1));
            r.announced(1, true, ids(0..9), |_| false, t + GIVE_UP * (2 * k + 1));
        }
        assert!(r.lines[&1].mute.is_none() && !r.wanted.is_empty());
    }
}
