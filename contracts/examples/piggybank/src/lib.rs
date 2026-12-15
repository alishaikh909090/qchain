//! Piggy bank: a contract that holds real qchain coins. Send coins with `deposit`, take your own
//! back with `withdraw`. Shows coins sent with a call (`value`) and paid out by a contract
//! (`transfer`).
#![no_std]
qchain_sdk::setup!();
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{Address, Reader, caller, emit, get_u64, require, ret, set_u64, transfer, value};

fn key(a: &Address) -> Vec<u8> {
    let mut k = b"d:".to_vec();
    k.extend_from_slice(a);
    k
}

fn event(topic: &[u8], who: &Address, amount: u64) {
    let mut d = who.to_vec();
    d.extend_from_slice(&amount.to_le_bytes());
    emit(topic, &d);
}

/// Send coins with this call (`--amount`); they are kept for you.
#[unsafe(no_mangle)]
pub extern "C" fn deposit() {
    let v = value();
    require(v > 0, "send coins with the call");
    let me = caller();
    set_u64(&key(&me), get_u64(&key(&me)) + v);
    event(b"Deposit", &me, v);
}

/// Input: amount (u64 LE). Pays that many of your coins back to you.
#[unsafe(no_mangle)]
pub extern "C" fn withdraw() {
    let mut r = Reader::new();
    let amount = r.u64();
    r.done();
    let me = caller();
    let have = get_u64(&key(&me));
    require(
        amount > 0 && amount <= have,
        "you have fewer coins deposited",
    );
    set_u64(&key(&me), have - amount);
    require(transfer(&me, amount), "contract balance too low");
    event(b"Withdraw", &me, amount);
}

/// Input: an address. Returns its deposit (u64 LE).
#[unsafe(no_mangle)]
pub extern "C" fn deposit_of() {
    let mut r = Reader::new();
    let a = r.address();
    r.done();
    ret(&get_u64(&key(&a)).to_le_bytes());
}
