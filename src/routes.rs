//! Who still needs to be sent what others signed. Up to v0.29 every node sent every vote and every proposal once to every peer: with 30 validators that
//! all know each other each of them sent 11 MB for a block, nearly all of it to peers that had it already (AUDIT_PREP O17).
//!
//! A node learns from what comes in. If a peer sends it a vote of validator V, that peer gets V's votes from somebody else, and need not be sent them from
//! here. Whoever is sent a vote that it has already from somebody else sends it back, once for each peer and validator, to say so (`tell`). In a network
//! where all are connected each vote then goes from its signer to everybody, once. The signer itself always sends to all its peers. What holds for V's
//! votes holds for the blocks it proposes: they come the same ways.
//!
//! What this can lose is made good by `here`: while a block is being decided each node tells its peers several times a second what it has, and those that
//! have what it lacks send it, about two of them each time. Whoever had to do that three times in a row sends to this peer at once again for a while
//! (`lacked`), and for longer each time it happens. So a connection that breaks costs its peers a fraction of a second for a few blocks, not with every one.
//!
//! Only in round 0 of a height, and only between nodes that both announce `FEATURE`; every other one is sent everything, as before. What does not look like an ordinary block is sent to
//! everybody at once, too (`Node::unusual`): otherwise a validator that tells one half of the network this and the other half that would be noticed later.

use crate::crypto::Address;
use std::collections::HashMap;

/// Announced like `compact::FEATURE`: this node asks for what it lacks as soon as it notices.
pub const FEATURE: &str = "+routes1";

/// After so many answers in a row a peer has no other way to get what it lacked.
const STRIKES: u32 = 3;
/// Blocks for which a peer that lacked something is sent it at once, the first time; doubled each time after that.
const FIRST_LEASE: u64 = 64;
const LONGEST_LEASE: u64 = 1 << 14;
/// How many of the peers that have something should answer one that lacks it.
const ANSWERS: usize = 2;

#[derive(Clone, Copy, Debug)]
struct Route {
    /// sent at once up to this height all the same
    until: u64,
    /// how long the next lease is
    lease: u64,
    /// it knows that we get this elsewhere, too
    told: bool,
    /// how often in a row it lacked something
    strikes: u32,
}

/// What one peer gets without us, by who signed it. Not in here: it is sent.
#[derive(Default)]
pub struct Routes(HashMap<Address, Route>);

impl Routes {
    /// The peer has something signed by `who` that it did not get from here.
    pub fn elsewhere(&mut self, who: Address) {
        let r = self.0.entry(who).or_insert(Route {
            until: 0,
            lease: FIRST_LEASE,
            told: false,
            strikes: 0,
        });
        r.strikes = 0;
    }
    /// It sent us something signed by `who` that we had already. True the first time: then it is told by sending the same thing back.
    pub fn tell(&mut self, who: Address) -> bool {
        self.elsewhere(who);
        !std::mem::replace(&mut self.0.get_mut(&who).unwrap().told, true)
    }
    /// Is what `who` signed at height `h` sent to this peer at once?
    pub fn wanted(&self, who: &Address, h: u64) -> bool {
        self.0.get(who).is_none_or(|r| h <= r.until)
    }
    /// The peer lacked something signed by `who` that was held back.
    pub fn lacked(&mut self, who: &Address, h: u64) {
        if let Some(r) = self.0.get_mut(who)
            && h > r.until
        {
            r.strikes += 1;
            if r.strikes < STRIKES {
                return;
            }
            r.strikes = 0;
            r.until = h + r.lease;
            r.lease = (r.lease * 2).min(LONGEST_LEASE);
        }
    }
    /// Forget the validators that are gone.
    pub fn keep(&mut self, active: impl Fn(&Address) -> bool) {
        self.0.retain(|a, _| active(a));
    }
}

/// Should this node answer a peer that lacks something, if `others` more peers of this one may have it, too? About `ANSWERS` of them say yes; those who
/// say no may say yes the next time the peer tells what it has.
pub fn answers(others: usize, dice: u64) -> bool {
    dice % (others as u64 + 1) < ANSWERS as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = (self.0)
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 24
        }
    }

    #[test]
    fn learns_and_forgets() {
        let (mut r, v) = (Routes::default(), [1; 32]);
        let lacked = |r: &mut Routes, h, n| (0..n).for_each(|_| r.lacked(&v, h));
        assert!(r.wanted(&v, 5));
        lacked(&mut r, 5, 9); // was never held back
        r.elsewhere(v);
        assert!(!r.wanted(&v, 5) && r.wanted(&[2; 32], 5));
        // three times in a row, and not twice
        lacked(&mut r, 5, 2);
        r.elsewhere(v);
        lacked(&mut r, 5, 2);
        assert!(!r.wanted(&v, 5));
        lacked(&mut r, 5, 1);
        assert!(r.wanted(&v, 5 + 64) && !r.wanted(&v, 6 + 64));
        r.elsewhere(v); // does not end it
        lacked(&mut r, 9, 9); // nor does another time within it make it longer
        assert!(r.wanted(&v, 69) && !r.wanted(&v, 70));
        lacked(&mut r, 70, 3);
        assert!(r.wanted(&v, 70 + 128) && !r.wanted(&v, 71 + 128));
        // it is told once
        assert!(r.tell(v) && !r.tell(v) && r.tell([3; 32]) && !r.tell([3; 32]));
        r.keep(|_| false);
        assert!(r.wanted(&v, 1 << 50) && r.tell(v));
    }

    #[test]
    fn about_two_answer() {
        let mut rng = Rng(3);
        for n in [1usize, 2, 3, 10, 50] {
            let yes = (0..10_000 * n)
                .filter(|_| answers(n - 1, rng.next()))
                .count();
            let want = 10_000 * n.min(ANSWERS);
            assert!(yes.abs_diff(want) < want / 20, "{n}: {yes}");
        }
    }

    /// A network in small: each message takes a random time over each connection, every node sends on as `node.rs` does, and every 300 ms says what it has.
    struct Net {
        links: BTreeSet<(usize, usize)>,
        n: usize,
        routes: BTreeMap<(usize, usize), Routes>,
        rng: Rng,
    }
    impl Net {
        fn new(n: usize, links: impl Iterator<Item = (usize, usize)>) -> Net {
            let links: BTreeSet<_> = links.flat_map(|(a, b)| [(a, b), (b, a)]).collect();
            Net {
                routes: links.iter().map(|l| (*l, Routes::default())).collect(),
                links,
                n,
                rng: Rng(11),
            }
        }
        fn who(v: usize) -> Address {
            [v as u8; 32]
        }
        fn peers(&self, a: usize) -> Vec<usize> {
            (self.links.range((a, 0)..(a + 1, 0)).map(|l| l.1)).collect()
        }
        /// Everybody votes at once. Returns how many votes were sent, and after how many milliseconds everybody had all.
        fn block(&mut self, h: u64) -> (usize, u64) {
            // (time, from, to, whose vote)
            let mut on_way = BTreeSet::<(u64, usize, usize, usize)>::new();
            let mut has: Vec<BTreeMap<usize, u64>> = vec![BTreeMap::new(); self.n];
            let mut told = HashSet::<(usize, usize, usize)>::new();
            let (mut sent, mut now) = (0, 0);
            let mut push = |s: &mut Self,
                            now: u64,
                            a: usize,
                            b: usize,
                            v: usize,
                            told: &mut HashSet<_>,
                            on_way: &mut BTreeSet<_>| {
                told.insert((a, b, v));
                on_way.insert((now + 5 + s.rng.next() % 60, a, b, v));
                sent += 1;
            };
            for (v, has) in has.iter_mut().enumerate() {
                has.insert(v, 0);
                for p in self.peers(v) {
                    push(self, 0, v, p, v, &mut told, &mut on_way);
                }
            }
            let mut all_at = None;
            while all_at.is_none() || !on_way.is_empty() {
                if all_at.is_none() && has.iter().all(|x| x.len() == self.n) {
                    all_at = Some(now);
                }
                assert!(now < 60_000, "a vote never comes");
                let next_round = now / 300 * 300 + 300;
                if let Some((t, a, b, v)) = on_way.first().copied().filter(|m| m.0 < next_round) {
                    on_way.remove(&(t, a, b, v));
                    now = t;
                    if !self.links.contains(&(a, b)) {
                        continue;
                    }
                    (self.routes.get_mut(&(b, a)).unwrap()).elsewhere(Self::who(v));
                    if has[b].contains_key(&v) {
                        let back = (self.routes.get_mut(&(b, a)).unwrap()).tell(Self::who(v));
                        if back && !told.contains(&(b, a, v)) {
                            push(self, now, b, a, v, &mut told, &mut on_way);
                        }
                        continue;
                    }
                    has[b].insert(v, now);
                    for p in self.peers(b).into_iter().filter(|p| *p != a) {
                        if self.routes[&(b, p)].wanted(&Self::who(v), h) {
                            push(self, now, b, p, v, &mut told, &mut on_way);
                        }
                    }
                    continue;
                }
                now = next_round;
                // everybody says what it has, and is heard at once
                for a in 0..self.n {
                    let peers = self.peers(a);
                    for p in &peers {
                        let old: Vec<usize> = (has[a].iter())
                            .filter(|(_, t)| **t + 150 <= now)
                            .map(|(v, _)| *v)
                            .collect();
                        for v in old {
                            if told.contains(&(a, *p, v)) {
                                continue;
                            }
                            if has[*p].contains_key(&v) {
                                (self.routes.get_mut(&(a, *p)).unwrap()).elsewhere(Self::who(v));
                            } else if answers(peers.len() - 1, self.rng.next()) {
                                (self.routes.get_mut(&(a, *p)).unwrap()).lacked(&Self::who(v), h);
                                push(self, now, a, *p, v, &mut told, &mut on_way);
                            }
                        }
                    }
                }
            }
            (sent, all_at.unwrap())
        }
    }

    /// All connected: after a few blocks each vote goes once to each. Before it was once over each connection, in one direction at least.
    #[test]
    fn everybody_knows_everybody() {
        let n = 20;
        let mut net = Net::new(n, (0..n).flat_map(|a| (0..a).map(move |b| (a, b))));
        let first = net.block(1).0;
        for h in 2..20 {
            net.block(h);
        }
        let (sent, took) = net.block(20);
        assert!(first > 6 * n * (n - 1), "{first}"); // sent as before
        assert!(sent <= n * (n - 1) * 11 / 10, "{sent}");
        assert!(took < 70, "{took}");
    }

    /// Few connections, and some that break: a vote is late once and then not again.
    #[test]
    fn a_line_a_ring_and_a_broken_line() {
        let n = 12;
        // a ring with one more connection for each: at most a few steps between any two
        let ring = (0..n).flat_map(|a| [(a, (a + 1) % n), (a, (a + 4) % n)]);
        let mut net = Net::new(n, ring);
        let mut late = 0;
        for h in 1..=400 {
            if h == 200 {
                for l in [(0, 1), (1, 0), (5, 9), (9, 5)] {
                    net.links.remove(&l);
                    net.routes.remove(&l);
                }
            }
            let (sent, took) = net.block(h);
            late += (took >= 300) as usize;
            assert!(took < 3_000, "block {h}: {took} ms");
            if h == 199 || h == 400 {
                // everybody needs each vote once; 24 or 22 connections would be up to 44 for each
                assert!(sent < n * (n - 1) * 5 / 2, "{h}: {sent}");
            }
        }
        assert!(
            late <= 60,
            "{late} of 400 blocks waited for somebody to ask"
        );
        // a line: nobody has a choice, and nothing is ever late after the first blocks
        let mut line = Net::new(6, (1..6).map(|a| (a - 1, a)));
        for h in 1..100 {
            let (sent, took) = line.block(h);
            assert!(sent == 30 && took < 330, "{sent} {took}");
        }
    }
}
