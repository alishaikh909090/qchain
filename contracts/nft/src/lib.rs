//! QNS-1, the qchain standard for things that exist once (contracts/NFT_STANDARD.md): the bookkeeping every collection needs, so that a
//! contract is only its own rules. `standard_collection!()` exports the methods wallets and other contracts call; `create`, `mint`,
//! `burn` and `owner` are for the contract itself.
//!
//! Storage: `name`, `symbol`, `supply` (items that exist), `next` (the next id), `owner`, `i:<id>` (who has it, then its place in the
//! list below), `c:<id>` (what it is: hash, then link), `a:<id>` (who else may move it), `n:<address>` (how many somebody has),
//! `l:<address><place>` (which ones). Ids and places are big-endian here.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use qchain_sdk::{
    Address, Reader, abort, caller, emit, get, get_u64, remove, require, ret, self_address, set,
    set_u64, value,
};

/// What `standard` returns. A wallet asks for it before it treats a contract as a collection.
pub const STANDARD: &[u8] = b"QNS-1";
/// The sender in the event of a new item, the receiver in the event of a destroyed one. It cannot have any.
pub const NOBODY: Address = [0; 32];
/// Longest link, in bytes.
pub const MAX_LINK: usize = 200;

fn key(prefix: &[u8], a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(prefix.len() + a.len() + b.len());
    k.extend_from_slice(prefix);
    k.extend_from_slice(a);
    k.extend_from_slice(b);
    k
}
fn item(prefix: &[u8], id: u64) -> Vec<u8> {
    key(prefix, &id.to_be_bytes(), &[])
}
fn place(who: &Address, n: u64) -> Vec<u8> {
    key(b"l:", who, &n.to_be_bytes())
}
/// Characters that are not seen or that turn the text around: with them two names could look the same.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}
/// The topic is not `Transfer`: that is the event of tokens, whose third part is an amount.
fn moved(from: &Address, to: &Address, id: u64) {
    emit(b"Moved", &key(from, to, &id.to_le_bytes()));
}

/// Who has the item and its place in their list, if it exists.
fn find(id: u64) -> Option<(Address, u64)> {
    let v = get(&item(b"i:", id))?;
    let at = u64::from_le_bytes(v[32..].try_into().unwrap());
    Some((v[..32].try_into().unwrap(), at))
}
fn must_find(id: u64) -> (Address, u64) {
    find(id).unwrap_or_else(|| abort("no such item"))
}
pub fn owner_of(id: u64) -> Option<Address> {
    find(id).map(|(a, _)| a)
}
pub fn count_of(a: &Address) -> u64 {
    get_u64(&key(b"n:", a, &[]))
}
/// How many items exist.
pub fn supply() -> u64 {
    get_u64(b"supply")
}
/// How many were ever made. Ids are given in order from 0 and never again.
pub fn made() -> u64 {
    get_u64(b"next")
}

/// For `init`: writes down what the collection is. `symbol` is 1 to 10 of A-Z and 0-9, `name` 1 to 32 bytes of printable UTF-8.
pub fn create(symbol: &[u8], name: &[u8]) {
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
    set(b"symbol", symbol);
    set(b"name", name);
}

fn put_count(a: &Address, n: u64) {
    let k = key(b"n:", a, &[]);
    if n == 0 {
        remove(&k);
    } else {
        set_u64(&k, n);
    }
}
fn give(to: &Address, id: u64) {
    require(*to != NOBODY, "the zero address cannot have items");
    require(
        *to != self_address(),
        "the collection cannot have its own items",
    );
    let n = count_of(to);
    set(&item(b"i:", id), &key(to, &n.to_le_bytes(), &[]));
    set_u64(&place(to, n), id);
    put_count(to, n + 1);
}
/// Takes the item out of its owner's list. The last one of the list moves into the gap, so that the list has none.
fn take(from: &Address, at: u64, id: u64) {
    let last = count_of(from) - 1;
    if at != last {
        let other = get_u64(&place(from, last));
        set_u64(&place(from, at), other);
        set(&item(b"i:", other), &key(from, &at.to_le_bytes(), &[]));
    }
    remove(&place(from, last));
    put_count(from, last);
    remove(&item(b"a:", id)); // who was allowed to move it was allowed by the old owner
}

/// Make a new item for `to`, and return its id. `hash` is the SHA3-256 of what it stands for, `link` says where that can be found; neither
/// can be changed later. The contract decides who may do this.
pub fn mint(to: &Address, hash: &[u8; 32], link: &[u8]) -> u64 {
    require(
        link.len() <= MAX_LINK && link.iter().all(|c| c.is_ascii_graphic()),
        "a link has at most 200 ASCII characters and no spaces",
    );
    let id = made();
    set_u64(b"next", id + 1);
    set_u64(b"supply", supply() + 1);
    set(&item(b"c:", id), &key(hash, link, &[]));
    give(to, id);
    moved(&NOBODY, to, id);
    id
}
/// Give an item of `from` to `to`. The caller of this function has checked that `from` agrees.
pub fn move_item(from: &Address, to: &Address, id: u64) {
    let (owner, at) = must_find(id);
    require(owner == *from, "it belongs to somebody else");
    require(from != to, "it is there already"); // would only serve to fill other people's lists with events
    take(from, at, id);
    give(to, id);
    moved(from, to, id);
}
/// Destroy an item of `from`. The contract decides who may do this.
pub fn burn(from: &Address, id: u64) {
    let (owner, at) = must_find(id);
    require(owner == *from, "it belongs to somebody else");
    take(from, at, id);
    remove(&item(b"i:", id));
    remove(&item(b"c:", id));
    set_u64(b"supply", supply() - 1);
    moved(from, &NOBODY, id);
}

/// Who may make new items, if anybody.
pub fn owner() -> Option<Address> {
    get(b"owner").map(|v| v.try_into().unwrap_or_else(|_| abort("bad owner")))
}
/// Hand the right to make new ones to somebody, or to nobody for good.
pub fn set_owner(new: Option<Address>) {
    match new {
        Some(a) => {
            require(a != NOBODY, "the zero address cannot be the owner");
            set(b"owner", &a);
            emit(b"OwnerChanged", &a);
        }
        None => {
            remove(b"owner");
            emit(b"OwnerChanged", b"");
        }
    }
}
/// Abort unless the owner of the collection is calling.
pub fn only_owner() {
    require(owner() == Some(caller()), "only the owner can do this");
}

/// Coins sent with a call that has no use for them would stay in the contract for ever.
pub fn no_coins() {
    require(value() == 0, "this call takes no coins");
}

// ---- the methods of the standard; `standard_collection!()` exports them ----

fn one_id() -> u64 {
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    id
}
pub fn m_standard() {
    ret(STANDARD);
}
pub fn m_text(k: &[u8]) {
    ret(&get(k).unwrap_or_default());
}
pub fn m_number(n: u64) {
    ret(&n.to_le_bytes());
}
pub fn m_owner_of() {
    ret(&must_find(one_id()).0);
}
/// Everything about an item: owner, who else may move it (zeros: nobody), hash, link.
pub fn m_item() {
    let id = one_id();
    let mut v = must_find(id).0.to_vec();
    v.extend_from_slice(&get(&item(b"a:", id)).unwrap_or_else(|| NOBODY.to_vec()));
    v.extend_from_slice(&get(&item(b"c:", id)).unwrap_or_default());
    ret(&v);
}
/// Input: address, place of the first one. Returns how many it has, then up to 32 ids. The order changes when items go away.
pub fn m_items_of() {
    let mut r = Reader::new();
    let (who, first) = (r.address(), r.u64());
    r.done();
    let n = count_of(&who);
    let mut v = n.to_le_bytes().to_vec();
    for i in first..n.min(first.saturating_add(32)) {
        v.extend_from_slice(&get_u64(&place(&who, i)).to_le_bytes());
    }
    ret(&v);
}
pub fn m_transfer() {
    no_coins();
    let mut r = Reader::new();
    let (to, id) = (r.address(), r.u64());
    r.done();
    move_item(&caller(), &to, id);
}
/// One item, one address. There is no permission for all items at once: elsewhere that is how whole collections are stolen.
pub fn m_approve() {
    no_coins();
    let mut r = Reader::new();
    let (who, id) = (r.address(), r.u64());
    r.done();
    let me = caller();
    require(must_find(id).0 == me, "it belongs to somebody else");
    require(who != me, "you need no permission from yourself");
    if who == NOBODY {
        remove(&item(b"a:", id));
    } else {
        set(&item(b"a:", id), &who);
    }
    emit(b"Allowed", &key(&me, &who, &id.to_le_bytes()));
}
pub fn m_transfer_from() {
    no_coins();
    let mut r = Reader::new();
    let (from, to, id) = (r.address(), r.address(), r.u64());
    r.done();
    require(
        get(&item(b"a:", id)).as_deref() == Some(&caller()[..]),
        "the owner has not allowed you to move it",
    );
    move_item(&from, &to, id);
}

/// Exports the methods of QNS-1 from a contract.
#[macro_export]
macro_rules! standard_collection {
    () => { $crate::standard_collection! { @
        standard => $crate::m_standard();
        name => $crate::m_text(b"name");
        symbol => $crate::m_text(b"symbol");
        total_supply => $crate::m_number($crate::supply());
        made => $crate::m_number($crate::made());
        owner_of => $crate::m_owner_of();
        item => $crate::m_item();
        items_of => $crate::m_items_of();
        transfer => $crate::m_transfer();
        approve => $crate::m_approve();
        transfer_from => $crate::m_transfer_from();
    } };
    (@ $($name:ident => $body:expr;)*) => { $(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name() { $body }
    )* };
}
