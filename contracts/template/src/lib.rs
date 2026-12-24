//! A jar for tips. The smallest contract that has everything: storage, coins, an owner, refusals, an event, a description.
#![no_std]
qchain_sdk::setup!(); // memory and what happens on a panic
qchain_sdk::about!("../about.txt"); // what the wallet and the explorer show
use qchain_sdk::{
    Reader, abort, caller, emit, get, get_u64, require, ret, set, set_u64, transfer, value,
};

/// Runs once, when the contract is put on the chain, and never again.
#[unsafe(no_mangle)]
pub extern "C" fn init() {
    set(b"owner", &caller());
}

/// Coins come with the call. A method that has no use for them must refuse them, or they stay here for ever.
#[unsafe(no_mangle)]
pub extern "C" fn put() {
    require(value() > 0, "send some coins along");
    let total = get_u64(b"total") + value(); // there are never more coins than fit in a u64
    set_u64(b"total", total);
    emit(b"Tip", &[&caller()[..], &value().to_le_bytes()].concat());
    ret(&total.to_le_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn take() {
    require(value() == 0, "this call takes no coins");
    require(
        get(b"owner").as_deref() == Some(&caller()[..]),
        "only who made the jar can do this",
    );
    let mut input = Reader::new();
    let amount = input.u64();
    input.done(); // nothing more may come
    if !transfer(&caller(), amount) {
        abort("there is not that much in the jar") // undoes everything this call did
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn total() {
    ret(&get_u64(b"total").to_le_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn owner() {
    ret(&get(b"owner").unwrap_or_default());
}
