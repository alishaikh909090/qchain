//! Dripper: a token faucet that shows contracts calling contracts. Anyone can `drip` once and
//! receive 100 tokens; the dripper pays them by calling the token's `transfer`, so the token sees
//! the dripper as the sender. Fund it by transferring tokens to its address.
//!
//! Deploy input: the token contract's address (32 bytes).
#![no_std]
qchain_sdk::setup!();
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{
    Address, Reader, abort, call, caller, emit, get, require, ret, self_address, set,
};

const AMOUNT: u64 = 100;

fn token() -> Address {
    get(b"token").unwrap().try_into().unwrap()
}

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    let mut r = Reader::new();
    let t = r.address();
    r.done();
    set(b"token", &t);
}

/// Send the caller 100 tokens, once per address.
#[unsafe(no_mangle)]
pub extern "C" fn drip() {
    let me = caller();
    let mut key = b"got:".to_vec();
    key.extend_from_slice(&me);
    require(get(&key).is_none(), "already dripped to this address");
    let mut arg: Vec<u8> = me.to_vec();
    arg.extend_from_slice(&AMOUNT.to_le_bytes());
    if call(&token(), "transfer", &arg, 0, 0).is_err() {
        abort("token transfer failed (is the dripper funded?)");
    }
    set(&key, &[1]);
    let mut d = me.to_vec();
    d.extend_from_slice(&AMOUNT.to_le_bytes());
    emit(b"Drip", &d);
}

/// Tokens the dripper still holds (asks the token contract).
#[unsafe(no_mangle)]
pub extern "C" fn left() {
    match call(&token(), "balance_of", &self_address(), 0, 0) {
        Ok(v) => ret(&v),
        Err(_) => abort("cannot read the token balance"),
    }
}
