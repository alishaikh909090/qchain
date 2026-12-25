//! Tendermint-style BFT consensus state machine (propose / prevote / precommit, locking, rounds).
//!
//! This module is PURE: no clock, no network, no disk, no signatures. It consumes already
//! authenticated events (a proposal from the round's leader, a vote from a validator, a timeout)
//! and returns `Action`s that the node adapter (`node.rs`) carries out. That keeps the safety
//! logic small enough to test exhaustively with a deterministic, adversarial simulation (see the
//! tests at the bottom of this file).
//!
//! Rules follow the Tendermint paper (Buchman, Kwon, Milosevic: "The latest gossip on BFT
//! consensus", Algorithm 1). Notation: n = total voting power, quorum = strictly more than 2n/3.
//!
//! Safety argument in one paragraph: a block is decided when > 2/3 of power precommitted it in
//! some round r. A validator precommits a block only after seeing > 2/3 prevotes for it, and then
//! LOCKS on it: it prevotes only that block (or nil) in later rounds, unless it sees a proof of
//! lock (> 2/3 prevotes for another block) from a round at or after its own lock. Two quorums
//! overlap in > 1/3 of power, i.e. in at least one honest validator, and honest validators never
//! sign two different votes of the same kind in the same round (guarded by `signed`, which the
//! node persists BEFORE the vote leaves the machine). So no two different blocks can both gather
//! a precommit quorum, in any round, as long as < 1/3 of power is Byzantine.
//!
//! Liveness: after GST (messages delivered within a bound) rounds grow their timeouts until an
//! honest leader's proposal is seen by everyone; then everyone prevotes and precommits it.

#[cfg(test)]
use crate::chain::pick_proposer;
use crate::crypto::{Address, Hash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum VoteKind {
    Prevote = 1,
    Precommit = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Propose,
    Prevote,
    Precommit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Timeout {
    Propose,
    Prevote,
    Precommit,
}

/// Timeout lengths in milliseconds; they grow with the round so that, after GST, some round
/// is long enough for every honest message to arrive.
pub fn timeout_ms(kind: Timeout, round: u32) -> u64 {
    let r = round.min(60) as u64;
    match kind {
        Timeout::Propose => 3000 + 1000 * r,
        Timeout::Prevote => 1000 + 500 * r,
        Timeout::Precommit => 1000 + 500 * r,
    }
}

/// How many rounds ahead of ours a single validator may have stored votes (memory bound).
const MAX_FUTURE_VOTES_PER_VALIDATOR: usize = 64;
/// Distinct values stored per (validator, kind, round); two already prove double-signing.
const MAX_VALUES_PER_VOTER: usize = 3;
/// Hard cap including relevant values (nil / known blocks).
const MAX_RELEVANT_VALUES_PER_VOTER: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// We are the leader of `round`: broadcast a proposal. `reuse = Some((hash, pol_round))`
    /// means re-propose that already-known block (our `valid` value) instead of building one.
    Propose {
        round: u32,
        reuse: Option<(Hash, u32)>,
    },
    /// Sign and broadcast this vote. The engine has ALREADY recorded it as signed; the node must
    /// persist the snapshot before sending it.
    Vote {
        kind: VoteKind,
        round: u32,
        hash: Option<Hash>,
    },
    /// Start a timer; when it fires call `on_timeout(kind, round)`.
    Schedule { kind: Timeout, round: u32 },
    /// Block `hash` is final (> 2/3 precommits in `round`).
    Decide { round: u32, hash: Hash },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteResult {
    /// Recorded.
    New,
    /// Same vote already recorded.
    Duplicate,
    /// Same validator, same kind and round, DIFFERENT value: provable double-sign. The vote is
    /// still counted for its own value (an equivocator counts once per value — required for
    /// liveness, and safe because two quorums still share an honest validator); the node should
    /// build Evidence from the two signatures.
    Conflict,
    /// Not a validator of this height, wrong height state, or over the memory bound.
    Rejected,
}

/// Everything that must survive a restart for safety. Persist atomically before sending votes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub height: u64,
    pub round: u32,
    pub step: Step,
    pub locked: Option<(u32, Hash)>,
    pub valid: Option<(u32, Hash)>,
    /// Every vote this node has signed at this height: (kind, round, value).
    pub signed: Vec<(VoteKind, u32, Option<Hash>)>,
    /// Rounds in which this node proposed or may have proposed (never propose twice in a round). A round in which it is the leader and
    /// still waits for something to propose is not in it (`Engine::wait_to_propose`).
    pub proposed: Vec<u32>,
}

/// (kind, round) -> validator -> the distinct values it voted for (an equivocator has several).
type VoteBook = BTreeMap<(VoteKind, u32), BTreeMap<Address, Vec<Option<Hash>>>>;

pub struct Engine {
    me: Option<Address>,
    height: u64,
    vals: Vec<(Address, u64)>,
    total: u64,
    /// leader of round 0
    first: Address,
    round: u32,
    step: Step,
    locked: Option<(u32, Hash)>,
    valid: Option<(u32, Hash)>,
    /// round -> (block hash, pol_round) from that round's leader (first one wins).
    proposals: BTreeMap<u32, (Hash, Option<u32>)>,
    /// known block -> is it valid (validated by the adapter against the chain).
    blocks: BTreeMap<Hash, bool>,
    /// per (kind, round) and validator: every distinct value seen (normally one; an equivocator
    /// has two or more and counts once towards EACH value, as in the Tendermint paper)
    votes: VoteBook,
    signed: BTreeMap<(VoteKind, u32), Option<Hash>>,
    /// rounds whose `Action::Propose` was given out; never given out twice
    proposed: BTreeSet<u32>,
    /// of those the one the node has certainly signed nothing for yet, because it waits for transactions
    waiting: Option<u32>,
    fired: BTreeSet<(u32, u8)>,
    decided: Option<(u32, Hash)>,
}

impl Engine {
    /// `new` with the leader that the hash of the previous block chooses (protocols 1 to 3).
    #[cfg(test)]
    pub fn after(
        me: Option<Address>,
        height: u64,
        vals: Vec<(Address, u64)>,
        prev: Hash,
    ) -> (Self, Vec<Action>) {
        let first = pick_proposer(&vals, &prev, height, 0);
        Engine::new(me, height, vals, first)
    }
    #[cfg(test)]
    pub fn restore_after(
        me: Option<Address>,
        vals: Vec<(Address, u64)>,
        prev: Hash,
        s: Snapshot,
    ) -> (Self, Vec<Action>) {
        let first = pick_proposer(&vals, &prev, s.height, 0);
        Engine::restore(me, vals, first, s)
    }

    /// `vals` = active validator set (address, power) for this height; `first` = the leader of round 0
    /// (`Chain::proposer_for`). `me` = our address if we are a validator.
    pub fn new(
        me: Option<Address>,
        height: u64,
        vals: Vec<(Address, u64)>,
        first: Address,
    ) -> (Self, Vec<Action>) {
        let me = me.filter(|m| vals.iter().any(|(a, _)| a == m));
        let total = vals.iter().map(|(_, s)| s).sum();
        let mut e = Engine {
            me,
            height,
            vals,
            total,
            first,
            round: 0,
            step: Step::Propose,
            locked: None,
            valid: None,
            proposals: BTreeMap::new(),
            blocks: BTreeMap::new(),
            votes: BTreeMap::new(),
            signed: BTreeMap::new(),
            proposed: BTreeSet::new(),
            waiting: None,
            fired: BTreeSet::new(),
            decided: None,
        };
        let mut out = vec![];
        e.start_round(0, &mut out);
        (e, out)
    }

    /// Rebuild after a restart. Votes received before the crash are gone (peers re-gossip them);
    /// what matters for safety — lock, valid value, signed votes — is restored exactly.
    pub fn restore(
        me: Option<Address>,
        vals: Vec<(Address, u64)>,
        first: Address,
        s: Snapshot,
    ) -> (Self, Vec<Action>) {
        let (mut e, _) = Engine::new(me, s.height, vals, first);
        e.round = s.round;
        e.step = s.step;
        e.locked = s.locked;
        e.valid = s.valid;
        e.signed = s.signed.into_iter().map(|(k, r, h)| ((k, r), h)).collect();
        e.proposed = s.proposed.into_iter().collect();
        // our own votes count towards quorums again (peers re-gossip everyone else's)
        if let Some(me) = e.me {
            for ((k, r), h) in e.signed.clone() {
                e.votes.entry((k, r)).or_default().insert(me, vec![h]);
            }
        }
        let mut out = vec![];
        // Stopped as the leader while it waited for something to propose: nothing was signed for this round, or the round would be in
        // `proposed`. So it still has its turn. (Without this the others waited for it as long as an idle leader may take.)
        if e.step == Step::Propose {
            e.take_turn(&mut out);
        }
        out.push(Action::Schedule {
            kind: match e.step {
                Step::Propose => Timeout::Propose,
                Step::Prevote => Timeout::Prevote,
                Step::Precommit => Timeout::Precommit,
            },
            round: e.round,
        });
        (e, out)
    }

    /// The node has its turn in `round` (`Action::Propose`), has signed nothing for it, and will wait: from now on `snapshot` says so.
    pub fn wait_to_propose(&mut self, round: u32) {
        if round == self.round && self.step == Step::Propose && self.proposed.contains(&round) {
            self.waiting = Some(round);
        }
    }
    /// To be called, and `snapshot` to be on disk, before a proposal for `round` is signed.
    pub fn about_to_propose(&mut self, round: u32) {
        self.proposed.insert(round);
        self.waiting = None;
    }
    pub fn waits_to_propose(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            height: self.height,
            round: self.round,
            step: self.step,
            locked: self.locked,
            valid: self.valid,
            signed: self.signed.iter().map(|((k, r), h)| (*k, *r, *h)).collect(),
            proposed: (self.proposed.iter().copied())
                .filter(|r| self.waiting != Some(*r))
                .collect(),
        }
    }

    pub fn height(&self) -> u64 {
        self.height
    }
    pub fn round(&self) -> u32 {
        self.round
    }
    pub fn step(&self) -> Step {
        self.step
    }
    pub fn locked(&self) -> Option<(u32, Hash)> {
        self.locked
    }
    pub fn valid(&self) -> Option<(u32, Hash)> {
        self.valid
    }
    pub fn decided(&self) -> Option<(u32, Hash)> {
        self.decided
    }
    pub fn proposer(&self, round: u32) -> Address {
        crate::turns::after(&self.vals, &self.first, round)
    }
    pub fn power_of(&self, a: &Address) -> u64 {
        self.vals
            .iter()
            .find(|(x, _)| x == a)
            .map(|(_, s)| *s)
            .unwrap_or(0)
    }
    /// What we signed for (kind, round), if anything.
    pub fn signed_vote(&self, kind: VoteKind, round: u32) -> Option<Option<Hash>> {
        self.signed.get(&(kind, round)).copied()
    }
    /// Our signed votes in rounds >= `from_round`, plus every round that matters for a lock.
    pub fn my_votes_since(&self, from_round: u32) -> Vec<(VoteKind, u32, Option<Hash>)> {
        let keep = [self.locked.map(|l| l.0), self.valid.map(|v| v.0)];
        self.signed
            .iter()
            .filter(|((_, r), _)| *r >= from_round || keep.contains(&Some(*r)))
            .map(|((k, r), h)| (*k, *r, *h))
            .collect()
    }

    #[cfg(test)]
    pub fn debug(&self) -> String {
        let f = |k| {
            self.votes.get(&(k, 0)).map(|m| {
                m.iter()
                    .map(|(a, h)| (a[0], h.iter().map(|x| x.map(|x| x[0])).collect::<Vec<_>>()))
                    .collect::<Vec<_>>()
            })
        };
        format!(
            "total={} pv0={:?} pc0={:?} fired={:?}",
            self.total,
            f(VoteKind::Prevote),
            f(VoteKind::Precommit),
            self.fired
        )
    }
    /// The prevotes (from ANY validator) that justify our lock / valid value: the proof of lock.
    /// Gossiping them lets peers that missed some of them (e.g. withheld by a Byzantine
    /// validator) still accept a re-proposal that cites this round as `pol_round`.
    pub fn proof_votes(&self) -> Vec<(VoteKind, u32, Address, Option<Hash>)> {
        let mut out = vec![];
        let mut seen = BTreeSet::new();
        for (r, h) in [self.locked, self.valid].into_iter().flatten() {
            if !seen.insert((r, h)) {
                continue;
            }
            if let Some(m) = self.votes.get(&(VoteKind::Prevote, r)) {
                for (a, hs) in m {
                    if hs.contains(&Some(h)) {
                        out.push((VoteKind::Prevote, r, *a, Some(h)));
                    }
                }
            }
        }
        out
    }
    /// Every vote we hold (any validator) for rounds >= `from_round`. Used for stall gossip:
    /// a vote that was lost in transit must eventually reach everyone, or a node can sit in an
    /// old round forever waiting for a quorum that others already saw.
    pub fn votes_since(&self, from_round: u32) -> Vec<(VoteKind, u32, Address, Option<Hash>)> {
        let mut out = vec![];
        for ((k, r), m) in self.votes.range((VoteKind::Prevote, from_round)..) {
            if *r < from_round {
                continue;
            }
            for (a, hs) in m {
                for h in hs {
                    out.push((*k, *r, *a, *h));
                }
            }
        }
        out
    }
    fn quorum(&self, power: u64) -> bool {
        (power as u128) * 3 > (self.total as u128) * 2
    }
    fn one_third_plus(&self, power: u64) -> bool {
        (power as u128) * 3 > self.total as u128
    }
    fn tally(&self, kind: VoteKind, round: u32, want: Option<Option<Hash>>) -> u64 {
        let Some(m) = self.votes.get(&(kind, round)) else {
            return 0;
        };
        m.iter()
            .filter(|(_, hs)| want.is_none_or(|w| hs.contains(&w)))
            .map(|(a, _)| self.power_of(a))
            .sum()
    }

    // ---------- events ----------

    /// A block (hash) became known, with the adapter's verdict on its validity. Needed so a
    /// decision can complete when the precommits arrive before the block.
    pub fn add_block(&mut self, hash: Hash, valid: bool) -> Vec<Action> {
        self.blocks.entry(hash).or_insert(valid);
        let mut out = vec![];
        self.run(&mut out);
        out
    }

    /// A proposal for `round` from `from`. The adapter has verified the leader's signature and
    /// the block; we re-check that `from` really is the leader of that round.
    pub fn on_proposal(
        &mut self,
        round: u32,
        from: Address,
        hash: Hash,
        pol_round: Option<u32>,
        valid: bool,
    ) -> Vec<Action> {
        let mut out = vec![];
        if self.decided.is_some() || from != self.proposer(round) {
            return out;
        }
        if pol_round.is_some_and(|p| p >= round) {
            return out; // a proof-of-lock round must be earlier than the proposal's round
        }
        self.blocks.entry(hash).or_insert(valid);
        self.proposals.entry(round).or_insert((hash, pol_round));
        self.run(&mut out);
        out
    }

    pub fn on_vote(
        &mut self,
        kind: VoteKind,
        round: u32,
        validator: Address,
        hash: Option<Hash>,
    ) -> (VoteResult, Vec<Action>) {
        let mut out = vec![];
        if self.power_of(&validator) == 0 {
            return (VoteResult::Rejected, out);
        }
        let existing = self
            .votes
            .get(&(kind, round))
            .and_then(|m| m.get(&validator))
            .cloned();
        if let Some(prev) = &existing {
            if prev.contains(&hash) {
                return (VoteResult::Duplicate, out);
            }
            // An equivocator is already provably guilty; past a small cap we only keep values that
            // matter (nil, or a block we know a proposal for), so it cannot fill memory with junk
            // but also cannot hide the one vote that completes a proof of lock.
            let relevant = hash.is_none_or(|h| self.blocks.contains_key(&h));
            if prev.len() >= MAX_VALUES_PER_VOTER
                && !(relevant && prev.len() < MAX_RELEVANT_VALUES_PER_VOTER)
            {
                return (VoteResult::Rejected, out);
            }
        }
        if round > self.round {
            let ahead = self
                .votes
                .iter()
                .filter(|((_, r), m)| *r > self.round && m.contains_key(&validator))
                .count();
            if ahead >= MAX_FUTURE_VOTES_PER_VALIDATOR {
                return (VoteResult::Rejected, out);
            }
        }
        self.votes
            .entry((kind, round))
            .or_default()
            .entry(validator)
            .or_default()
            .push(hash);
        if self.decided.is_none() {
            self.run(&mut out);
        }
        let r = if existing.is_some() {
            VoteResult::Conflict
        } else {
            VoteResult::New
        };
        (r, out)
    }

    pub fn on_timeout(&mut self, kind: Timeout, round: u32) -> Vec<Action> {
        let mut out = vec![];
        if self.decided.is_some() || round != self.round {
            return out;
        }
        match kind {
            Timeout::Propose if self.step == Step::Propose => {
                self.cast(VoteKind::Prevote, round, None, &mut out);
                self.step = Step::Prevote;
            }
            Timeout::Prevote if self.step == Step::Prevote => {
                self.cast(VoteKind::Precommit, round, None, &mut out);
                self.step = Step::Precommit;
            }
            Timeout::Precommit => self.start_round(round + 1, &mut out),
            _ => {}
        }
        self.run(&mut out);
        out
    }

    // ---------- internals ----------

    fn start_round(&mut self, round: u32, out: &mut Vec<Action>) {
        self.round = round;
        self.step = Step::Propose;
        self.waiting = None;
        self.take_turn(out);
        out.push(Action::Schedule {
            kind: Timeout::Propose,
            round,
        });
    }

    /// If we lead this round and have not had our turn in it: now.
    fn take_turn(&mut self, out: &mut Vec<Action>) {
        let round = self.round;
        if self.me.is_some_and(|me| me == self.proposer(round)) && self.proposed.insert(round) {
            out.push(Action::Propose {
                round,
                reuse: self.valid.map(|(vr, h)| (h, vr)),
            });
        }
    }

    /// Record and emit one of OUR votes — unless it would contradict a vote we already signed
    /// (then it is dropped: double-signing is never allowed, whatever the inputs).
    fn cast(&mut self, kind: VoteKind, round: u32, hash: Option<Hash>, out: &mut Vec<Action>) {
        if self.me.is_none() {
            return;
        }
        match self.signed.get(&(kind, round)) {
            Some(prev) if *prev != hash => return,
            _ => {}
        }
        self.signed.insert((kind, round), hash);
        out.push(Action::Vote { kind, round, hash });
    }

    /// Apply the "upon" rules until nothing more fires.
    fn run(&mut self, out: &mut Vec<Action>) {
        while self.decided.is_none() && self.step_once(out) {}
    }

    fn step_once(&mut self, out: &mut Vec<Action>) -> bool {
        // Decide: > 2/3 precommits for a known, valid block in ANY round.
        let rounds: Vec<u32> = self
            .votes
            .keys()
            .filter(|(k, _)| *k == VoteKind::Precommit)
            .map(|(_, r)| *r)
            .collect();
        for r in rounds {
            let mut per: BTreeMap<Hash, u64> = BTreeMap::new();
            for (a, hs) in &self.votes[&(VoteKind::Precommit, r)] {
                for h in hs.iter().flatten() {
                    *per.entry(*h).or_default() += self.power_of(a);
                }
            }
            for (h, p) in per {
                if self.quorum(p) && self.blocks.get(&h) == Some(&true) {
                    self.decided = Some((r, h));
                    out.push(Action::Decide { round: r, hash: h });
                    return true;
                }
            }
        }

        // Skip: > 1/3 of power active in a higher round -> jump there (we are behind).
        let mut ahead: BTreeMap<u32, BTreeSet<Address>> = BTreeMap::new();
        for ((_, r), m) in &self.votes {
            if *r > self.round {
                ahead.entry(*r).or_default().extend(m.keys().copied());
            }
        }
        for (r, who) in ahead {
            let p: u64 = who.iter().map(|a| self.power_of(a)).sum();
            if self.one_third_plus(p) {
                self.start_round(r, out);
                return true;
            }
        }

        let r = self.round;

        // L22 / L28: the leader's proposal for this round, while still in the propose step.
        if self.step == Step::Propose
            && let Some(&(h, pol)) = self.proposals.get(&r)
        {
            let valid = self.blocks.get(&h) == Some(&true);
            match pol {
                None => {
                    let ok = valid && self.locked.is_none_or(|(_, lh)| lh == h);
                    self.cast(VoteKind::Prevote, r, ok.then_some(h), out);
                    self.step = Step::Prevote;
                    return true;
                }
                Some(vr) => {
                    // wait until we have seen the proof of lock; otherwise the propose
                    // timeout will make us prevote nil
                    if self.quorum(self.tally(VoteKind::Prevote, vr, Some(Some(h)))) {
                        let ok = valid && self.locked.is_none_or(|(lr, lh)| lr <= vr || lh == h);
                        self.cast(VoteKind::Prevote, r, ok.then_some(h), out);
                        self.step = Step::Prevote;
                        return true;
                    }
                }
            }
        }

        // L34: > 2/3 prevotes of any kind -> start the prevote timeout (once per round).
        if self.step == Step::Prevote
            && self.quorum(self.tally(VoteKind::Prevote, r, None))
            && self.fired.insert((r, 34))
        {
            out.push(Action::Schedule {
                kind: Timeout::Prevote,
                round: r,
            });
            return true;
        }

        // L36: proposal + > 2/3 prevotes for it -> lock (if still prevoting) and record valid.
        if self.step != Step::Propose
            && let Some(&(h, _)) = self.proposals.get(&r)
            && self.blocks.get(&h) == Some(&true)
            && self.quorum(self.tally(VoteKind::Prevote, r, Some(Some(h))))
            && self.fired.insert((r, 36))
        {
            if self.step == Step::Prevote {
                self.locked = Some((r, h));
                self.cast(VoteKind::Precommit, r, Some(h), out);
                self.step = Step::Precommit;
            }
            self.valid = Some((r, h));
            return true;
        }

        // L44: > 2/3 prevote NIL -> precommit nil.
        if self.step == Step::Prevote && self.quorum(self.tally(VoteKind::Prevote, r, Some(None))) {
            self.cast(VoteKind::Precommit, r, None, out);
            self.step = Step::Precommit;
            return true;
        }

        // L47: > 2/3 precommits of any kind -> start the precommit timeout (once per round).
        if self.quorum(self.tally(VoteKind::Precommit, r, None)) && self.fired.insert((r, 47)) {
            out.push(Action::Schedule {
                kind: Timeout::Precommit,
                round: r,
            });
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
