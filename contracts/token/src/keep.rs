//! For contracts that keep other people's coins or tokens (escrow, exchange): take them from the caller, and pay them out.
//! Whoever uses this must write down first what it owes to whom: an ordinary payment to the contract does not come through here.

use alloc::vec::Vec;
use qchain_sdk::{Address, Reader, abort, call, caller, require, self_address, transfer, value};

/// Stands for the chain's own coins where a token's address would be.
pub const COINS: Address = [0; 32];

/// How many of its tokens this contract holds. Aborts if it does not answer like a token.
pub fn held(token: &Address) -> u64 {
    match call(token, "balance_of", &self_address(), 0, 0) {
        Ok(v) if v.len() == 8 => u64::from_le_bytes(v.try_into().unwrap()),
        _ => abort("this contract does not answer like a token"),
    }
}

/// Takes `amount` tokens from the caller, who has approved this contract at the token. Not for coins: those come with the call.
pub fn take_tokens(token: &Address, amount: u64) {
    let before = held(token);
    let mut arg = Vec::with_capacity(72);
    arg.extend_from_slice(&caller());
    arg.extend_from_slice(&self_address());
    arg.extend_from_slice(&amount.to_le_bytes());
    if call(token, "transfer_from", &arg, 0, 0).is_err() {
        abort("the token refused: approve this contract first")
    }
    // a token that keeps a part for itself would leave the last one here without
    require(
        held(token).checked_sub(before) == Some(amount),
        "the token did not deliver the whole amount",
    );
}

/// Takes exactly `amount` from the caller: coins sent with this call, or tokens.
pub fn take(what: &Address, amount: u64) {
    if *what == COINS {
        require(value() == amount, "send exactly the amount with the call");
    } else {
        crate::no_coins();
        take_tokens(what, amount);
    }
}

/// Pays out. Does nothing for an amount of 0, aborts if it cannot be paid.
pub fn pay(what: &Address, to: &Address, amount: u64) {
    if amount == 0 {
        return;
    }
    if *what == COINS {
        require(transfer(to, amount), "the contract has fewer coins");
        return;
    }
    let mut arg = to.to_vec();
    arg.extend_from_slice(&amount.to_le_bytes());
    if call(what, "transfer", &arg, 0, 0).is_err() {
        abort("the token refused the transfer")
    }
}

/// The whole input is one number, and the call takes no coins.
pub fn only_number() -> u64 {
    crate::no_coins();
    let mut r = Reader::new();
    let n = r.u64();
    r.done();
    n
}
