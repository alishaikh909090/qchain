//! Multisig: a wallet that several people own together. It pays coins, sends tokens or calls contracts only when enough of its
//! owners have agreed, for example 2 of 3. One stolen or lost key is then not the end.
//!
//! Deploy input: how many must agree (u64), then the owners (32 bytes each, 1 to 16):
//!   --arg u64:2 --arg addr:alice --arg addr:bob --arg addr:carol
//! Deploy it WITHOUT --admin: an admin could replace the code and take everything.
//!
//! Coins reach it like any address, with an ordinary payment. An owner proposes, others approve, any owner executes.
//! `approve` names the digest of what is approved: a node that shows an owner something else than what the chain has gets
//! no approval for it. When the owners change, every open proposal is void.
#![no_std]
qchain_sdk::setup!();
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{
    Address, CallError, Reader, abort, call, caller, emit, get, get_u64, remove, require, ret,
    self_address, set, set_u64, sha3, transfer, value,
};

const MAX_OWNERS: usize = 16;
/// Longest input a proposed call may carry.
const MAX_INPUT: usize = 4096;
const PAY: u8 = 0;
const CALL: u8 = 1;
const OWNERS: u8 = 2;

/// Storage: `need`, `owners` (32 bytes each), `set` (how often the owners changed), `next` (id of the next proposal), and
/// `p:<id>`: set (8) ‖ approvals, one bit for each owner (4) ‖ proposer's number (1) ‖ kind (1) ‖ what (rest).
const HEAD: usize = 14;

fn key(id: u64) -> [u8; 10] {
    let mut k = *b"p:        ";
    k[2..].copy_from_slice(&id.to_be_bytes());
    k
}
fn owners() -> Vec<u8> {
    get(b"owners").unwrap_or_default()
}
/// The caller's number among the owners.
fn me(owners: &[u8]) -> usize {
    require(value() == 0, "send coins with an ordinary payment");
    let a = caller();
    match owners.chunks_exact(32).position(|o| *o == a) {
        Some(i) => i,
        None => abort("only an owner can do this"),
    }
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    match b.get(at..at + 8) {
        Some(x) => u64::from_le_bytes(x.try_into().unwrap()),
        None => abort("input too short"),
    }
}
fn address_at(b: &[u8], at: usize) -> Address {
    match b.get(at..at + 32) {
        Some(x) => x.try_into().unwrap(),
        None => abort("input too short"),
    }
}
fn say(topic: &[u8], id: u64, more: &[u8]) {
    let mut d = id.to_le_bytes().to_vec();
    d.extend_from_slice(more);
    emit(topic, &d);
}

/// `what` for new owners: how many must agree (u64), then their addresses. Refuses a set that could never act or that is not
/// what it looks like.
fn check_owners(what: &[u8]) {
    let need = u64_at(what, 0);
    let list = &what[8..];
    require(list.len() % 32 == 0, "an address has 32 bytes");
    let n = list.len() / 32;
    require((1..=MAX_OWNERS).contains(&n), "give 1 to 16 owners");
    require(
        need >= 1 && need <= n as u64,
        "the number that must agree does not fit the owners",
    );
    let itself = self_address();
    for (i, a) in list.chunks_exact(32).enumerate() {
        require(*a != [0; 32], "the zero address cannot be an owner");
        require(*a != itself, "the wallet cannot own itself");
        require(
            !list[..i * 32].chunks_exact(32).any(|b| a == b),
            "an owner is named twice",
        );
    }
}
fn put_owners(what: &[u8]) {
    set(b"need", &what[..8]);
    set(b"owners", &what[8..]);
    emit(b"Owners", what);
}

/// What the approvals are for: this wallet, this proposal, these owners, and exactly this.
fn digest(id: u64, p: &[u8]) -> [u8; 32] {
    let mut m = b"qchain/multisig/v1".to_vec();
    m.extend_from_slice(&self_address());
    m.extend_from_slice(&id.to_le_bytes());
    m.extend_from_slice(&p[..8]); // the set of owners
    m.extend_from_slice(&p[HEAD - 1..]); // kind and what
    sha3(&m)
}
fn load(id: u64) -> Vec<u8> {
    let Some(p) = get(&key(id)) else {
        abort("no such open proposal")
    };
    require(
        u64_at(&p, 0) == get_u64(b"set"),
        "the owners changed since: this proposal is void",
    );
    p
}
fn votes(p: &[u8]) -> u32 {
    u32::from_le_bytes(p[8..12].try_into().unwrap())
}

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    require(value() == 0, "send coins with an ordinary payment");
    let what = qchain_sdk::input();
    check_owners(&what);
    put_owners(&what);
}

/// A new proposal, approved by who makes it. Returns its id (u64).
fn propose(kind: u8, what: &[u8]) {
    let i = me(&owners());
    let id = get_u64(b"next");
    set_u64(b"next", id + 1);
    let mut p = get_u64(b"set").to_le_bytes().to_vec();
    p.extend_from_slice(&(1u32 << i).to_le_bytes());
    p.push(i as u8);
    p.push(kind);
    p.extend_from_slice(what);
    set(&key(id), &p);
    let mut d = digest(id, &p).to_vec();
    d.extend_from_slice(&caller());
    say(b"Proposed", id, &d);
    ret(&id.to_le_bytes());
}

/// Input: receiver (32 bytes), amount (u64). Pay coins.
#[unsafe(no_mangle)]
pub extern "C" fn propose_pay() {
    let mut r = Reader::new();
    let (to, amount) = (r.address(), r.u64());
    r.done();
    require(amount > 0, "amount must be above zero");
    require(to != [0; 32], "nobody has the zero address");
    require(to != self_address(), "the wallet cannot pay itself");
    propose(PAY, &qchain_sdk::input());
}

/// Input: contract (32 bytes), coins to send along (u64), length of the method's name (u64), the name, the input for it.
/// Tokens are sent this way: method `transfer`, input receiver and amount.
#[unsafe(no_mangle)]
pub extern "C" fn propose_call() {
    let what = qchain_sdk::input();
    let n = u64_at(&what, 40);
    require(
        n >= 1 && n <= 64 && what.len() >= 48 + n as usize,
        "give the length of the method's name, then the name",
    );
    let name = core::str::from_utf8(&what[48..48 + n as usize]);
    require(name.is_ok(), "the method's name must be text");
    require(what.len() <= 48 + 64 + MAX_INPUT, "input too long");
    require(
        address_at(&what, 0) != self_address(),
        "the wallet cannot call itself",
    );
    propose(CALL, &what);
}

/// Input: how many must agree (u64), then all owners from then on (32 bytes each).
#[unsafe(no_mangle)]
pub extern "C" fn propose_owners() {
    let what = qchain_sdk::input();
    check_owners(&what);
    propose(OWNERS, &what);
}

/// Input: id (u64), digest (32 bytes) of the proposal you saw.
#[unsafe(no_mangle)]
pub extern "C" fn approve() {
    let mut r = Reader::new();
    let (id, seen) = (r.u64(), r.address());
    r.done();
    let i = me(&owners());
    let mut p = load(id);
    require(
        digest(id, &p) == seen,
        "this is not the proposal you were shown",
    );
    let v = votes(&p);
    require(v & 1 << i == 0, "you have already approved it");
    p[8..12].copy_from_slice(&(v | 1 << i).to_le_bytes());
    set(&key(id), &p);
    say(b"Approved", id, &caller());
}

/// Input: id (u64). Takes your approval back, as long as it is not executed.
#[unsafe(no_mangle)]
pub extern "C" fn revoke() {
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    let i = me(&owners());
    let mut p = load(id);
    let v = votes(&p);
    require(v & 1 << i != 0, "you have not approved it");
    let left = v & !(1 << i);
    if left == 0 {
        remove(&key(id)); // nobody wants it any more
    } else {
        p[8..12].copy_from_slice(&left.to_le_bytes());
        set(&key(id), &p);
    }
    say(b"Revoked", id, &caller());
}

/// Input: id (u64). Does what was proposed, once, if enough owners approve. If it cannot be done, everything stays as it was.
#[unsafe(no_mangle)]
pub extern "C" fn execute() {
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    me(&owners());
    let p = load(id);
    require(
        votes(&p).count_ones() as u64 >= get_u64(b"need"),
        "not enough owners have approved it",
    );
    remove(&key(id)); // first: it can never run twice
    let what = &p[HEAD..];
    match p[HEAD - 1] {
        PAY => require(
            transfer(&address_at(what, 0), u64_at(what, 32)),
            "the wallet has fewer coins",
        ),
        CALL => {
            let n = 48 + u64_at(what, 40) as usize;
            let name = core::str::from_utf8(&what[48..n]).unwrap();
            match call(&address_at(what, 0), name, &what[n..], u64_at(what, 32), 0) {
                Ok(answer) => ret(&answer),
                Err(CallError::NoCoins) => abort("the wallet has fewer coins"),
                Err(CallError::NoContract) => abort("no contract at that address"),
                Err(_) => abort("the called contract refused"),
            }
        }
        _ => {
            check_owners(what);
            set_u64(b"set", get_u64(b"set") + 1);
            put_owners(what);
        }
    }
    say(b"Executed", id, &caller());
}

/// Returns how many must agree (u64), then the owners (32 bytes each).
#[unsafe(no_mangle)]
pub extern "C" fn owners_of() {
    let mut v = get(b"need").unwrap_or_default();
    v.extend_from_slice(&owners());
    ret(&v);
}

/// Input: an id (u64), or `u64::MAX` for the newest. Returns the id the next proposal will get (u64), then the ids below the one given that are
/// open and not void, newest first. It looks at 200 ids at a time.
#[unsafe(no_mangle)]
pub extern "C" fn open() {
    let mut r = Reader::new();
    let below = r.u64();
    r.done();
    let (next, now) = (get_u64(b"next"), get_u64(b"set"));
    let top = below.min(next);
    let mut v = next.to_le_bytes().to_vec();
    for id in (top.saturating_sub(200)..top).rev() {
        if get(&key(id)).is_some_and(|p| u64_at(&p, 0) == now) {
            v.extend_from_slice(&id.to_le_bytes());
        }
    }
    ret(&v);
}

/// Input: id (u64). Returns digest (32), who proposed it (32), approvals as bits in the order of the owners (u64), how often the owners
/// had changed (u64), kind (u64: 0 pay, 1 call, 2 new owners), and what was proposed. The digest is the SHA3-256 of
/// "qchain/multisig/v1", this contract's address, the id, how often the owners had changed, one byte for the kind, and what was
/// proposed: who does not trust the node computes it from the rest.
#[unsafe(no_mangle)]
pub extern "C" fn proposal() {
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    let p = load(id);
    let mut v = digest(id, &p).to_vec();
    v.extend_from_slice(&address_at(&owners(), p[12] as usize * 32));
    v.extend_from_slice(&(votes(&p) as u64).to_le_bytes());
    v.extend_from_slice(&p[..8]);
    v.extend_from_slice(&(p[HEAD - 1] as u64).to_le_bytes());
    v.extend_from_slice(&p[HEAD..]);
    ret(&v);
}
