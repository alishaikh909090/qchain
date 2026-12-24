//! Collection: things that exist once (NFTs): pictures, tickets, certificates. The one to copy. It follows QNS-1
//! (contracts/NFT_STANDARD.md), so other contracts know how to use it. Who has an item can destroy it; the owner of the collection makes
//! new ones, up to a number that is fixed from the start.
//!
//! Deploy input: how many there can ever be (u64), then text: the symbol, a space, the name:
//!   --arg u64:100 --arg "str:BIRD Hundred Birds"
//!
//! An item is a hash and a link. The hash (SHA3-256 of the picture or text) is what counts: it shows that a file is the right one, wherever it
//! comes from. The link may stop working one day.
#![no_std]
qchain_sdk::setup!();
qchain_sdk::about!("../about.txt");
qchain_nft::standard_collection!();
use qchain_nft as nft;
use qchain_sdk::{Reader, abort, caller, get_u64, require, ret, set_u64};

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    let mut r = Reader::new();
    let most = r.u64();
    let text = r.rest();
    let Some(gap) = text.iter().position(|c| *c == b' ') else {
        abort("give the symbol, a space and the name")
    };
    nft::create(&text[..gap], &text[gap + 1..]);
    require(most > 0, "a collection needs at least one item");
    set_u64(b"most", most);
    nft::set_owner(Some(caller()));
}

/// Input: who gets it, SHA3-256 of what it stands for (32 bytes each), then the link (text, may be empty). Owner of the collection only.
/// Returns the id (u64). Destroyed items count too: there will never be more than the number given at the start.
#[unsafe(no_mangle)]
pub extern "C" fn mint() {
    nft::no_coins();
    nft::only_owner();
    let mut r = Reader::new();
    let (to, hash) = (r.address(), r.address());
    require(
        nft::made() < get_u64(b"most"),
        "all items of this collection were made",
    );
    let id = nft::mint(&to, &hash, r.rest());
    ret(&id.to_le_bytes());
}

/// Input: id (u64). Destroys an item of the caller.
#[unsafe(no_mangle)]
pub extern "C" fn burn() {
    nft::no_coins();
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    nft::burn(&caller(), id);
}

/// How many there can ever be.
#[unsafe(no_mangle)]
pub extern "C" fn most() {
    ret(&get_u64(b"most").to_le_bytes());
}

/// Who may make new ones: 32 bytes, or nothing if nobody can any more.
#[unsafe(no_mangle)]
pub extern "C" fn owner() {
    if let Some(a) = nft::owner() {
        ret(&a);
    }
}

/// Input: the new owner of the collection (32 bytes), or nothing: nobody can ever make another one. Owner only.
#[unsafe(no_mangle)]
pub extern "C" fn set_owner() {
    nft::no_coins();
    nft::only_owner();
    let mut r = Reader::new();
    let new = if r.rest().is_empty() {
        None
    } else {
        let mut r = Reader::new();
        let a = r.address();
        r.done();
        Some(a)
    };
    nft::set_owner(new);
}
