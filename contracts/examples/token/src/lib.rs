//! Token: a fungible token with a fixed supply, all of it given to the deployer.
//!
//! Deploy input: supply (u64 LE) followed by the token's name (UTF-8).
//! Amounts are u64 little-endian; addresses are 32 bytes.
#![no_std]
qchain_sdk::setup!();
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{Address, Reader, abort, caller, emit, get, get_u64, require, ret, set, set_u64};

fn key(a: &Address) -> Vec<u8> {
    let mut k = b"b:".to_vec();
    k.extend_from_slice(a);
    k
}

fn transfer_event(from: &Address, to: &Address, amount: u64) {
    let mut d = Vec::with_capacity(72);
    d.extend_from_slice(from);
    d.extend_from_slice(to);
    d.extend_from_slice(&amount.to_le_bytes());
    emit(b"Transfer", &d);
}

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    let mut r = Reader::new();
    let supply = r.u64();
    let name = r.rest().to_vec();
    require(
        !name.is_empty() && name.len() <= 32,
        "name must be 1-32 bytes",
    );
    require(core::str::from_utf8(&name).is_ok(), "name must be UTF-8");
    let me = caller();
    set(b"name", &name);
    set_u64(b"supply", supply);
    set_u64(&key(&me), supply);
    transfer_event(&[0; 32], &me, supply);
}

/// Input: recipient (32 bytes) and amount (u64 LE). Moves the caller's tokens.
#[unsafe(no_mangle)]
pub extern "C" fn transfer() {
    let mut r = Reader::new();
    let to = r.address();
    let amount = r.u64();
    r.done();
    require(amount > 0, "amount must be above zero");
    let from = caller();
    let have = get_u64(&key(&from));
    if have < amount {
        abort("insufficient token balance");
    }
    set_u64(&key(&from), have - amount);
    let theirs = get_u64(&key(&to));
    set_u64(&key(&to), theirs + amount); // cannot overflow: the sum of balances is the supply
    transfer_event(&from, &to, amount);
}

/// Input: an address. Returns its balance (u64 LE).
#[unsafe(no_mangle)]
pub extern "C" fn balance_of() {
    let mut r = Reader::new();
    let a = r.address();
    r.done();
    ret(&get_u64(&key(&a)).to_le_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn name() {
    ret(&get(b"name").unwrap_or_default());
}

#[unsafe(no_mangle)]
pub extern "C" fn total_supply() {
    ret(&get_u64(b"supply").to_le_bytes());
}
