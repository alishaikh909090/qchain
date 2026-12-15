//! Counter, version 2: an upgrade of `counter` that keeps its count and adds `add`. Shows a code
//! upgrade: deploy `counter` with an admin, then `qchain upgrade` it to this; the storage stays.
#![no_std]
qchain_sdk::setup!();
use qchain_sdk::{Reader, emit, get_u64, require, ret, set_u64};

/// Runs once, when the admin upgrades a contract to this code (not callable afterwards).
#[unsafe(no_mangle)]
pub extern "C" fn migrate() {
    emit(b"Migrated", &get_u64(b"count").to_le_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn increment() {
    let n = get_u64(b"count") + 1;
    set_u64(b"count", n);
    emit(b"Incremented", &n.to_le_bytes());
    ret(&n.to_le_bytes());
}

/// New in version 2. Input: how much to add (u64 LE, 1 to 1000).
#[unsafe(no_mangle)]
pub extern "C" fn add() {
    let mut r = Reader::new();
    let k = r.u64();
    r.done();
    require((1..=1000).contains(&k), "add 1 to 1000 at a time");
    let n = get_u64(b"count") + k;
    set_u64(b"count", n);
    ret(&n.to_le_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn count() {
    ret(&get_u64(b"count").to_le_bytes());
}
