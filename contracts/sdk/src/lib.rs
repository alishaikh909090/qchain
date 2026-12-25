//! qchain contract SDK: everything a contract can do, as safe Rust functions.
//!
//! A contract is a `#![no_std]` crate built as a `cdylib` for `wasm32-unknown-unknown`. Each
//! public method is an exported function that takes and returns nothing:
//!
//! ```text
//! #[unsafe(no_mangle)]
//! pub extern "C" fn increment() {
//!     let n = qchain_sdk::get_u64(b"count") + 1;
//!     qchain_sdk::set_u64(b"count", n);
//!     qchain_sdk::ret(&n.to_le_bytes());
//! }
//! ```
//!
//! Arguments arrive as raw bytes (`input()`, or the `Reader` helper); results go back with `ret`.
//! The optional export `init` runs once, when the contract is deployed. A contract fails with
//! `abort` (or a panic, which aborts with "panic"); a failed call changes nothing except that its
//! fee is paid.
//!
//! Contracts can call each other with `call`; a contract cannot be called again while it is
//! already running (no re-entrancy), and at most 8 can be on the call stack.
#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// A qchain address (accounts and contracts alike).
pub type Address = [u8; 32];

mod sys {
    #[link(wasm_import_module = "env")]
    unsafe extern "C" {
        pub fn input_len() -> i32;
        pub fn input_read(ptr: *mut u8);
        pub fn caller(ptr: *mut u8);
        pub fn self_address(ptr: *mut u8);
        pub fn value() -> i64;
        pub fn balance() -> i64;
        pub fn height() -> i64;
        pub fn time() -> i64;
        pub fn storage_read(kp: *const u8, kl: i32, vp: *mut u8, cap: i32) -> i32;
        pub fn storage_write(kp: *const u8, kl: i32, vp: *const u8, vl: i32);
        pub fn storage_remove(kp: *const u8, kl: i32) -> i32;
        pub fn transfer(to: *const u8, amount: i64) -> i32;
        pub fn emit(tp: *const u8, tl: i32, dp: *const u8, dl: i32);
        pub fn set_return(p: *const u8, n: i32);
        pub fn abort(p: *const u8, n: i32) -> !;
        pub fn sha3(p: *const u8, n: i32, out: *mut u8);
        pub fn call(
            to: *const u8,
            mp: *const u8,
            ml: i32,
            ip: *const u8,
            il: i32,
            amount: i64,
            gas: i64,
        ) -> i32;
        pub fn return_len() -> i32;
        pub fn return_read(ptr: *mut u8);
    }
}

/// The bytes this call (or the deploy, in `init`) was given.
pub fn input() -> Vec<u8> {
    let n = unsafe { sys::input_len() } as usize;
    let mut v = vec![0u8; n];
    unsafe { sys::input_read(v.as_mut_ptr()) };
    v
}

/// Who sent the transaction.
pub fn caller() -> Address {
    let mut a = [0u8; 32];
    unsafe { sys::caller(a.as_mut_ptr()) };
    a
}

/// This contract's own address.
pub fn self_address() -> Address {
    let mut a = [0u8; 32];
    unsafe { sys::self_address(a.as_mut_ptr()) };
    a
}

/// Coins sent with this call (already part of `balance()`).
pub fn value() -> u64 {
    unsafe { sys::value() as u64 }
}

/// This contract's coins (after the payouts it already made in this call).
pub fn balance() -> u64 {
    unsafe { sys::balance() as u64 }
}

/// Height of the block this call is in.
pub fn height() -> u64 {
    unsafe { sys::height() as u64 }
}

/// The time of the block this call is in, in seconds since 1970. **Only on chains of protocol 5** (a draft): on others a contract that uses it cannot be
/// deployed. The validator who makes the block chooses it, up to about 15 seconds ahead: good for days, useless as a random number.
pub fn time() -> u64 {
    unsafe { sys::time() as u64 }
}

/// Read a storage value (keys up to 128 bytes, values up to 16 KiB).
pub fn get(key: &[u8]) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 64];
    let n = unsafe {
        sys::storage_read(
            key.as_ptr(),
            key.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
        )
    };
    if n < 0 {
        return None;
    }
    let n = n as usize;
    if n > buf.len() {
        buf = vec![0u8; n];
        unsafe { sys::storage_read(key.as_ptr(), key.len() as i32, buf.as_mut_ptr(), n as i32) };
    }
    buf.truncate(n);
    Some(buf)
}

pub fn set(key: &[u8], value: &[u8]) {
    unsafe {
        sys::storage_write(
            key.as_ptr(),
            key.len() as i32,
            value.as_ptr(),
            value.len() as i32,
        )
    }
}

/// Delete a key; true if it was set.
pub fn remove(key: &[u8]) -> bool {
    unsafe { sys::storage_remove(key.as_ptr(), key.len() as i32) == 1 }
}

/// A u64 stored little-endian under `key` (0 if missing).
pub fn get_u64(key: &[u8]) -> u64 {
    match get(key) {
        Some(v) if v.len() == 8 => u64::from_le_bytes(v.try_into().unwrap()),
        Some(_) => abort("stored value is not a u64"),
        None => 0,
    }
}

pub fn set_u64(key: &[u8], v: u64) {
    set(key, &v.to_le_bytes())
}

/// Pay `amount` of this contract's coins to `to`. False if the contract has fewer coins.
pub fn transfer(to: &Address, amount: u64) -> bool {
    unsafe { sys::transfer(to.as_ptr(), amount as i64) == 0 }
}

/// Record an event in the transaction's receipt (topic up to 64 bytes, data up to 1 KiB).
pub fn emit(topic: &[u8], data: &[u8]) {
    unsafe {
        sys::emit(
            topic.as_ptr(),
            topic.len() as i32,
            data.as_ptr(),
            data.len() as i32,
        )
    }
}

/// Set this call's return value (up to 16 KiB).
pub fn ret(data: &[u8]) {
    unsafe { sys::set_return(data.as_ptr(), data.len() as i32) }
}

/// Stop and undo everything this call did; the message goes into the receipt.
pub fn abort(msg: &str) -> ! {
    unsafe { sys::abort(msg.as_ptr(), msg.len() as i32) }
}

/// `abort(msg)` unless `cond` holds.
pub fn require(cond: bool, msg: &str) {
    if !cond {
        abort(msg)
    }
}

/// SHA3-256 (computed by the node, cheaper than in WebAssembly).
pub fn sha3(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    unsafe { sys::sha3(data.as_ptr(), data.len() as i32, out.as_mut_ptr()) };
    out
}

/// Why a call to another contract did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    /// The callee failed (aborted, trapped, ran out of gas, no such method); it was undone.
    Failed,
    /// This contract has fewer coins than the call was to send.
    NoCoins,
    /// The callee is already running higher up the call stack (calls back are not allowed).
    Reentrant,
    /// Too many contracts on the call stack (at most 8).
    TooDeep,
    /// No contract at that address.
    NoContract,
}

/// Call `method` of the contract at `to` with `input`, sending it `amount` of this contract's coins
/// and at most `gas` gas (0 = all that is left). The callee sees this contract as its `caller()`.
/// On success, returns what the callee returned. A failed callee is undone on its own and this
/// contract keeps running; to fail too, `abort` (which also undoes the callee's successful work).
pub fn call(
    to: &Address,
    method: &str,
    input: &[u8],
    amount: u64,
    gas: u64,
) -> Result<Vec<u8>, CallError> {
    let status = unsafe {
        sys::call(
            to.as_ptr(),
            method.as_ptr(),
            method.len() as i32,
            input.as_ptr(),
            input.len() as i32,
            amount as i64,
            gas as i64,
        )
    };
    match status {
        0 => {
            let n = unsafe { sys::return_len() } as usize;
            let mut v = vec![0u8; n];
            unsafe { sys::return_read(v.as_mut_ptr()) };
            Ok(v)
        }
        2 => Err(CallError::NoCoins),
        3 => Err(CallError::Reentrant),
        4 => Err(CallError::TooDeep),
        5 => Err(CallError::NoContract),
        _ => Err(CallError::Failed),
    }
}

/// After `call` answered `CallError::Failed`: why, for example `insufficient token balance` or `out of gas`, at most 256 bytes. Empty on chains before protocol 5,
/// which do not say it. The words are the other contract's: show them, do not decide by them.
pub fn call_error() -> alloc::string::String {
    let n = unsafe { sys::return_len() } as usize;
    let mut v = vec![0u8; n];
    unsafe { sys::return_read(v.as_mut_ptr()) };
    let s = alloc::string::String::from_utf8(v).unwrap_or_default();
    match s.strip_prefix("abort: ") {
        Some(own) => own.into(),
        None => s,
    }
}

/// Reads arguments from input bytes in order; aborts if the input is too short.
pub struct Reader {
    buf: Vec<u8>,
    at: usize,
}

impl Reader {
    /// A reader over this call's input.
    pub fn new() -> Reader {
        Reader {
            buf: input(),
            at: 0,
        }
    }
    pub fn bytes(&mut self, n: usize) -> &[u8] {
        let end = self.at.checked_add(n).filter(|e| *e <= self.buf.len());
        let Some(end) = end else {
            abort("input too short")
        };
        let s = &self.buf[self.at..end];
        self.at = end;
        s
    }
    pub fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().unwrap())
    }
    pub fn address(&mut self) -> Address {
        self.bytes(32).try_into().unwrap()
    }
    /// Everything not read yet.
    pub fn rest(&mut self) -> &[u8] {
        let s = &self.buf[self.at..];
        self.at = self.buf.len();
        s
    }
    /// Abort unless all input was read (catches calls with extra or misplaced arguments).
    pub fn done(&self) {
        require(self.at == self.buf.len(), "unexpected extra input")
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// Allocator for contracts: hands out memory and never frees it. A call is short and its memory is
/// thrown away afterwards, so freeing would only cost gas. Grows linear memory as needed (a
/// contract may use 1 MiB in all).
pub struct BumpAlloc;

#[cfg(target_arch = "wasm32")]
mod bump {
    use core::alloc::{GlobalAlloc, Layout};
    use core::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const PAGE: usize = 65536;

    unsafe impl GlobalAlloc for super::BumpAlloc {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let have = core::arch::wasm32::memory_size(0) * PAGE;
            let mut next = NEXT.load(Ordering::Relaxed);
            if next == 0 {
                next = have; // start after everything the compiler laid out
            }
            let start = (next + l.align() - 1) & !(l.align() - 1);
            let Some(end) = start.checked_add(l.size()) else {
                return core::ptr::null_mut();
            };
            if end > have {
                let pages = (end - have).div_ceil(PAGE);
                if core::arch::wasm32::memory_grow(0, pages) == usize::MAX {
                    return core::ptr::null_mut();
                }
            }
            NEXT.store(end, Ordering::Relaxed);
            start as *mut u8
        }
        unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
    }
}

/// Put this in a contract crate once: allocator and panic handler.
#[macro_export]
macro_rules! setup {
    () => {
        #[global_allocator]
        static ALLOC: $crate::BumpAlloc = $crate::BumpAlloc;

        #[panic_handler]
        fn panic(_: &core::panic::PanicInfo) -> ! {
            $crate::abort("panic")
        }
    };
}

/// What the contract says about itself, for wallets, the explorer and commands: names, arguments and a sentence for each method.
/// `about!("../about.txt")`, the path as seen from this file; the format is in contracts/ABOUT.md. The text becomes a part of the `.wasm` file
/// (section `qchain.about`). `qchain about --wasm <file>` checks it.
#[macro_export]
macro_rules! about {
    ($file:literal) => {
        #[cfg(target_arch = "wasm32")]
        #[allow(dead_code)]
        #[unsafe(link_section = "qchain.about")]
        static QCHAIN_ABOUT: [u8; include_bytes!($file).len()] = *include_bytes!($file);
    };
}
