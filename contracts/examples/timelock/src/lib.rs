//! Time lock: coins or tokens that somebody gets later, all at once or little by little (vesting). One contract serves everybody;
//! each lock is on its own.
//!
//! Time is counted in BLOCKS, because a contract cannot ask for the date yet (docs/ROADMAP.md, protocol 5). A quiet chain makes a block
//! every 30 seconds and a busy one every second, so nobody can say on which day a block will come. Good for "not before
//! block 50,000", not for "on the first of March".
//!
//! A lock has three heights: from `start` on it grows evenly until `end`, and nothing can be taken before `cliff`. All three the same:
//! everything at once at that block. If it was made cancellable, who made it can take back what has not grown yet.
//!
//! Do not send coins here with an ordinary payment: only `lock_coins` writes down whose they are.
#![no_std]
qchain_sdk::setup!();
qchain_sdk::about!("../about.txt");
extern crate alloc;
use alloc::vec::Vec;
use qchain_sdk::{
    Address, Reader, abort, call, caller, emit, get, get_u64, height, remove, require, ret,
    self_address, set, set_u64, transfer, value,
};

/// The furthest `end`, in blocks from now: more than 10 years on the busiest chain. A slip of the finger does not lock for ever.
const FURTHEST: u64 = 400_000_000;
/// Stands for coins where a token's address would be.
const COINS: Address = [0; 32];

/// `l:<id>`, 137 bytes: token, who made it, who gets it, amount, taken, start, cliff, end, 1 if it can be cancelled.
struct Lock {
    token: Address,
    from: Address,
    to: Address,
    amount: u64,
    taken: u64,
    start: u64,
    cliff: u64,
    end: u64,
    cancellable: bool,
}

fn key(id: u64) -> [u8; 10] {
    let mut k = *b"l:        ";
    k[2..].copy_from_slice(&id.to_be_bytes());
    k
}
/// `n:<who>`: how many locks somebody was given; `o:<who><number>`: their ids.
fn of(prefix: u8, who: &Address, n: Option<u64>) -> Vec<u8> {
    let mut k = [prefix, b':'].to_vec();
    k.extend_from_slice(who);
    if let Some(n) = n {
        k.extend_from_slice(&n.to_be_bytes());
    }
    k
}

impl Lock {
    fn load(id: u64) -> Lock {
        let Some(v) = get(&key(id)) else {
            abort("no such lock, or all of it was taken")
        };
        let a = |i: usize| -> Address { v[i * 32..i * 32 + 32].try_into().unwrap() };
        let n = |i: usize| u64::from_le_bytes(v[96 + i * 8..104 + i * 8].try_into().unwrap());
        Lock {
            token: a(0),
            from: a(1),
            to: a(2),
            amount: n(0),
            taken: n(1),
            start: n(2),
            cliff: n(3),
            end: n(4),
            cancellable: v[136] == 1,
        }
    }
    fn bytes(&self) -> Vec<u8> {
        let mut v = [self.token, self.from, self.to].concat();
        for n in [self.amount, self.taken, self.start, self.cliff, self.end] {
            v.extend_from_slice(&n.to_le_bytes());
        }
        v.push(self.cancellable as u8);
        v
    }
    fn save(&self, id: u64) {
        if self.taken == self.amount {
            remove(&key(id));
        } else {
            set(&key(id), &self.bytes());
        }
    }
    /// How much of it has grown by block `h`, taken or not.
    fn grown(&self, h: u64) -> u64 {
        if h < self.cliff {
            0
        } else if h >= self.end {
            self.amount
        } else {
            // start <= cliff <= h < end, so no division by zero and the result is below the amount
            let part = self.amount as u128 * (h - self.start) as u128;
            (part / (self.end - self.start) as u128) as u64
        }
    }
    fn pay(&self, to: &Address, amount: u64) {
        if self.token == COINS {
            require(transfer(to, amount), "the contract has fewer coins");
        } else {
            let mut arg = to.to_vec();
            arg.extend_from_slice(&amount.to_le_bytes());
            if call(&self.token, "transfer", &arg, 0, 0).is_err() {
                abort("the token refused the transfer")
            }
        }
    }
}

fn say(topic: &[u8], id: u64, l: &Lock, amount: u64) {
    let mut d = id.to_le_bytes().to_vec();
    d.extend_from_slice(&l.token);
    d.extend_from_slice(&l.to);
    d.extend_from_slice(&amount.to_le_bytes());
    emit(topic, &d);
}

/// The rest of the input of both `lock` methods: receiver, start, cliff, end, cancellable.
fn make(mut r: Reader, token: Address, amount: u64) -> (u64, Lock) {
    let to = r.address();
    let (start, cliff, end, c) = (r.u64(), r.u64(), r.u64(), r.u64());
    r.done();
    require(amount > 0, "there is nothing to lock");
    require(to != COINS, "nobody has the zero address");
    require(to != self_address(), "the time lock cannot be the receiver");
    require(to != token, "a token cannot be its own receiver");
    require(
        start <= cliff && cliff <= end,
        "the heights must be in order: start, cliff, end",
    );
    let now = height();
    require(end > now, "the end is in the past");
    require(end - now <= FURTHEST, "the end is too far away");
    require(c <= 1, "cancellable must be 0 or 1");
    let l = Lock {
        token,
        from: caller(),
        to,
        amount,
        taken: 0,
        start,
        cliff,
        end,
        cancellable: c == 1,
    };
    let id = get_u64(b"next");
    set_u64(b"next", id + 1);
    l.save(id);
    let n = get_u64(&of(b'n', &to, None));
    set_u64(&of(b'n', &to, None), n + 1);
    set_u64(&of(b'o', &to, Some(n)), id);
    say(b"Locked", id, &l, amount);
    ret(&id.to_le_bytes());
    (id, l)
}

/// Send the coins with the call. Input: receiver (32 bytes), start, cliff, end (u64 each, block heights), cancellable (u64, 1 or 0).
/// Returns the id (u64).
#[unsafe(no_mangle)]
pub extern "C" fn lock_coins() {
    make(Reader::new(), COINS, value());
}

fn token_balance(token: &Address) -> u64 {
    match call(token, "balance_of", &self_address(), 0, 0) {
        Ok(v) if v.len() == 8 => u64::from_le_bytes(v.try_into().unwrap()),
        _ => abort("this contract does not answer like a token"),
    }
}

/// First `approve` this contract at the token. Input: token (32 bytes), amount (u64), then as for `lock_coins`.
#[unsafe(no_mangle)]
pub extern "C" fn lock_tokens() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let (token, amount) = (r.address(), r.u64());
    require(token != COINS, "nobody has the zero address");
    make(r, token, amount);
    let before = token_balance(&token);
    let mut arg = caller().to_vec();
    arg.extend_from_slice(&self_address());
    arg.extend_from_slice(&amount.to_le_bytes());
    if call(&token, "transfer_from", &arg, 0, 0).is_err() {
        abort("the token refused: approve this contract first")
    }
    // a token that keeps a part for itself would leave the last one here without
    require(
        token_balance(&token).checked_sub(before) == Some(amount),
        "the token did not deliver the whole amount",
    );
}

/// Input: id (u64). Pays the receiver what has grown and was not taken yet.
#[unsafe(no_mangle)]
pub extern "C" fn claim() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    let mut l = Lock::load(id);
    require(caller() == l.to, "only the receiver can do this");
    let now = l.grown(height()) - l.taken;
    require(now > 0, "nothing can be taken yet");
    l.taken += now;
    l.save(id);
    l.pay(&l.to, now);
    say(b"Claimed", id, &l, now);
    ret(&now.to_le_bytes());
}

/// Input: id (u64). Who made a cancellable lock takes back what has not grown yet. What has grown stays for the receiver.
#[unsafe(no_mangle)]
pub extern "C" fn cancel() {
    require(value() == 0, "this call takes no coins");
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    let mut l = Lock::load(id);
    require(caller() == l.from, "only who made the lock can do this");
    require(l.cancellable, "this lock cannot be cancelled");
    let now = height();
    let grown = l.grown(now);
    let back = l.amount - grown;
    require(back > 0, "all of it has grown already");
    // from now on it is a lock of what has grown, free at once
    l.amount = grown;
    (l.start, l.cliff, l.end) = (now, now, now);
    l.cancellable = false;
    l.save(id);
    l.pay(&l.from, back);
    say(b"Cancelled", id, &l, back);
    ret(&back.to_le_bytes());
}

/// Input: id (u64). Returns what can be taken now (u64), then the lock: token (zeros: coins), who made it, who gets it, amount,
/// taken, start, cliff, end, one byte: 1 if it can be cancelled.
#[unsafe(no_mangle)]
pub extern "C" fn lock() {
    let mut r = Reader::new();
    let id = r.u64();
    r.done();
    let l = Lock::load(id);
    let mut v = (l.grown(height()) - l.taken).to_le_bytes().to_vec();
    v.extend_from_slice(&l.bytes());
    ret(&v);
}

/// Input: address, number of the first one (u64). Returns how many locks it was ever given (u64), then up to 32 ids.
#[unsafe(no_mangle)]
pub extern "C" fn locks_of() {
    let mut r = Reader::new();
    let (who, first) = (r.address(), r.u64());
    r.done();
    let n = get_u64(&of(b'n', &who, None));
    let mut v = n.to_le_bytes().to_vec();
    for i in first..n.min(first.saturating_add(32)) {
        v.extend_from_slice(&get_u64(&of(b'o', &who, Some(i))).to_le_bytes());
    }
    ret(&v);
}
