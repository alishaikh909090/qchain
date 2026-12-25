//! Repeating what was lost. While a height is not final each node tells its peers what it has of it (`Here`, some
//! hundred bytes), and a peer sends what is missing. Before v0.23 every node sent all its votes and the
//! proposal again every 1.5 s: on a slow line that alone filled the line, so rounds timed out, which
//! made more votes to repeat (BENCHMARKS.md, slow links).
use crate::consensus::VoteKind;
use crate::crypto::{Address, Hash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// (kind, round, validator, block or nil)
pub type VoteId = (VoteKind, u32, Address, Option<Hash>);

/// Votes for one thing. Bit `i` of `who`: that of the `i`th active validator at this height.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Held {
    pub kind: VoteKind,
    pub round: u32,
    pub hash: Option<Hash>,
    pub who: Vec<u8>,
}

/// Where a node stands: the height it works on, its round, and what it has.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Here {
    pub height: u64,
    pub round: u32,
    pub votes: Vec<Held>,
    /// rounds whose proposal it has or is fetching
    pub proposals: Vec<u32>,
}

/// At most so many `Held` in one message, those of the latest rounds.
const MAX_HELD: usize = 64;

/// `active`: the validators in the order of `State::active_set`, the same on every node at one height.
pub fn held(votes: impl Iterator<Item = VoteId>, active: &[Address]) -> Vec<Held> {
    let mut m: BTreeMap<(u32, VoteKind, Option<Hash>), Vec<u8>> = BTreeMap::new();
    for (kind, round, who, hash) in votes {
        if let Some(i) = active.iter().position(|a| *a == who) {
            let bits = m.entry((round, kind, hash)).or_default();
            bits.resize(active.len().div_ceil(8), 0);
            bits[i / 8] |= 1 << (i % 8);
        }
    }
    (m.into_iter().rev().take(MAX_HELD))
        .map(|((round, kind, hash), who)| Held {
            kind,
            round,
            hash,
            who,
        })
        .collect()
}

impl Here {
    pub fn has(&self, (kind, round, who, hash): &VoteId, active: &[Address]) -> bool {
        let Some(i) = active.iter().position(|a| a == who) else {
            return false;
        };
        self.votes.iter().take(MAX_HELD).any(|h| {
            (h.kind, h.round, h.hash) == (*kind, *round, *hash)
                && h.who.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Vote(VoteId),
    Proposal(u32),
    /// the final block of this height
    Final(u64),
}

/// What was sent to one peer at this height: it may be on its way still when the peer says that it lacks it. So the
/// same thing goes out again after `AGAIN`, then after twice that, and so on.
#[derive(Default)]
pub struct Told(HashMap<Item, (Instant, u32)>);

const AGAIN: Duration = Duration::from_secs(2);
const MAX_WAIT: Duration = Duration::from_secs(32);

impl Told {
    pub fn sent(&mut self, i: Item, now: Instant) {
        let t = self.0.entry(i).or_insert((now, 0));
        *t = (now, t.1 + 1);
    }
    pub fn never(&self, i: &Item) -> bool {
        !self.0.contains_key(i)
    }
    /// The peer lacks this: send it (again) now?
    pub fn due(&self, i: &Item, now: Instant) -> bool {
        self.0.get(i).is_none_or(|(at, n)| {
            now.duration_since(*at) >= (AGAIN * (1 << (n - 1).min(5))).min(MAX_WAIT)
        })
    }
    /// The node works on height `h` now.
    pub fn new_height(&mut self, h: u64) {
        self.0
            .retain(|i, _| matches!(i, Item::Final(f) if f + 2 > h));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_exactly_what_it_has() {
        let active: Vec<Address> = (0..11).map(|i| [i; 32]).collect();
        let (pre, com) = (VoteKind::Prevote, VoteKind::Precommit);
        let all: Vec<VoteId> = vec![
            (pre, 3, [0; 32], None),
            (pre, 3, [9; 32], None),
            (pre, 3, [9; 32], Some([7; 32])), // voted twice
            (com, 3, [10; 32], Some([7; 32])),
            (pre, 4, [10; 32], None),
        ];
        let h = Here {
            height: 1,
            round: 4,
            votes: held(all.iter().copied(), &active),
            proposals: vec![],
        };
        assert_eq!(h.votes.len(), 4);
        for kind in [pre, com] {
            for round in 2..6 {
                for who in 0..12u8 {
                    for hash in [None, Some([7; 32]), Some([8; 32])] {
                        let v = (kind, round, [who; 32], hash);
                        assert_eq!(h.has(&v, &active), all.contains(&v), "{v:?}");
                    }
                }
            }
        }
        // the latest rounds, when it is too much; and somebody else's nonsense does no harm
        let many = (0..500).map(|r| (pre, r, [1; 32], None));
        let v = held(many, &active);
        assert_eq!((v.len(), v[0].round), (MAX_HELD, 499));
        let odd = Here {
            votes: vec![Held {
                kind: pre,
                round: 1,
                hash: None,
                who: vec![],
            }],
            ..h
        };
        assert!(!odd.has(&(pre, 1, [10; 32], None), &active));
    }

    #[test]
    fn repeats_ever_more_slowly() {
        let t = Instant::now();
        let mut told = Told::default();
        let i = Item::Proposal(0);
        assert!(told.due(&i, t));
        let (mut now, mut waits) = (t, vec![]);
        for _ in 0..8 {
            told.sent(i, now);
            let mut s = 0;
            while !told.due(&i, now + Duration::from_secs(s)) {
                s += 1;
            }
            waits.push(s);
            now += Duration::from_secs(s);
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 32, 32, 32]);
        assert!(told.due(&Item::Proposal(1), t));
        told.sent(Item::Final(8), now);
        told.new_height(9);
        assert!(told.due(&i, t) && !told.due(&Item::Final(8), now));
        told.new_height(10);
        assert!(told.0.is_empty());
    }
}
