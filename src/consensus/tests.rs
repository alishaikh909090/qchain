//! Deterministic simulation + unit tests for the consensus engine.
//! The simulation plays the role of the node adapter: it runs one `Engine` per honest
//! validator, delivers messages through an adversarial network (drop / delay / duplicate before
//! "GST", bounded delay after), lets Byzantine validators send arbitrary signed-looking votes,
//! crashes and restarts nodes from their persisted snapshot, and asserts safety and liveness.

use super::*;
use crate::crypto::sha3;
use std::collections::VecDeque;

fn addr(i: usize) -> Address {
    [i as u8 + 1; 32]
}
fn hh(tag: &str, a: usize, r: u32) -> Hash {
    sha3(format!("{tag}/{a}/{r}").as_bytes())
}
fn equal(n: usize) -> Vec<(Address, u64)> {
    (0..n).map(|i| (addr(i), 100)).collect()
}
/// find a `prev` hash whose round-0 leader is validator `idx`
fn prev_with_leader(vals: &[(Address, u64)], idx: usize) -> Hash {
    for s in 0u32.. {
        let p = sha3(&s.to_le_bytes());
        if pick_proposer(vals, &p, 1, 0) == vals[idx].0 {
            return p;
        }
    }
    unreachable!()
}

// ---------------- pure unit tests (hand-fed engine) ----------------

struct T {
    e: Engine,
    me: Address,
    log: Vec<Action>,
}
impl T {
    /// engine for validator `me` among `vals`; leader of round r is looked up, not chosen
    fn new(me: usize, vals: Vec<(Address, u64)>, prev: Hash) -> T {
        let (e, a) = Engine::after(Some(addr(me)), 1, vals, prev);
        T {
            e,
            me: addr(me),
            log: a,
        }
    }
    fn feed(&mut self, mut a: Vec<Action>) {
        // our own votes must be fed back, as the adapter does
        let mut i = 0;
        self.log.append(&mut a);
        while i < self.log.len() {
            if let Action::Vote { kind, round, hash } = self.log[i].clone() {
                let (_, more) = self.e.on_vote(kind, round, self.me, hash);
                self.log.extend(more);
            }
            i += 1;
        }
    }
    fn prop(&mut self, round: u32, hash: Hash, pol: Option<u32>, valid: bool) {
        let from = self.e.proposer(round);
        let a = self.e.on_proposal(round, from, hash, pol, valid);
        self.feed(a);
    }
    fn vote(&mut self, kind: VoteKind, round: u32, who: usize, hash: Option<Hash>) -> VoteResult {
        let (r, a) = self.e.on_vote(kind, round, addr(who), hash);
        self.feed(a);
        r
    }
    fn tmo(&mut self, k: Timeout, r: u32) {
        let a = self.e.on_timeout(k, r);
        self.feed(a);
    }
    fn voted(&self, kind: VoteKind, round: u32) -> Option<Option<Hash>> {
        self.e.signed_vote(kind, round)
    }
}

/// me = validator 0 of 4 and NOT a leader in rounds 0..=2 (so we only react); with round-robin
/// rotation it then leads round 3
fn follower() -> T {
    let vals = equal(4);
    for s in 0u32.. {
        let prev = sha3(&s.to_le_bytes());
        if (0..3).all(|r| pick_proposer(&vals, &prev, 1, r) != addr(0)) {
            return T::new(0, vals, prev);
        }
    }
    unreachable!()
}

#[test]
fn prevotes_valid_proposal_and_locks_on_quorum() {
    let mut t = follower();
    let a = hh("A", 0, 0);
    t.prop(0, a, None, true);
    assert_eq!(t.voted(VoteKind::Prevote, 0), Some(Some(a)));
    // two more prevotes for A (3/4 power incl. ours) -> lock + precommit
    t.vote(VoteKind::Prevote, 0, 1, Some(a));
    assert_eq!(t.e.locked(), None);
    t.vote(VoteKind::Prevote, 0, 2, Some(a));
    assert_eq!(t.e.locked(), Some((0, a)));
    assert_eq!(t.voted(VoteKind::Precommit, 0), Some(Some(a)));
    assert_eq!(t.e.valid(), Some((0, a)));
}

#[test]
fn invalid_proposal_gets_nil_prevote() {
    let mut t = follower();
    t.prop(0, hh("bad", 0, 0), None, false);
    assert_eq!(t.voted(VoteKind::Prevote, 0), Some(None));
}

#[test]
fn proposal_from_non_leader_is_ignored() {
    let mut t = follower();
    let leader = t.e.proposer(0);
    let other = (0..4).map(addr).find(|a| *a != leader).unwrap();
    let a = t.e.on_proposal(0, other, hh("A", 1, 0), None, true);
    assert!(a.is_empty());
    assert_eq!(t.voted(VoteKind::Prevote, 0), None);
}

#[test]
fn proposal_with_bad_pol_round_is_ignored() {
    let mut t = follower();
    let from = t.e.proposer(0);
    assert!(
        t.e.on_proposal(0, from, hh("A", 1, 0), Some(0), true)
            .is_empty()
    );
    assert_eq!(t.voted(VoteKind::Prevote, 0), None);
}

#[test]
fn propose_timeout_prevotes_nil_then_prevote_timeout_precommits_nil() {
    let mut t = follower();
    t.tmo(Timeout::Propose, 0);
    assert_eq!(t.voted(VoteKind::Prevote, 0), Some(None));
    assert_eq!(t.e.step(), Step::Prevote);
    t.tmo(Timeout::Prevote, 0);
    assert_eq!(t.voted(VoteKind::Precommit, 0), Some(None));
    assert_eq!(t.e.step(), Step::Precommit);
    t.tmo(Timeout::Precommit, 0);
    assert_eq!(t.e.round(), 1);
    assert_eq!(t.e.step(), Step::Propose);
}

#[test]
fn stale_timeouts_are_ignored() {
    let mut t = follower();
    t.tmo(Timeout::Precommit, 0);
    assert_eq!(t.e.round(), 1);
    t.tmo(Timeout::Propose, 0); // old round
    assert_eq!(t.voted(VoteKind::Prevote, 0), None);
    t.tmo(Timeout::Prevote, 1); // wrong step
    assert_eq!(t.voted(VoteKind::Precommit, 1), None);
}

#[test]
fn locked_validator_refuses_other_block_without_proof_of_lock() {
    let mut t = follower();
    let (a, b) = (hh("A", 0, 0), hh("B", 0, 1));
    t.prop(0, a, None, true);
    t.vote(VoteKind::Prevote, 0, 1, Some(a));
    t.vote(VoteKind::Prevote, 0, 2, Some(a));
    assert_eq!(t.e.locked(), Some((0, a)));
    t.tmo(Timeout::Precommit, 0); // round 0 failed to gather precommits
    assert_eq!(t.e.round(), 1);
    // new block B in round 1: we are locked on A -> must prevote nil
    t.prop(1, b, None, true);
    assert_eq!(t.voted(VoteKind::Prevote, 1), Some(None));
    assert_eq!(t.e.locked(), Some((0, a)));
}

#[test]
fn locked_validator_prevotes_its_own_block_when_reproposed() {
    let mut t = follower();
    let a = hh("A", 0, 0);
    t.prop(0, a, None, true);
    t.vote(VoteKind::Prevote, 0, 1, Some(a));
    t.vote(VoteKind::Prevote, 0, 2, Some(a));
    t.tmo(Timeout::Precommit, 0);
    t.prop(1, a, Some(0), true); // re-proposal with POL round 0
    assert_eq!(t.voted(VoteKind::Prevote, 1), Some(Some(a)));
}

#[test]
fn unlock_needs_a_newer_proof_of_lock() {
    let mut t = follower();
    let (a, b) = (hh("A", 0, 0), hh("B", 0, 1));
    t.prop(0, a, None, true);
    t.vote(VoteKind::Prevote, 0, 1, Some(a));
    t.vote(VoteKind::Prevote, 0, 2, Some(a)); // locked (0, A)
    t.tmo(Timeout::Precommit, 0);
    // round 1: B proposed; nobody can prove B yet -> we sit in the propose step
    t.prop(1, b, Some(0), true); // claims POL at round 0 but we only saw prevotes for A there
    assert_eq!(
        t.voted(VoteKind::Prevote, 1),
        None,
        "no POL for B at round 0: must wait"
    );
    t.tmo(Timeout::Propose, 1);
    assert_eq!(t.voted(VoteKind::Prevote, 1), Some(None));
    t.tmo(Timeout::Prevote, 1);
    t.tmo(Timeout::Precommit, 1);
    assert_eq!(t.e.round(), 2);
    // 3 prevotes for B in round 1 form a proof of lock newer than our lock round 0
    t.vote(VoteKind::Prevote, 1, 1, Some(b));
    t.vote(VoteKind::Prevote, 1, 2, Some(b));
    t.vote(VoteKind::Prevote, 1, 3, Some(b));
    t.prop(2, b, Some(1), true);
    assert_eq!(
        t.voted(VoteKind::Prevote, 2),
        Some(Some(b)),
        "unlocked by newer POL"
    );
}

#[test]
fn pol_from_before_our_lock_does_not_unlock() {
    let mut t = follower();
    let (a, b) = (hh("A", 0, 0), hh("B", 0, 1));
    // round 0: prevotes for B reach quorum without us hearing the proposal
    t.vote(VoteKind::Prevote, 0, 1, Some(b));
    t.vote(VoteKind::Prevote, 0, 2, Some(b));
    t.vote(VoteKind::Prevote, 0, 3, Some(b));
    t.tmo(Timeout::Precommit, 0);
    // round 1: lock on A (quorum prevotes for A in round 1)
    t.prop(1, a, None, true);
    t.vote(VoteKind::Prevote, 1, 1, Some(a));
    t.vote(VoteKind::Prevote, 1, 2, Some(a));
    assert_eq!(t.e.locked(), Some((1, a)));
    t.tmo(Timeout::Precommit, 1);
    // round 2: B with POL round 0 (< our lock round 1): must NOT prevote B
    t.prop(2, b, Some(0), true);
    assert_eq!(t.voted(VoteKind::Prevote, 2), Some(None));
}

#[test]
fn nil_prevote_quorum_precommits_nil() {
    let mut t = follower();
    t.prop(0, hh("A", 0, 0), None, true); // we prevote A, step = Prevote
    t.vote(VoteKind::Prevote, 0, 1, None);
    t.vote(VoteKind::Prevote, 0, 2, None);
    t.vote(VoteKind::Prevote, 0, 3, None);
    assert_eq!(t.voted(VoteKind::Precommit, 0), Some(None));
    assert_eq!(t.e.locked(), None);
}

#[test]
fn decides_on_precommit_quorum_in_any_round_even_if_block_arrives_late() {
    let mut t = follower();
    let a = hh("A", 0, 3);
    for who in 1..4 {
        t.vote(VoteKind::Precommit, 3, who, Some(a));
    }
    assert_eq!(t.e.decided(), None, "block not known yet");
    let acts = t.e.add_block(a, true);
    assert_eq!(acts, vec![Action::Decide { round: 3, hash: a }]);
    assert_eq!(t.e.decided(), Some((3, a)));
}

#[test]
fn never_decides_an_invalid_block() {
    let mut t = follower();
    let a = hh("bad", 0, 0);
    t.e.add_block(a, false);
    for who in 1..4 {
        t.vote(VoteKind::Precommit, 0, who, Some(a));
    }
    assert_eq!(t.e.decided(), None);
}

#[test]
fn quorum_is_strictly_more_than_two_thirds() {
    // 3 validators of equal power: 2/3 is NOT enough (need all 3); 4: need 3
    let vals = equal(3);
    let prev = [7u8; 32];
    let (mut e, _) = Engine::after(None, 1, vals, prev);
    let a = hh("A", 0, 0);
    e.add_block(a, true);
    e.on_vote(VoteKind::Precommit, 0, addr(0), Some(a));
    e.on_vote(VoteKind::Precommit, 0, addr(1), Some(a));
    assert_eq!(e.decided(), None);
    e.on_vote(VoteKind::Precommit, 0, addr(2), Some(a));
    assert_eq!(e.decided().map(|d| d.1), Some(a));
}

#[test]
fn weighted_quorum_uses_stake_not_head_count() {
    // powers 10,10,10,60 (total 90): the big validator alone is exactly 2/3 = NOT enough;
    // big + one small is 70/90
    let vals = vec![(addr(0), 10), (addr(1), 10), (addr(2), 10), (addr(3), 60)];
    let (mut e, _) = Engine::after(None, 1, vals, [1; 32]);
    let a = hh("A", 0, 0);
    e.add_block(a, true);
    e.on_vote(VoteKind::Precommit, 0, addr(3), Some(a));
    assert_eq!(e.decided(), None);
    e.on_vote(VoteKind::Precommit, 0, addr(0), Some(a));
    assert_eq!(e.decided().map(|d| d.1), Some(a));
    // three small validators (30/90) are nowhere near a quorum
    let vals = vec![(addr(0), 10), (addr(1), 10), (addr(2), 10), (addr(3), 60)];
    let (mut e, _) = Engine::after(None, 1, vals, [1; 32]);
    e.add_block(a, true);
    for i in 0..3 {
        e.on_vote(VoteKind::Precommit, 0, addr(i), Some(a));
    }
    assert_eq!(e.decided(), None);
}

#[test]
fn conflicting_vote_is_reported_and_counts_once_per_value() {
    let mut t = follower();
    let (a, b) = (hh("A", 0, 0), hh("B", 0, 0));
    assert_eq!(t.vote(VoteKind::Prevote, 0, 1, Some(a)), VoteResult::New);
    assert_eq!(
        t.vote(VoteKind::Prevote, 0, 1, Some(a)),
        VoteResult::Duplicate
    );
    assert_eq!(
        t.vote(VoteKind::Prevote, 0, 1, Some(b)),
        VoteResult::Conflict
    );
    assert_eq!(t.vote(VoteKind::Prevote, 0, 1, None), VoteResult::Conflict);
    // an equivocator counts once per value, never twice for the same value:
    // voters for B = {1 (equivocated), 2} = 50% -> no quorum, even after repeats
    t.vote(VoteKind::Prevote, 0, 2, Some(b));
    t.vote(VoteKind::Prevote, 0, 2, Some(b));
    assert_eq!(t.e.locked(), None);
    t.prop(0, b, None, true); // our own prevote for B makes 3 distinct validators
    assert_eq!(t.e.locked(), Some((0, b)));
}

#[test]
fn votes_from_non_validators_are_rejected() {
    let mut t = follower();
    let (r, a) =
        t.e.on_vote(VoteKind::Prevote, 0, [99; 32], Some(hh("A", 0, 0)));
    assert_eq!(r, VoteResult::Rejected);
    assert!(a.is_empty());
}

#[test]
fn skip_rule_jumps_to_a_higher_round_on_one_third_plus() {
    let mut t = follower();
    t.vote(VoteKind::Prevote, 5, 1, None);
    assert_eq!(t.e.round(), 0, "25% < 1/3: stay");
    t.vote(VoteKind::Precommit, 5, 2, None);
    assert_eq!(t.e.round(), 5, "50% > 1/3: jump");
}

#[test]
fn future_vote_memory_is_bounded() {
    let mut t = follower();
    let mut accepted = 0;
    for r in 100..400u32 {
        if t.vote(VoteKind::Prevote, r, 1, None) == VoteResult::New {
            accepted += 1;
        }
    }
    assert!(accepted <= MAX_FUTURE_VOTES_PER_VALIDATOR + 1, "{accepted}");
}

#[test]
fn leader_proposes_once_per_round_and_reuses_valid_block() {
    let vals = equal(4);
    let prev = prev_with_leader(&vals, 0);
    let (mut e, a) = Engine::after(Some(addr(0)), 1, vals, prev);
    assert!(a.contains(&Action::Propose {
        round: 0,
        reuse: None
    }));
    // become locked/valid on block A in round 0
    let blk = hh("A", 0, 0);
    e.on_proposal(0, addr(0), blk, None, true);
    for w in 1..4 {
        e.on_vote(VoteKind::Prevote, 0, addr(w), Some(blk));
    }
    assert_eq!(e.valid(), Some((0, blk)));
    // advance to the next round where WE are leader again, if any, within 12 rounds
    let mut r = 0;
    let mut found = None;
    while r < 12 {
        let acts = e.on_timeout(Timeout::Precommit, r);
        r += 1;
        if let Some(Action::Propose { round, reuse }) =
            acts.iter().find(|a| matches!(a, Action::Propose { .. }))
        {
            found = Some((*round, *reuse));
            break;
        }
    }
    if let Some((round, reuse)) = found {
        assert_eq!(
            reuse,
            Some((blk, 0)),
            "must re-propose the valid block with its POL round (round {round})"
        );
    }
}

#[test]
fn restart_keeps_lock_and_signed_votes() {
    let mut t = follower();
    let (a, b) = (hh("A", 0, 0), hh("B", 0, 1));
    t.prop(0, a, None, true);
    t.vote(VoteKind::Prevote, 0, 1, Some(a));
    t.vote(VoteKind::Prevote, 0, 2, Some(a));
    assert_eq!(t.e.locked(), Some((0, a)));
    let snap = t.e.snapshot();
    let bytes = crate::codec::to_vec(&snap).unwrap();
    let snap: Snapshot = crate::codec::from_slice(&bytes).unwrap();
    // crash: everything except the snapshot is lost
    let vals = equal(4);
    let prev = {
        let mut p = [0u8; 32];
        for s in 0u32.. {
            p = sha3(&s.to_le_bytes());
            if (0..3).all(|r| pick_proposer(&vals, &p, 1, r) != addr(0)) {
                break;
            }
        }
        p
    };
    let (e, _) = Engine::restore_after(Some(addr(0)), vals, prev, snap);
    let mut t2 = T {
        e,
        me: addr(0),
        log: vec![],
    };
    assert_eq!(t2.e.locked(), Some((0, a)));
    t2.tmo(Timeout::Precommit, 0);
    t2.prop(1, b, None, true);
    assert_eq!(
        t2.voted(VoteKind::Prevote, 1),
        Some(None),
        "lock survived the restart"
    );
    // and it cannot be tricked into signing a different round-0 vote
    t2.tmo(Timeout::Propose, 0); // stale, ignored
    assert_eq!(t2.voted(VoteKind::Prevote, 0), Some(Some(a)));
}

#[test]
fn restarted_leader_does_not_propose_twice_in_a_round() {
    let vals = equal(4);
    let prev = prev_with_leader(&vals, 0);
    let (e, a) = Engine::after(Some(addr(0)), 1, vals.clone(), prev);
    assert!(
        a.iter()
            .any(|x| matches!(x, Action::Propose { round: 0, .. }))
    );
    let snap = e.snapshot();
    let (_, a2) = Engine::restore_after(Some(addr(0)), vals, prev, snap);
    assert!(!a2.iter().any(|x| matches!(x, Action::Propose { .. })));
}

/// Stopped while it waited for something to propose, a leader still has its turn, once. From the moment it is about to sign it has not.
#[test]
fn restarted_leader_that_only_waited_still_proposes() {
    let vals = equal(4);
    let prev = prev_with_leader(&vals, 0);
    let turns = |a: &[Action]| {
        (a.iter())
            .filter(|x| matches!(x, Action::Propose { .. }))
            .count()
    };
    let restore =
        |e: &Engine| Engine::restore_after(Some(addr(0)), vals.clone(), prev, e.snapshot());
    let (mut e, _) = Engine::after(Some(addr(0)), 1, vals.clone(), prev);
    e.wait_to_propose(3); // not the round we are in: means nothing
    assert_eq!(turns(&restore(&e).1), 0);
    e.wait_to_propose(0);
    assert!(e.snapshot().proposed.is_empty());
    let (mut e2, a) = restore(&e);
    assert_eq!(turns(&a), 1);
    // it has the turn now: a second stop before it says that it waits, or after it is about to sign, ends it
    assert_eq!(turns(&restore(&e2).1), 0);
    e2.wait_to_propose(0);
    assert_eq!(turns(&restore(&e2).1), 1);
    e2.about_to_propose(0);
    assert_eq!(e2.snapshot().proposed, [0]);
    assert_eq!(turns(&restore(&e2).1), 0);
    // the round passes while it waits: the turn is gone, also after a restart
    e.on_timeout(Timeout::Propose, 0);
    assert_eq!(e.step(), Step::Prevote);
    assert_eq!(turns(&restore(&e).1), 0);
    // who is not the leader gets no turn by a restart
    let (mut f, _) = Engine::after(Some(addr(1)), 1, vals.clone(), prev);
    f.wait_to_propose(0);
    let (_, a) = Engine::restore_after(Some(addr(1)), vals.clone(), prev, f.snapshot());
    assert_eq!(turns(&a), 0);
}

// ---------------- network simulation ----------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn pct(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
}

#[derive(Clone, Debug)]
enum Ev {
    Prop {
        round: u32,
        from: Address,
        hash: Hash,
        pol: Option<u32>,
    },
    Vote {
        kind: VoteKind,
        round: u32,
        v: Address,
        hash: Option<Hash>,
    },
    Tmo {
        kind: Timeout,
        round: u32,
    },
    /// a finalized block with its certificate (what node.rs sends as Msg::Commit / sync)
    Commit {
        round: u32,
        hash: Hash,
    },
    Tick,
    /// the leader's wait for transactions is over (only in the process that began it)
    Duty {
        round: u32,
        reuse: Option<(Hash, u32)>,
        life: u32,
    },
}

struct Honest {
    addr: Address,
    eng: Option<Engine>, // None while crashed
    saved: Snapshot,
    known: BTreeMap<Hash, bool>,
    props: BTreeMap<u32, (Address, Hash, Option<u32>)>,
    emitted: BTreeMap<(VoteKind, u32), Option<Hash>>,
    decided: Option<(u32, Hash)>,
    /// every proposal it ever signed; outlives crashes, unlike everything the node knows
    signed_props: BTreeMap<u32, (Hash, Option<u32>)>,
    /// how often it was started
    life: u32,
}

struct Sim {
    vals: Vec<(Address, u64)>,
    prev: Hash,
    nodes: Vec<Option<Honest>>, // None = Byzantine slot
    q: BTreeMap<(u64, u64), (usize, Ev)>,
    seq: u64,
    now: u64,
    rng: Rng,
    gst: u64,
    drop_pct: u64,
    bad: BTreeSet<Hash>,
    /// leaders wait up to so long for transactions, as on a quiet chain; no two of their blocks are the same then
    idle: u64,
    /// turns taken by a node that was restarted in the same round; crashes just before and just after a signature
    regained: u32,
    cut: u32,
}

impl Sim {
    fn new(
        vals: Vec<(Address, u64)>,
        prev: Hash,
        byz: &[usize],
        seed: u64,
        gst: u64,
        drop_pct: u64,
    ) -> Sim {
        Sim::with_idle(vals, prev, byz, seed, gst, drop_pct, 0)
    }
    fn with_idle(
        vals: Vec<(Address, u64)>,
        prev: Hash,
        byz: &[usize],
        seed: u64,
        gst: u64,
        drop_pct: u64,
        idle: u64,
    ) -> Sim {
        let mut s = Sim {
            idle,
            regained: 0,
            cut: 0,
            vals: vals.clone(),
            prev,
            nodes: vec![],
            q: BTreeMap::new(),
            seq: 0,
            now: 0,
            rng: Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1),
            gst,
            drop_pct,
            bad: BTreeSet::new(),
        };
        for i in 0..vals.len() {
            if byz.contains(&i) {
                s.nodes.push(None);
                continue;
            }
            let (e, acts) = Engine::after(Some(vals[i].0), 1, vals.clone(), prev);
            let saved = e.snapshot();
            s.nodes.push(Some(Honest {
                addr: vals[i].0,
                eng: Some(e),
                saved,
                known: BTreeMap::new(),
                props: BTreeMap::new(),
                emitted: BTreeMap::new(),
                decided: None,
                signed_props: BTreeMap::new(),
                life: 0,
            }));
            s.process(i, acts);
            s.push(i, 1500, Ev::Tick);
        }
        s
    }

    fn push(&mut self, to: usize, delay: u64, ev: Ev) {
        self.seq += 1;
        self.q.insert((self.now + delay, self.seq), (to, ev));
    }

    /// network: unreliable before GST, bounded delay after
    fn deliver(&mut self, to: usize, ev: Ev) {
        if self.now < self.gst {
            if self.rng.pct(self.drop_pct) {
                return;
            }
            let d = self.rng.below(4000);
            self.push(to, d, ev.clone());
            if self.rng.pct(10) {
                let d = self.rng.below(4000);
                self.push(to, d, ev);
            }
        } else {
            let d = 1 + self.rng.below(200);
            self.push(to, d, ev);
        }
    }
    fn bcast(&mut self, from: usize, ev: Ev) {
        for j in 0..self.nodes.len() {
            if j != from {
                self.deliver(j, ev.clone());
            }
        }
    }

    /// Carry out engine actions for honest node `i` (the adapter's job).
    fn process(&mut self, i: usize, acts: Vec<Action>) {
        let mut work: VecDeque<Action> = acts.into();
        {
            let n = self.nodes[i].as_mut().unwrap();
            if let Some(e) = &n.eng {
                n.saved = e.snapshot(); // persisted BEFORE anything is sent
            }
        }
        while let Some(a) = work.pop_front() {
            let me = self.nodes[i].as_ref().unwrap().addr;
            match a {
                Action::Propose { round, reuse } if self.idle > 0 => {
                    // as node.rs: say that it waits, and propose when the wait is over
                    let n = self.nodes[i].as_mut().unwrap();
                    let life = n.life;
                    if let Some(e) = n.eng.as_mut() {
                        e.wait_to_propose(round);
                        n.saved = e.snapshot();
                    }
                    let d = self.rng.below(self.idle);
                    self.push(i, d, Ev::Duty { round, reuse, life });
                }
                Action::Propose { round, reuse } => {
                    let (hash, pol) = match reuse {
                        Some((h, vr)) => (h, Some(vr)),
                        None if self.idle > 0 => unreachable!(),
                        None => (hh("blk", i, round), None),
                    };
                    let n = self.nodes[i].as_mut().unwrap();
                    n.known.insert(hash, true);
                    n.props.insert(round, (me, hash, pol));
                    let ev = Ev::Prop {
                        round,
                        from: me,
                        hash,
                        pol,
                    };
                    self.bcast(i, ev);
                    let valid = !self.bad.contains(&hash);
                    self.local(i, &mut work, |e| e.on_proposal(round, me, hash, pol, valid));
                }
                Action::Vote { kind, round, hash } => {
                    let n = self.nodes[i].as_mut().unwrap();
                    if let Some(prev) = n.emitted.insert((kind, round), hash) {
                        assert_eq!(
                            prev, hash,
                            "DOUBLE SIGN by honest node {i}: {kind:?} round {round}"
                        );
                    }
                    self.bcast(
                        i,
                        Ev::Vote {
                            kind,
                            round,
                            v: me,
                            hash,
                        },
                    );
                    self.local(i, &mut work, |e| e.on_vote(kind, round, me, hash).1);
                }
                Action::Schedule { kind, round } => {
                    self.push(i, timeout_ms(kind, round), Ev::Tmo { kind, round });
                }
                Action::Decide { round, hash } => {
                    let n = self.nodes[i].as_mut().unwrap();
                    if let Some(d) = n.decided {
                        assert_eq!(d.1, hash, "node {i} decided two different blocks");
                    }
                    n.decided = Some((round, hash));
                    self.bcast(i, Ev::Commit { round, hash });
                }
            }
        }
    }
    fn local(
        &mut self,
        i: usize,
        work: &mut VecDeque<Action>,
        f: impl FnOnce(&mut Engine) -> Vec<Action>,
    ) {
        let n = self.nodes[i].as_mut().unwrap();
        if let Some(e) = n.eng.as_mut() {
            let more = f(e);
            n.saved = e.snapshot();
            work.extend(more);
        }
    }

    fn dispatch(&mut self, i: usize, ev: Ev) {
        let Some(n) = self.nodes[i].as_mut() else {
            return;
        };
        let Some(e) = n.eng.as_mut() else {
            // crashed: the message is lost, but the node's periodic timer keeps being armed
            if matches!(ev, Ev::Tick) {
                self.push(i, 1500, Ev::Tick);
            }
            return;
        };
        if let Ev::Commit { round, hash } = ev {
            // certificate verified by the adapter: adopt the decision
            if let Some(d) = n.decided {
                assert_eq!(
                    d.1, hash,
                    "node {i} got a certificate for a different block"
                );
            }
            n.decided = Some((round, hash));
            return;
        }

        if let Ev::Duty { round, reuse, life } = ev {
            if life == n.life && round == e.round() && n.decided.is_none() {
                self.duty(i, round, reuse);
            }
            return;
        }

        let acts = match ev {
            Ev::Duty { .. } => unreachable!(),
            Ev::Prop {
                round,
                from,
                hash,
                pol,
            } => {
                n.props.entry(round).or_insert((from, hash, pol));
                let valid = !self.bad.contains(&hash);
                n.known.insert(hash, valid);
                e.on_proposal(round, from, hash, pol, valid)
            }
            Ev::Vote {
                kind,
                round,
                v,
                hash,
            } => {
                let (res, acts) = e.on_vote(kind, round, v, hash);
                if matches!(res, VoteResult::New | VoteResult::Conflict) {
                    // relay on first receipt, as the node adapter does
                    self.bcast(
                        i,
                        Ev::Vote {
                            kind,
                            round,
                            v,
                            hash,
                        },
                    );
                }
                acts
            }
            Ev::Tmo { kind, round } => e.on_timeout(kind, round),
            Ev::Commit { .. } => unreachable!(),
            Ev::Tick => {
                // re-gossip: our recent votes and the proposals we know (what a real node does)
                let from = e.round().saturating_sub(2);
                let votes = e.my_votes_since(from);
                let mut proof = e.proof_votes();
                proof.extend(e.votes_since(from));
                let me = n.addr;
                let decided = n.decided;
                let props: Vec<_> = n.props.iter().map(|(r, p)| (*r, *p)).collect();
                for (kind, round, hash) in votes {
                    self.bcast(
                        i,
                        Ev::Vote {
                            kind,
                            round,
                            v: me,
                            hash,
                        },
                    );
                }
                for (kind, round, v, hash) in proof {
                    self.bcast(
                        i,
                        Ev::Vote {
                            kind,
                            round,
                            v,
                            hash,
                        },
                    );
                }
                for (round, (from, hash, pol)) in props {
                    self.bcast(
                        i,
                        Ev::Prop {
                            round,
                            from,
                            hash,
                            pol,
                        },
                    );
                }
                if let Some((round, hash)) = decided {
                    self.bcast(i, Ev::Commit { round, hash });
                }
                self.push(i, 1500, Ev::Tick);
                return;
            }
        };
        self.process(i, acts);
    }

    /// The wait is over: mark, save, sign, send, in this order (node.rs, leader duty).
    fn duty(&mut self, i: usize, round: u32, reuse: Option<(Hash, u32)>) {
        self.seq += 1;
        let (hash, pol) = match reuse {
            Some((h, vr)) => (h, Some(vr)),
            None => (sha3(format!("block {i} {}", self.seq).as_bytes()), None),
        };
        let cut = self.rng.pct(5);
        let n = self.nodes[i].as_mut().unwrap();
        let e = n.eng.as_mut().unwrap();
        e.about_to_propose(round);
        n.saved = e.snapshot();
        if cut {
            n.eng = None; // killed before the signature
            self.cut += 1;
            return;
        }
        if let Some(prev) = n.signed_props.insert(round, (hash, pol)) {
            assert_eq!(
                prev,
                (hash, pol),
                "TWO PROPOSALS by honest node {i} in round {round}"
            );
        }
        self.regained += (n.life > 0 && round == 0) as u32;
        n.known.insert(hash, true);
        let me = n.addr;
        n.props.insert(round, (me, hash, pol));
        self.bcast(
            i,
            Ev::Prop {
                round,
                from: me,
                hash,
                pol,
            },
        );
        if self.rng.pct(5) {
            // killed when the proposal is out and its own vote is not on disk yet
            self.nodes[i].as_mut().unwrap().eng = None;
            self.cut += 1;
            return;
        }
        let mut work = VecDeque::new();
        self.local(i, &mut work, |e| e.on_proposal(round, me, hash, pol, true));
        self.process(i, work.into());
    }

    fn crash(&mut self, i: usize) {
        self.nodes[i].as_mut().unwrap().eng = None;
    }
    fn restart(&mut self, i: usize) {
        let vals = self.vals.clone();
        let prev = self.prev;
        let n = self.nodes[i].as_mut().unwrap();
        n.life += 1;
        let (mut e, mut acts) = Engine::restore_after(Some(n.addr), vals, prev, n.saved.clone());
        for (h, v) in n.known.clone() {
            acts.extend(e.add_block(h, v));
        }
        n.eng = Some(e);
        self.process(i, acts);
    }

    /// run until `until` ms or until every honest, currently-up node decided
    fn run(&mut self, until: u64) {
        while let Some((&(t, _), _)) = self.q.iter().next() {
            if t > until {
                break;
            }
            let key = *self.q.keys().next().unwrap();
            let (to, ev) = self.q.remove(&key).unwrap();
            self.now = t;
            self.dispatch(to, ev);
            if self.honest_all_decided() {
                break;
            }
        }
    }
    fn dump(&self) {
        eprintln!("now={} queue={}", self.now, self.q.len());
        for (i, n) in self.nodes.iter().enumerate() {
            if let Some(n) = n {
                let e = n.eng.as_ref();
                if let Some(e) = e {
                    eprintln!("   {}", e.debug());
                }
                eprintln!(
                    "node {i}: decided={:?} round={:?} step={:?} locked={:?} valid={:?} signed={:?}",
                    n.decided.map(|d| d.0),
                    e.map(|e| e.round()),
                    e.map(|e| e.step()),
                    e.and_then(|e| e.locked()).map(|l| (l.0, l.1[0])),
                    e.and_then(|e| e.valid()).map(|l| (l.0, l.1[0])),
                    n.saved
                        .signed
                        .iter()
                        .map(|(k, r, h)| (*k as u8, *r, h.map(|h| h[0])))
                        .collect::<Vec<_>>()
                );
            }
        }
    }
    fn honest_all_decided(&self) -> bool {
        self.nodes.iter().flatten().all(|n| n.decided.is_some())
    }
    fn decisions(&self) -> Vec<(u32, Hash)> {
        self.nodes
            .iter()
            .flatten()
            .filter_map(|n| n.decided)
            .collect()
    }
    fn assert_agreement(&self) {
        let d = self.decisions();
        for w in d.windows(2) {
            assert_eq!(w[0].1, w[1].1, "SAFETY VIOLATION: conflicting decisions");
        }
    }
    /// Byzantine validator `b` sends this vote only to `to`
    fn byz_vote(&mut self, b: usize, to: usize, kind: VoteKind, round: u32, hash: Option<Hash>) {
        let v = self.vals[b].0;
        self.deliver(
            to,
            Ev::Vote {
                kind,
                round,
                v,
                hash,
            },
        );
    }
    fn byz_prop(&mut self, b: usize, to: usize, round: u32, hash: Hash, pol: Option<u32>) {
        let from = self.vals[b].0;
        self.deliver(
            to,
            Ev::Prop {
                round,
                from,
                hash,
                pol,
            },
        );
    }
}

#[test]
fn sim_all_honest_decides_in_round_zero() {
    let vals = equal(4);
    let mut s = Sim::new(vals.clone(), prev_with_leader(&vals, 1), &[], 1, 0, 0);
    s.run(60_000);
    assert!(s.honest_all_decided());
    s.assert_agreement();
    assert!(s.decisions().iter().all(|d| d.0 == 0));
}

#[test]
fn sim_one_validator_offline_any_leader() {
    // each validator in turn offline, each validator in turn the round-0 leader
    for off in 0..4 {
        for lead in 0..4 {
            let vals = equal(4);
            let mut s = Sim::new(vals.clone(), prev_with_leader(&vals, lead), &[off], 7, 0, 0);
            s.run(120_000);
            assert!(
                s.honest_all_decided(),
                "offline {off}, leader {lead}: stalled"
            );
            s.assert_agreement();
        }
    }
}

#[test]
fn sim_two_of_four_offline_halts_without_conflict() {
    let vals = equal(4);
    let mut s = Sim::new(vals.clone(), prev_with_leader(&vals, 0), &[2, 3], 3, 0, 0);
    s.run(300_000);
    assert!(
        s.decisions().is_empty(),
        "no quorum: nothing may be decided"
    );
}

#[test]
fn sim_offline_validator_with_over_one_third_of_stake_halts() {
    let vals = vec![(addr(0), 40), (addr(1), 20), (addr(2), 20), (addr(3), 20)];
    let mut s = Sim::new(vals.clone(), [9; 32], &[0], 5, 0, 0);
    s.run(200_000);
    assert!(s.decisions().is_empty());
}

#[test]
fn sim_offline_validator_with_under_one_third_of_stake_continues() {
    let vals = vec![(addr(0), 30), (addr(1), 25), (addr(2), 25), (addr(3), 20)];
    let mut s = Sim::new(vals.clone(), [9; 32], &[3], 5, 0, 0);
    s.run(200_000);
    assert!(s.honest_all_decided());
    s.assert_agreement();
}

/// The exact failure of the old single-vote protocol: an equivocating leader splits the honest
/// validators 2-2 between blocks A and B. The old design could never recover; this one must.
#[test]
fn sim_equivocating_leader_split_vote_recovers() {
    for seed in 0..20 {
        let vals = equal(4);
        let prev = prev_with_leader(&vals, 0);
        let mut s = Sim::new(vals.clone(), prev, &[0], seed, 0, 0);
        let (a, b) = (hh("A", 0, 0), hh("B", 0, 0));
        // Byzantine leader 0: A to nodes 1,2 and B to node 3; plus matching votes for both
        for to in [1usize, 2] {
            s.byz_prop(0, to, 0, a, None);
        }
        s.byz_prop(0, 3, 0, b, None);
        for to in 1..4 {
            for (kind, h) in [
                (VoteKind::Prevote, a),
                (VoteKind::Prevote, b),
                (VoteKind::Precommit, a),
                (VoteKind::Precommit, b),
            ] {
                s.byz_vote(0, to, kind, 0, Some(h));
            }
        }
        s.run(300_000);
        assert!(
            s.honest_all_decided(),
            "seed {seed}: stalled after equivocation"
        );
        s.assert_agreement();
    }
}

/// Safety attack: Byzantine leader + 1 Byzantine voter try to make two honest groups decide
/// different blocks (n=7, f=2 < 7/3). Must never produce conflicting decisions.
#[test]
fn sim_byzantine_cannot_force_conflicting_decisions() {
    for seed in 0..40 {
        let vals = equal(7);
        let prev = prev_with_leader(&vals, 0);
        let mut s = Sim::new(vals.clone(), prev, &[0, 1], seed, 6000, 30);
        let (a, b) = (hh("A", 0, 0), hh("B", 0, 0));
        for to in 2..7 {
            let (blk, _) = if to % 2 == 0 { (a, 0) } else { (b, 0) };
            s.byz_prop(0, to, 0, blk, None);
            for byz in [0usize, 1] {
                // vote for whichever block this node was shown, for both kinds, and also the other one
                for h in [a, b] {
                    for kind in [VoteKind::Prevote, VoteKind::Precommit] {
                        let _ = blk;
                        s.byz_vote(byz, to, kind, 0, Some(h));
                    }
                }
            }
        }
        s.run(400_000);
        s.assert_agreement();
        if !s.honest_all_decided() {
            s.dump();
        }
        assert!(s.honest_all_decided(), "seed {seed}: no liveness after GST");
    }
}

#[test]
fn sim_invalid_proposal_is_never_decided_and_chain_moves_on() {
    let vals = equal(4);
    let prev = prev_with_leader(&vals, 2);
    let mut s = Sim::new(vals.clone(), prev, &[], 11, 0, 0);
    s.bad.insert(hh("blk", 2, 0)); // leader 2's round-0 block is invalid
    s.run(200_000);
    assert!(s.honest_all_decided());
    s.assert_agreement();
    let bad = hh("blk", 2, 0);
    assert!(s.decisions().iter().all(|d| d.1 != bad && d.0 >= 1));
}

#[test]
fn sim_crash_and_restart_keeps_agreement() {
    for seed in 0..30 {
        let vals = equal(4);
        let prev = prev_with_leader(&vals, (seed % 4) as usize);
        let mut s = Sim::new(vals.clone(), prev, &[], seed, 0, 0);
        // run a little, crash two nodes at awkward moments, restart them later
        let a = (seed % 4) as usize;
        let b = ((seed + 1) % 4) as usize;
        s.run(300 + seed * 37);
        if !s.honest_all_decided() {
            s.crash(a);
            s.crash(b);
            let until = s.now + 5000;
            s.run(until);
            s.restart(a);
            s.restart(b);
        }
        s.run(300_000);
        assert!(s.honest_all_decided(), "seed {seed}");
        s.assert_agreement();
    }
}

#[test]
fn sim_all_nodes_crash_and_restart_mid_round_preserve_locks() {
    for seed in 0..40 {
        let vals = equal(4);
        let prev = prev_with_leader(&vals, 0);
        let mut s = Sim::new(vals.clone(), prev, &[], seed, 0, 0);
        s.run(150 + seed * 13);
        if s.honest_all_decided() {
            continue;
        }
        for i in 0..4 {
            s.crash(i);
        }
        let until = s.now + 2000;
        s.run(until);
        for i in 0..4 {
            s.restart(i);
        }
        s.run(300_000);
        assert!(s.honest_all_decided(), "seed {seed}");
        s.assert_agreement();
    }
}

/// Randomised adversarial network + Byzantine noise, many seeds, weighted and equal stake.
#[test]
fn sim_fuzz_safety_always_liveness_after_gst() {
    let seeds: u64 = std::env::var("QCHAIN_FUZZ_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    for seed in 1..=seeds {
        let mut rng = Rng(seed * 7919 + 13);
        let n = 4 + (rng.below(4) as usize); // 4..7
        let weighted = rng.pct(40);
        let vals: Vec<(Address, u64)> = (0..n)
            .map(|i| (addr(i), if weighted { 10 + rng.below(90) } else { 100 }))
            .collect();
        let total: u64 = vals.iter().map(|v| v.1).sum();
        // choose Byzantine/offline validators with total power < 1/3
        let mut byz = vec![];
        let mut bp = 0;
        for (i, v) in vals.iter().enumerate().take(n) {
            if rng.pct(35) && (bp + v.1) * 3 < total {
                byz.push(i);
                bp += v.1;
            }
        }
        let prev = sha3(&seed.to_le_bytes());
        let mut s = Sim::new(vals.clone(), prev, &byz, seed, 8000, 30 + rng.below(30));
        // random Byzantine noise before and after GST
        let blocks = [hh("A", 0, 0), hh("B", 0, 0), hh("C", 0, 0)];
        for _ in 0..200 {
            if byz.is_empty() {
                break;
            }
            let b = byz[rng.below(byz.len() as u64) as usize];
            let to = rng.below(n as u64) as usize;
            if s.nodes[to].is_none() {
                continue;
            }
            let round = rng.below(6) as u32;
            let hash = if rng.pct(25) {
                None
            } else {
                Some(blocks[rng.below(3) as usize])
            };
            let kind = if rng.pct(50) {
                VoteKind::Prevote
            } else {
                VoteKind::Precommit
            };
            s.byz_vote(b, to, kind, round, hash);
            if rng.pct(30) {
                let pol = if rng.pct(50) && round > 0 {
                    Some(rng.below(round as u64) as u32)
                } else {
                    None
                };
                s.byz_prop(b, to, round, blocks[rng.below(3) as usize], pol);
            }
        }
        // random crash/restart of one honest node
        let honest: Vec<usize> = (0..n).filter(|i| !byz.contains(i)).collect();
        let victim = honest[rng.below(honest.len() as u64) as usize];
        let t1 = 500 + rng.below(6000);
        s.run(t1);
        let crashed = !s.honest_all_decided();
        if crashed {
            s.crash(victim);
            let until = s.now + rng.below(5000);
            s.run(until);
            s.restart(victim);
        }
        s.run(600_000);
        s.assert_agreement();
        if !s.honest_all_decided() {
            s.dump();
        }
        assert!(
            s.honest_all_decided(),
            "seed {seed} n={n} byz={byz:?} weighted={weighted}: no liveness after GST"
        );
    }
}

/// A quiet chain: leaders wait for transactions, and nodes are killed and started again and again while they do, and while they propose.
/// No honest node ever signs two proposals for a round, they agree, and they get done.
#[test]
fn sim_leaders_restarted_while_they_wait() {
    let (mut regained, mut cut) = (0, 0);
    for seed in 0..3_000u64 {
        let mut rng = Rng(seed.wrapping_mul(0xD134_2543_DE82_EF95) | 1);
        let n = [1, 4, 4, 7][rng.below(4) as usize];
        let prev = sha3(&seed.to_le_bytes());
        let mut s = Sim::with_idle(equal(n), prev, &[], seed, rng.below(8_000), 20, 6_000);
        for _ in 0..rng.below(12) {
            if s.honest_all_decided() {
                break;
            }
            let until = s.now + rng.below(1_500);
            s.run(until);
            let i = rng.below(n as u64) as usize;
            if s.nodes[i].as_ref().unwrap().eng.is_some() {
                s.crash(i);
            } else {
                s.restart(i);
            }
        }
        // the ones that are down come back, also those killed just before a signature
        for _ in 0..200 {
            if s.honest_all_decided() {
                break;
            }
            for i in 0..n {
                if s.nodes[i].as_ref().unwrap().eng.is_none() {
                    s.restart(i);
                }
            }
            let until = s.now + 20_000;
            s.run(until);
        }
        s.assert_agreement();
        assert!(s.honest_all_decided(), "seed {seed} n={n}: no liveness");
        regained += s.regained;
        cut += s.cut;
    }
    println!("{regained} turns taken after a restart in round 0, {cut} kills around the signature");
    assert!(regained > 200 && cut > 100);
}

/// Leader rotation: within a height, any n consecutive rounds have n different leaders (so f
/// offline validators waste at most f rounds in a row), and round 0 stays stake-weighted.
#[test]
fn leader_rotation_is_round_robin_and_round0_weighted() {
    let vals: Vec<(Address, u64)> = vec![
        (addr(0), 100),
        (addr(1), 100),
        (addr(2), 100),
        (addr(3), 700),
    ];
    let mut round0 = [0usize; 4];
    for s in 0u32..4000 {
        let prev = sha3(&s.to_le_bytes());
        for start in [0u32, 5, 97] {
            let leaders: std::collections::BTreeSet<Address> = (start..start + 4)
                .map(|r| pick_proposer(&vals, &prev, 7, r))
                .collect();
            assert_eq!(leaders.len(), 4, "4 consecutive rounds must have 4 leaders");
        }
        let l = pick_proposer(&vals, &prev, 7, 0);
        round0[vals.iter().position(|(a, _)| *a == l).unwrap()] += 1;
    }
    // validator 3 holds 70% of stake: expect ~2800 of 4000 round-0 slots
    assert!((2600..3000).contains(&round0[3]), "{round0:?}");
    for c in &round0[..3] {
        assert!((300..500).contains(c), "{round0:?}");
    }
}
