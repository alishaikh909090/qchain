//! QTS-1, the qchain token standard (contracts/TOKEN_STANDARD.md): the bookkeeping every token needs, so that a
//! token contract is only its own rules. `standard_token!()` exports the methods wallets and other contracts call;
//! `create`, `mint`, `burn` and `owner` are for the contract itself.
//!
//! Storage: `name`, `symbol`, `decimals`, `supply`, `owner`, `b:<address>` (balance), `a:<owner><spender>` (allowance).
//! A balance or an allowance of zero has no entry.
#![no_std]
extern crate alloc;

pub mod keep;

use alloc::vec::Vec;
use qchain_sdk::{
    Address, Reader, abort, caller, emit, get, get_u64, remove, require, ret, self_address, set,
    set_u64, value,
};

/// What `standard` returns. A wallet asks for it before it treats a contract as a token.
pub const STANDARD: &[u8] = b"QTS-1";
/// Most decimals a token may have: 10^9 smallest units per token leave 18 billion whole tokens in a u64.
pub const MAX_DECIMALS: u64 = 9;
/// The sender in the event of new tokens, the receiver in the event of burned ones. It cannot hold any.
pub const NOBODY: Address = [0; 32];

fn key(prefix: &[u8], a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(prefix.len() + a.len() + b.len());
    k.extend_from_slice(prefix);
    k.extend_from_slice(a);
    k.extend_from_slice(b);
    k
}
/// Characters that are not seen or that turn the text around: with them two names could look the same.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}
fn put(k: &[u8], v: u64) {
    if v == 0 {
        remove(k);
    } else {
        set_u64(k, v);
    }
}
fn event(topic: &[u8], a: &Address, b: &Address, amount: u64) {
    emit(topic, &key(a, b, &amount.to_le_bytes()));
}

pub fn balance(a: &Address) -> u64 {
    get_u64(&key(b"b:", a, &[]))
}
pub fn supply() -> u64 {
    get_u64(b"supply")
}
/// How much `spender` may still take from `owner`.
pub fn allowance(owner: &Address, spender: &Address) -> u64 {
    get_u64(&key(b"a:", owner, spender))
}

/// For `init`: writes down what the token is. `symbol` is 1 to 10 of A-Z and 0-9, `name` 1 to 32 bytes of printable UTF-8.
pub fn create(symbol: &[u8], name: &[u8], decimals: u64) {
    require(
        (1..=10).contains(&symbol.len())
            && symbol
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
        "symbol must be 1-10 of A-Z and 0-9",
    );
    require(
        (1..=32).contains(&name.len())
            && core::str::from_utf8(name).is_ok_and(|s| !s.chars().any(hidden)),
        "name must be 1-32 bytes of printable text",
    );
    require(decimals <= MAX_DECIMALS, "at most 9 decimals");
    set(b"symbol", symbol);
    set(b"name", name);
    set(b"decimals", &[decimals as u8]);
}

/// Tokens go to a wallet or another contract. The zero address and the token contract itself could never send them on.
fn can_receive(to: &Address) {
    require(*to != NOBODY, "the zero address cannot hold tokens");
    require(
        *to != self_address(),
        "the token contract itself cannot hold its tokens",
    );
}

/// Move tokens and record it. The caller of this function has checked that `from` agrees.
pub fn move_tokens(from: &Address, to: &Address, amount: u64) {
    require(amount > 0, "amount must be above zero"); // events of nothing would only serve to fill other people's lists
    can_receive(to);
    let (kf, kt) = (key(b"b:", from, &[]), key(b"b:", to, &[]));
    let Some(left) = get_u64(&kf).checked_sub(amount) else {
        abort("insufficient token balance")
    };
    put(&kf, left);
    put(&kt, get_u64(&kt) + amount); // read after the write above, so that sending to oneself changes nothing; no overflow: the balances add up to the supply
    event(b"Transfer", from, to, amount);
}

/// New tokens for `to`. The contract decides who may do this.
pub fn mint(to: &Address, amount: u64) {
    require(amount > 0, "amount must be above zero");
    can_receive(to);
    let Some(s) = supply().checked_add(amount) else {
        abort("the supply would be too large")
    };
    set_u64(b"supply", s);
    let k = key(b"b:", to, &[]);
    put(&k, get_u64(&k) + amount);
    event(b"Transfer", &NOBODY, to, amount);
}

/// Destroy tokens of `from`. The contract decides who may do this.
pub fn burn(from: &Address, amount: u64) {
    require(amount > 0, "amount must be above zero");
    let k = key(b"b:", from, &[]);
    let Some(left) = get_u64(&k).checked_sub(amount) else {
        abort("insufficient token balance")
    };
    put(&k, left);
    set_u64(b"supply", supply() - amount);
    event(b"Transfer", from, &NOBODY, amount);
}

/// Who may mint, if anybody.
pub fn owner() -> Option<Address> {
    get(b"owner").map(|v| v.try_into().unwrap_or_else(|_| abort("bad owner")))
}
/// Hand the right to mint to somebody, or to nobody for good.
pub fn set_owner(new: Option<Address>) {
    match new {
        Some(a) => {
            can_receive(&a);
            set(b"owner", &a);
            emit(b"OwnerChanged", &a);
        }
        None => {
            remove(b"owner");
            emit(b"OwnerChanged", b"");
        }
    }
}
/// Abort unless the owner is calling.
pub fn only_owner() {
    require(owner() == Some(caller()), "only the owner can do this");
}

/// Coins sent with a call that has no use for them would stay in the contract for ever.
pub fn no_coins() {
    require(value() == 0, "this call takes no coins");
}

// ---- the methods of the standard; `standard_token!()` exports them ----

pub fn m_standard() {
    ret(STANDARD);
}
pub fn m_text(k: &[u8]) {
    ret(&get(k).unwrap_or_default());
}
pub fn m_total_supply() {
    ret(&supply().to_le_bytes());
}
pub fn m_balance_of() {
    let mut r = Reader::new();
    let a = r.address();
    r.done();
    ret(&balance(&a).to_le_bytes());
}
pub fn m_transfer() {
    no_coins();
    let mut r = Reader::new();
    let (to, amount) = (r.address(), r.u64());
    r.done();
    move_tokens(&caller(), &to, amount);
}
pub fn m_allowance() {
    let mut r = Reader::new();
    let (o, s) = (r.address(), r.address());
    r.done();
    ret(&allowance(&o, &s).to_le_bytes());
}
/// The current allowance is part of the call: if the spender used some of it in the meantime, nothing changes. With the usual
/// approve(spender, amount) a spender who is fast enough takes the old amount and then the new one.
pub fn m_approve() {
    no_coins();
    let mut r = Reader::new();
    let (spender, now, amount) = (r.address(), r.u64(), r.u64());
    r.done();
    let me = caller();
    require(spender != me, "you need no allowance from yourself");
    require(
        allowance(&me, &spender) == now,
        "the allowance is not what you think it is",
    );
    put(&key(b"a:", &me, &spender), amount);
    event(b"Approval", &me, &spender, amount);
}
pub fn m_transfer_from() {
    no_coins();
    let mut r = Reader::new();
    let (from, to, amount) = (r.address(), r.address(), r.u64());
    r.done();
    let me = caller();
    let Some(left) = allowance(&from, &me).checked_sub(amount) else {
        abort("more than the allowance")
    };
    put(&key(b"a:", &from, &me), left);
    move_tokens(&from, &to, amount);
}

/// Exports the methods of QTS-1 from a token contract.
#[macro_export]
macro_rules! standard_token {
    () => { $crate::standard_token! { @
        standard => $crate::m_standard();
        name => $crate::m_text(b"name");
        symbol => $crate::m_text(b"symbol");
        decimals => $crate::m_text(b"decimals");
        total_supply => $crate::m_total_supply();
        balance_of => $crate::m_balance_of();
        transfer => $crate::m_transfer();
        approve => $crate::m_approve();
        allowance => $crate::m_allowance();
        transfer_from => $crate::m_transfer_from();
    } };
    (@ $($name:ident => $body:expr;)*) => { $(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() { $body }
    )* };
}
