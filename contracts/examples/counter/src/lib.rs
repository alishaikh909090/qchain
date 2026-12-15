//! Counter: the smallest useful contract. Anyone can add one; everyone can read it.
#![no_std]
qchain_sdk::setup!();
use qchain_sdk::{emit, get_u64, ret, set_u64};

/// Add one. Returns the new count (u64, little-endian) and records an "Incremented" event.
#[unsafe(no_mangle)]
pub extern "C" fn increment() {
    let n = get_u64(b"count") + 1;
    set_u64(b"count", n);
    emit(b"Incremented", &n.to_le_bytes());
    ret(&n.to_le_bytes());
}

/// The count (u64, little-endian).
#[unsafe(no_mangle)]
pub extern "C" fn count() {
    ret(&get_u64(b"count").to_le_bytes());
}
