//! Standard token: the token to copy. It follows QTS-1 (contracts/TOKEN_STANDARD.md), so wallets, the explorer and other
//! contracts know how to use it. Holders can burn their own tokens; an owner can mint, if the token was made that way.
//!
//! Deploy input: supply in smallest units (u64), decimals (u64, 0 to 9), mintable (u64, 1 or 0), then text: the symbol, a
//! space, the name. 1,000,000 tokens with 2 decimals and a fixed supply:
//!   --arg u64:100000000 --arg u64:2 --arg u64:0 --arg "str:QTK Quick Token"
//! The deployer gets the whole supply. With mintable 0 there will never be more.
#![no_std]
qchain_sdk::setup!();
qchain_sdk::about!("../about.txt");
qchain_token::standard_token!();
use qchain_sdk::{Reader, abort, caller, require, ret};
use qchain_token as token;

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    let mut r = Reader::new();
    let (supply, decimals, mintable) = (r.u64(), r.u64(), r.u64());
    let text = r.rest();
    let Some(gap) = text.iter().position(|c| *c == b' ') else {
        abort("give the symbol, a space and the name")
    };
    token::create(&text[..gap], &text[gap + 1..], decimals);
    require(mintable <= 1, "mintable must be 0 or 1");
    require(
        supply > 0 || mintable == 1,
        "a token without supply and without minting is useless",
    );
    let me = caller();
    if mintable == 1 {
        token::set_owner(Some(me));
    }
    if supply > 0 {
        token::mint(&me, supply);
    }
}

/// Input: amount (u64). Destroys the caller's own tokens.
#[unsafe(no_mangle)]
pub extern "C" fn burn() {
    token::no_coins();
    let mut r = Reader::new();
    let amount = r.u64();
    r.done();
    token::burn(&caller(), amount);
}

/// Input: receiver (32 bytes), amount (u64). Owner only.
#[unsafe(no_mangle)]
pub extern "C" fn mint() {
    token::no_coins();
    let mut r = Reader::new();
    let (to, amount) = (r.address(), r.u64());
    r.done();
    token::only_owner();
    token::mint(&to, amount);
}

/// Who may mint: 32 bytes, or nothing if the supply can never grow.
#[unsafe(no_mangle)]
pub extern "C" fn owner() {
    if let Some(a) = token::owner() {
        ret(&a);
    }
}

/// Input: the new owner (32 bytes), or nothing to give minting up for good. Owner only.
#[unsafe(no_mangle)]
pub extern "C" fn set_owner() {
    token::no_coins();
    token::only_owner();
    let mut r = Reader::new();
    let new = if r.rest().is_empty() {
        None
    } else {
        let mut r = Reader::new();
        let a = r.address();
        r.done();
        Some(a)
    };
    token::set_owner(new);
}
