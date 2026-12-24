//! Escrow: a buyer pays into the contract, a seller delivers, and somebody both of them trust decides if they do not agree.
//! One contract serves everybody; each deal is on its own. Nobody has a right over deals that are not theirs, and no deal can be stuck:
//! there is always one of the two who can end it after some time.
//!
//!   the buyer opens a deal .... until the seller accepts it, the buyer can `cancel` it
//!   the seller accepts it ..... from now on the buyer cannot simply take the money back
//!   the buyer is satisfied .... `release`: all goes to the seller
//!   the seller gives up ....... `refund`: all goes back to the buyer (also instead of accepting)
//!   the buyer says nothing .... from block `deadline` on the seller can `claim` all of it
//!   the buyer objects ......... `dispute`, before `deadline`: the arbiter can `decide` who gets how much
//!   the arbiter says nothing .. after `judge` blocks the buyer can `claim` all of it back
//!
//! Before accepting, the seller must look at who the arbiter is: nothing stops a buyer from naming a friend, or an address of their own.
//!
//! Time is counted in BLOCKS (docs/ROADMAP.md, protocol 4). A quiet chain makes a block every 30 seconds, a busy one every second, and
//! anybody can make it busy. So count a block as one second when choosing a deadline: it may take longer, never much less.
//!
//! Do not send coins here with an ordinary payment: only `open` writes down whose they are.
#![no_std]
qchain_sdk::setup!();
qchain_sdk::about!("../about.txt");
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{
    Address, Reader, abort, caller, emit, get, get_u64, height, remove, require, ret, self_address,
    set, set_u64, sha3, value,
};
use qchain_token::keep::{COINS, only_number, pay, take};

/// The longest `deadline` (from now) and `judge`: more than 10 years on the busiest chain. A slip of the finger does not lock for ever.
const FURTHEST: u64 = 400_000_000;
const OFFERED: u64 = 0;
const ACCEPTED: u64 = 1;
const DISPUTED: u64 = 2;

/// `d:<id>`, 200 bytes. The first 184 never change: they are what the seller agrees to.
struct Deal {
    /// zeros: coins
    what: Address,
    buyer: Address,
    seller: Address,
    arbiter: Address,
    /// SHA3-256 of the agreement, a text the three of them have; the contract does not look at it
    terms: [u8; 32],
    amount: u64,
    deadline: u64,
    /// how many blocks the arbiter has after a dispute
    judge: u64,
    state: u64,
    /// if disputed: from this block on the arbiter is too late
    until: u64,
}
const LEN: usize = 5 * 32 + 5 * 8;
const FIXED: usize = LEN - 16;

fn key(id: u64) -> [u8; 10] {
    let mut k = *b"d:        ";
    k[2..].copy_from_slice(&id.to_be_bytes());
    k
}
/// `n:<who>`: how many deals somebody is part of; `o:<who><number>`: their ids.
fn of(prefix: u8, who: &Address, n: Option<u64>) -> Vec<u8> {
    let mut k = [prefix, b':'].to_vec();
    k.extend_from_slice(who);
    if let Some(n) = n {
        k.extend_from_slice(&n.to_be_bytes());
    }
    k
}

impl Deal {
    fn load(id: u64) -> Deal {
        let Some(v) = get(&key(id)) else {
            abort("no such deal, or it is over")
        };
        let a = |i: usize| -> Address { v[i * 32..i * 32 + 32].try_into().unwrap() };
        let n = |i: usize| u64::from_le_bytes(v[160 + i * 8..168 + i * 8].try_into().unwrap());
        Deal {
            what: a(0),
            buyer: a(1),
            seller: a(2),
            arbiter: a(3),
            terms: a(4),
            amount: n(0),
            deadline: n(1),
            judge: n(2),
            state: n(3),
            until: n(4),
        }
    }
    fn bytes(&self) -> Vec<u8> {
        let mut v = [self.what, self.buyer, self.seller, self.arbiter, self.terms].concat();
        for n in [
            self.amount,
            self.deadline,
            self.judge,
            self.state,
            self.until,
        ] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        v
    }
    /// What the seller agrees to: this deal of this contract, all of it.
    fn digest(&self, id: u64) -> [u8; 32] {
        let mut m = b"qchain/escrow/v1".to_vec();
        m.extend_from_slice(&self_address());
        m.extend_from_slice(&id.to_le_bytes());
        m.extend_from_slice(&self.bytes()[..FIXED]);
        sha3(&m)
    }
    /// The end of every deal: it is forgotten first, then both are paid.
    fn close(self, id: u64, to_seller: u64) {
        let Some(back) = self.amount.checked_sub(to_seller) else {
            abort("more than there is in the deal")
        };
        remove(&key(id));
        pay(&self.what, &self.seller, to_seller);
        pay(&self.what, &self.buyer, back);
        let mut d = id.to_le_bytes().to_vec();
        d.extend_from_slice(&to_seller.to_le_bytes());
        d.extend_from_slice(&back.to_le_bytes());
        emit(b"Closed", &d);
        ret(&d[8..]);
    }
}

/// Input: what (a token's address, or zeros for coins), amount (u64), seller, arbiter, terms (32 bytes each), deadline (a block, u64),
/// judge (blocks, u64). Coins come with the call; at a token, first `approve` this contract. Returns the id (u64).
#[unsafe(no_mangle)]
pub extern "C" fn open() {
    let mut r = Reader::new();
    let (what, amount) = (r.address(), r.u64());
    let (seller, arbiter, terms) = (r.address(), r.address(), r.address());
    let (deadline, judge) = (r.u64(), r.u64());
    r.done();
    let (buyer, me, now) = (caller(), self_address(), height());
    require(amount > 0, "amount must be above zero");
    for a in [&seller, &arbiter] {
        require(*a != COINS, "nobody has the zero address");
        require(*a != me, "the escrow cannot take part in a deal");
        require(*a != what, "a token cannot take part in its own deal");
    }
    require(
        seller != buyer && arbiter != buyer && arbiter != seller,
        "buyer, seller and arbiter must be three different ones",
    );
    require(deadline > now, "the deadline is in the past");
    require(deadline - now <= FURTHEST, "the deadline is too far away");
    require(judge > 0, "the arbiter needs some time");
    require(judge <= FURTHEST, "too much time for the arbiter");
    let d = Deal {
        what,
        buyer,
        seller,
        arbiter,
        terms,
        amount,
        deadline,
        judge,
        state: OFFERED,
        until: 0,
    };
    let id = get_u64(b"next");
    set_u64(b"next", id + 1);
    set(&key(id), &d.bytes());
    for who in [&buyer, &seller, &arbiter] {
        let n = get_u64(&of(b'n', who, None));
        set_u64(&of(b'n', who, None), n + 1);
        set_u64(&of(b'o', who, Some(n)), id);
    }
    take(&what, amount);
    let mut e = id.to_le_bytes().to_vec();
    e.extend_from_slice(&buyer);
    e.extend_from_slice(&seller);
    e.extend_from_slice(&arbiter);
    emit(b"Opened", &e);
    ret(&id.to_le_bytes());
}

/// Input: id (u64), digest (32 bytes, from `deal`). The seller agrees to exactly this deal.
#[unsafe(no_mangle)]
pub extern "C" fn accept() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let (id, digest) = (r.u64(), r.address());
    r.done();
    let mut d = Deal::load(id);
    require(caller() == d.seller, "only the seller can do this");
    require(d.state == OFFERED, "it is accepted already");
    require(height() < d.deadline, "the deadline is over");
    // an answer from a dishonest node must not get an agreement to something else
    require(
        d.digest(id) == digest,
        "this is not the deal you were shown",
    );
    d.state = ACCEPTED;
    set(&key(id), &d.bytes());
    emit(b"Accepted", &id.to_le_bytes());
}

/// Input: id (u64). The buyer takes everything back, as long as the seller has not accepted.
#[unsafe(no_mangle)]
pub extern "C" fn cancel() {
    let id = only_number();
    let d = Deal::load(id);
    require(caller() == d.buyer, "only the buyer can do this");
    require(d.state == OFFERED, "the seller has accepted it");
    d.close(id, 0);
}

/// Input: id (u64). The buyer is satisfied: all of it goes to the seller. Also during a dispute.
#[unsafe(no_mangle)]
pub extern "C" fn release() {
    let id = only_number();
    let d = Deal::load(id);
    require(caller() == d.buyer, "only the buyer can do this");
    require(d.state != OFFERED, "the seller has not accepted it");
    let all = d.amount;
    d.close(id, all);
}

/// Input: id (u64). The seller gives all of it back, at any time.
#[unsafe(no_mangle)]
pub extern "C" fn refund() {
    let id = only_number();
    let d = Deal::load(id);
    require(caller() == d.seller, "only the seller can do this");
    d.close(id, 0);
}

/// Input: id (u64). The buyer objects, before the deadline. Then only the arbiter, or the two of them giving in, end the deal.
#[unsafe(no_mangle)]
pub extern "C" fn dispute() {
    let id = only_number();
    let mut d = Deal::load(id);
    require(caller() == d.buyer, "only the buyer can do this");
    require(d.state != OFFERED, "the seller has not accepted it");
    require(d.state != DISPUTED, "it is disputed already");
    require(height() < d.deadline, "the deadline is over");
    d.state = DISPUTED;
    d.until = height() + d.judge;
    set(&key(id), &d.bytes());
    let mut e = id.to_le_bytes().to_vec();
    e.extend_from_slice(&d.until.to_le_bytes());
    emit(b"Disputed", &e);
}

/// Input: id (u64), how much the seller gets (u64); the buyer gets the rest. Only the arbiter, only during a dispute.
#[unsafe(no_mangle)]
pub extern "C" fn decide() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let (id, to_seller) = (r.u64(), r.u64());
    r.done();
    let d = Deal::load(id);
    require(caller() == d.arbiter, "only the arbiter can do this");
    require(d.state == DISPUTED, "nobody has asked the arbiter");
    require(height() < d.until, "the time for a decision is over");
    d.close(id, to_seller);
}

/// Input: id (u64). For who was kept waiting: the seller, if the buyer said nothing until the deadline; the buyer, if the arbiter said
/// nothing in time.
#[unsafe(no_mangle)]
pub extern "C" fn claim() {
    let id = only_number();
    let d = Deal::load(id);
    require(d.state != OFFERED, "the seller has not accepted it");
    if d.state == DISPUTED {
        require(caller() == d.buyer, "only the buyer can do this");
        require(height() >= d.until, "the arbiter still has time");
        d.close(id, 0);
    } else {
        require(caller() == d.seller, "only the seller can do this");
        require(height() >= d.deadline, "the buyer still has time");
        let all = d.amount;
        d.close(id, all);
    }
}

/// Input: id (u64). Returns the digest for `accept` (32 bytes), then: what (zeros: coins), buyer, seller, arbiter, terms (32 bytes each),
/// amount, deadline, judge, state (0 offered, 1 accepted, 2 disputed), until (u64 each).
#[unsafe(no_mangle)]
pub extern "C" fn deal() {
    let id = only_number();
    let d = Deal::load(id);
    let mut v = d.digest(id).to_vec();
    v.extend_from_slice(&d.bytes());
    ret(&v);
}

/// Input: address, number of the first one (u64). Returns how many deals it was ever part of (u64), then up to 32 ids.
#[unsafe(no_mangle)]
pub extern "C" fn deals_of() {
    let mut r = Reader::new();
    let (who, first) = (r.address(), r.u64());
    r.done();
    let n = get_u64(&of(b'n', &who, None));
    let mut v = n.to_le_bytes().to_vec();
    for i in first..n.min(first.saturating_add(32)) {
        v.extend_from_slice(&get_u64(&of(b'o', &who, Some(i))).to_le_bytes());
    }
    ret(&v);
}
