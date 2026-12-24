//! Exchange: a pool of two tokens, or of coins and a token, where anybody can change one into the other at any time.
//!
//! The price is what lies in the pool: with 1,000 of A and 5,000 of B, one A is about 5 B, and every purchase makes the next one a little more
//! expensive (the product of the two never gets smaller). 0.3 % of what is paid in stays in the pool, for those who filled it.
//! They get shares, which are tokens of the standard QTS-1 (contracts/TOKEN_STANDARD.md): this contract is their token.
//!
//! Nobody has special rights: no owner, no switch, no fee for anybody else.
//!
//! What it cannot protect from:
//! - a token that lies or whose admin changes it. It can only hurt its own pool, but there it can take everything.
//! - the price moving between asking and buying. So every order says the least it accepts, and until which block it is good.
//! - whoever fills a pool holds more of what gets cheaper. If prices move far, that can cost more than the 0.3 % bring in.
//!
//! Do not send coins or tokens here with an ordinary payment: they would belong to nobody.
#![no_std]
qchain_sdk::setup!();
qchain_sdk::about!("../about.txt");
qchain_token::standard_token!();
use qchain_sdk::{
    Address, Reader, abort, caller, emit, get, get_u64, height, require, ret, set, set_u64, value,
};
use qchain_token as shares;
use qchain_token::keep::{COINS, held, pay, take, take_tokens};

/// Shares of the first filling that nobody gets, so that one share is never worth so much that others lose by rounding.
const KEPT: u64 = 1_000;
/// Holds them. An address is the hash of a public key, and nobody can find a key whose hash is this text.
const KEEPER: Address = *b"nobody-has-these-exchange-shares";

struct Pool {
    what: [Address; 2],
    /// what the pool owns; NOT what the contract holds, so nobody can move the price by sending something
    has: [u64; 2],
}
impl Pool {
    fn load() -> Pool {
        let Some(v) = get(b"what") else {
            abort("no pool")
        };
        Pool {
            what: [v[..32].try_into().unwrap(), v[32..].try_into().unwrap()],
            has: [get_u64(b"a"), get_u64(b"b")],
        }
    }
    fn save(&self) {
        set_u64(b"a", self.has[0]);
        set_u64(b"b", self.has[1]);
    }
}
/// `a * b / c`, rounded down; aborts if it does not fit.
fn part(a: u64, b: u64, c: u64) -> u64 {
    match u64::try_from(a as u128 * b as u128 / c as u128) {
        Ok(n) => n,
        Err(_) => abort("the numbers are too large"),
    }
}
/// The same rounded up.
fn part_up(a: u64, b: u64, c: u64) -> u64 {
    match u64::try_from((a as u128 * b as u128).div_ceil(c as u128)) {
        Ok(n) => n,
        Err(_) => abort("the numbers are too large"),
    }
}
/// The largest number whose square is not above `n`.
fn root(n: u128) -> u64 {
    if n == 0 {
        return 0;
    }
    // start above the root; every step comes closer from above
    let mut x = 1u128 << (128 - n.leading_zeros()).div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x as u64; // n < 2^128, so the root is below 2^64
        }
        x = y;
    }
}
/// What `amount` of side `give` buys now.
fn price(has: &[u64; 2], give: usize, amount: u64) -> u64 {
    require(shares::supply() > 0, "the pool is empty");
    require(amount > 0, "amount must be above zero");
    let net = amount - part_up(amount, 3, 1_000);
    let Some(after) = has[give].checked_add(net) else {
        abort("the numbers are too large")
    };
    // below has[1 - give], because has[give] is never 0 once the pool was filled
    part(net, has[1 - give], after)
}
fn in_time(until: u64) {
    require(
        height() <= until,
        "too late: the order was only good until an earlier block",
    );
}
fn say(topic: &[u8], n: [u64; 3]) {
    let mut d = caller().to_vec();
    n.iter().for_each(|n| d.extend_from_slice(&n.to_le_bytes()));
    emit(topic, &d);
}

/// Deploy input: the two sides (32 bytes each: a token's address, or zeros for coins), then text: a symbol for the shares, a space, their
/// name. The pool is empty until somebody calls `add`.
#[unsafe(no_mangle)]
pub extern "C" fn init() {
    let mut r = Reader::new();
    let (a, b) = (r.address(), r.address());
    let text = r.rest();
    let Some(gap) = text.iter().position(|c| *c == b' ') else {
        abort("give the symbol, a space and the name")
    };
    shares::create(&text[..gap], &text[gap + 1..], 0);
    require(a != b, "the two sides must be different");
    for t in [&a, &b] {
        if *t != COINS {
            held(t); // it must at least answer like a token
        }
    }
    set(b"what", &[a, b].concat());
}

/// Fill the pool. Input: the most of A, the most of B, the fewest shares, the last block (u64 each). The first one sets the price; later ones
/// pay in the pool's proportion, and coins that are left over come back. Coins come with the call: exactly "the most". At a token, first
/// `approve` this contract. Returns what was taken of A and of B, and the shares.
#[unsafe(no_mangle)]
pub extern "C" fn add() {
    let mut r = Reader::new();
    let (most, fewest, until) = ([r.u64(), r.u64()], r.u64(), r.u64());
    r.done();
    in_time(until);
    require(most[0] > 0 && most[1] > 0, "amount must be above zero");
    let mut p = Pool::load();
    let (all, me) = (shares::supply(), caller());
    let (new, put) = if all == 0 {
        let new = root(most[0] as u128 * most[1] as u128);
        require(new > KEPT, "too little for a new pool");
        shares::mint(&KEEPER, KEPT);
        (new - KEPT, most)
    } else {
        // the side that gives fewer shares decides; what is taken for them is rounded up, in favour of the pool
        let few = |i: usize| most[i] as u128 * all as u128 / p.has[i] as u128;
        let Ok(new) = u64::try_from(few(0).min(few(1))) else {
            abort("the numbers are too large")
        };
        (
            new,
            [part_up(new, p.has[0], all), part_up(new, p.has[1], all)],
        )
    };
    require(new > 0 && new >= fewest, "fewer shares than you asked for");
    let mut coins = 0;
    for i in 0..2 {
        if p.what[i] == COINS {
            coins = most[i];
            require(
                value() == coins,
                "send exactly the most you give with the call",
            );
            pay(&COINS, &me, coins - put[i]);
        } else {
            take_tokens(&p.what[i], put[i]);
        }
        let Some(n) = p.has[i].checked_add(put[i]) else {
            abort("the numbers are too large")
        };
        p.has[i] = n;
    }
    require(value() == coins, "this call takes no coins");
    p.save();
    shares::mint(&me, new);
    say(b"Added", [put[0], put[1], new]);
    ret(&[put[0], put[1], new].map(u64::to_le_bytes).concat());
}

/// Take a part out again. Input: shares, the least of A, the least of B, the last block (u64 each). Returns what was paid of A and of B.
/// It asks for nothing but the shares: nobody can keep them from doing this.
#[unsafe(no_mangle)]
pub extern "C" fn take_out() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let (n, least, until) = (r.u64(), [r.u64(), r.u64()], r.u64());
    r.done();
    in_time(until);
    let mut p = Pool::load();
    let (all, me) = (shares::supply(), caller());
    shares::burn(&me, n); // aborts if there are not that many, so all > 0
    let out = [part(n, p.has[0], all), part(n, p.has[1], all)];
    require(
        out[0] > 0 && out[1] > 0,
        "too few shares to be worth anything",
    );
    require(
        out[0] >= least[0] && out[1] >= least[1],
        "less than you asked for",
    );
    p.has = [p.has[0] - out[0], p.has[1] - out[1]];
    p.save();
    pay(&p.what[0], &me, out[0]);
    pay(&p.what[1], &me, out[1]);
    say(b"TakenOut", [out[0], out[1], n]);
    ret(&out.map(u64::to_le_bytes).concat());
}

/// Input: which side is given (u64: 0 for A, 1 for B), how much, the least of the other side, the last block (u64 each). Coins come with the
/// call; at a token, first `approve` this contract. Returns what was paid out.
#[unsafe(no_mangle)]
pub extern "C" fn swap() {
    let mut r = Reader::new();
    let (give, amount, least, until) = (r.u64(), r.u64(), r.u64(), r.u64());
    r.done();
    require(give <= 1, "the side must be 0 or 1");
    in_time(until);
    let give = give as usize;
    let mut p = Pool::load();
    let out = price(&p.has, give, amount);
    require(out > 0 && out >= least, "less than you asked for");
    let Some(n) = p.has[give].checked_add(amount) else {
        abort("the numbers are too large")
    };
    p.has[give] = n;
    p.has[1 - give] -= out;
    p.save();
    take(&p.what[give], amount);
    pay(&p.what[1 - give], &caller(), out);
    say(b"Swapped", [give as u64, amount, out]);
    ret(&out.to_le_bytes());
}

/// Returns the two sides (32 bytes each, zeros: coins), what the pool has of each, and how many shares there are (u64 each).
#[unsafe(no_mangle)]
pub extern "C" fn pool() {
    let p = Pool::load();
    let mut v = p.what.concat();
    for n in [p.has[0], p.has[1], shares::supply()] {
        v.extend_from_slice(&n.to_le_bytes());
    }
    ret(&v);
}

/// Input: side (u64: 0 or 1), amount (u64). Returns what `swap` would pay for it now.
#[unsafe(no_mangle)]
pub extern "C" fn quote() {
    let mut r = Reader::new();
    let (give, amount) = (r.u64(), r.u64());
    r.done();
    require(give <= 1, "the side must be 0 or 1");
    ret(&price(&Pool::load().has, give as usize, amount).to_le_bytes());
}
