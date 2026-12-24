//! Contracts for dealing with strangers: escrow, collection (NFTs) and exchange. Every method, every refusal, the known ways to
//! cheat, and long random use compared with a model.

use super::wallet_contract_tests::{Dice, args, done, num, pay, refused, token, until};
use super::*;
use std::collections::BTreeMap;

const ESCROW: &[u8] = include_bytes!("../contracts/build/escrow.wasm");
const COLLECTION: &[u8] = include_bytes!("../contracts/build/collection.wasm");
const EXCHANGE: &[u8] = include_bytes!("../contracts/build/exchange.wasm");
const COINS: Address = [0; 32];
/// Every call here pays this.
const FEE: u64 = 2;

fn balances(n: &Net) -> Vec<u64> {
    (0..3).map(|i| n.balance(&n.addr(i))).collect()
}
/// A token that says it has 90 more after being asked for any amount: it keeps a part for itself.
fn greedy_token(n: &mut Net) -> Address {
    let code = wat(r#"(module
      (import "env" "storage_read" (func $get (param i32 i32 i32 i32) (result i32)))
      (import "env" "storage_write" (func $set (param i32 i32 i32 i32)))
      (import "env" "set_return" (func $ret (param i32 i32)))
      (memory (export "memory") 1)
      (data (i32.const 0) "b")
      (func (export "balance_of")
        (drop (call $get (i32.const 0) (i32.const 1) (i32.const 8) (i32.const 8)))
        (call $ret (i32.const 8) (i32.const 8)))
      (func (export "transfer_from")
        (i64.store (i32.const 8) (i64.const 90))
        (call $set (i32.const 0) (i32.const 1) (i32.const 8) (i32.const 8))))"#);
    let (t, r) = n.deploy(0, &code, b"");
    assert!(r.ok, "{}", r.error);
    t
}

// ---------- escrow ----------

fn escrow(n: &mut Net) -> Address {
    let (e, r) = n.deploy(0, ESCROW, b"");
    assert!(r.ok, "{}", r.error);
    e
}
const TERMS: [u8; 32] = [9; 32];
/// alice buys from bob, carol decides
fn offer(n: &Net, what: &Address, amount: u64, deadline: u64, judge: u64) -> Vec<u8> {
    [
        args(&[what], &[amount]),
        args(&[&n.addr(1), &n.addr(2), &TERMS], &[deadline, judge]),
    ]
    .concat()
}
fn opened(n: &mut Net, e: &Address, amount: u64, deadline: u64, judge: u64) -> u64 {
    let r = n.call(
        0,
        e,
        "open",
        &offer(n, &COINS, amount, deadline, judge),
        amount,
    );
    assert!(r.ok, "{}", r.error);
    num(&r.ret)
}
fn agree(n: &Net, e: &Address, id: u64) -> Vec<u8> {
    [u64le(id), n.view(e, "deal", &u64le(id)).ret[..32].to_vec()].concat()
}
/// An open deal the seller has accepted.
fn agreed(n: &mut Net, e: &Address, amount: u64, deadline: u64, judge: u64) -> u64 {
    let id = opened(n, e, amount, deadline, judge);
    let yes = agree(n, e, id);
    done(n, 1, e, "accept", &yes);
    id
}
const BUYER: &str = "only the buyer can do this";
const SELLER: &str = "only the seller can do this";
const OVER: &str = "no such deal, or it is over";
const NOT_YET: &str = "the seller has not accepted it";

#[test]
fn escrow_pays_the_seller_when_the_buyer_is_satisfied() {
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    let deadline = n.c.height() + 50;
    let id = opened(&mut n, &e, 700, deadline, 20);
    assert_eq!(n.balance(&e), 700);
    let v = n.view(&e, "deal", &u64le(id)).ret;
    let fixed = [args(&[&COINS, &a, &b, &c, &TERMS], &[700, deadline, 20])].concat();
    assert_eq!(v[32..], [fixed.clone(), args(&[], &[0, 0])].concat());
    // the digest can be computed by who does not trust the node
    let m = [&b"qchain/escrow/v1"[..], &e, &u64le(id), &fixed].concat();
    assert_eq!(v[..32], sha3(&m));
    for who in [&a, &b, &c] {
        let list = n.view(&e, "deals_of", &args(&[who], &[0])).ret;
        assert_eq!(list, args(&[], &[1, id]));
    }
    // before the seller accepts, nothing can go to the seller, and nobody can be asked to decide
    for m in ["release", "dispute"] {
        refused(&mut n, 0, &e, m, &u64le(id), 0, NOT_YET);
    }
    refused(&mut n, 1, &e, "claim", &u64le(id), 0, NOT_YET);
    // only the seller accepts, only this deal, only once
    let yes = agree(&n, &e, id);
    refused(&mut n, 0, &e, "accept", &yes, 0, SELLER);
    refused(&mut n, 2, &e, "accept", &yes, 0, SELLER);
    let mut other = yes.clone();
    other[39] ^= 1;
    let why = "this is not the deal you were shown";
    refused(&mut n, 1, &e, "accept", &other, 0, why);
    done(&mut n, 1, &e, "accept", &yes);
    let why = "it is accepted already";
    refused(&mut n, 1, &e, "accept", &yes, 0, why);
    // now the buyer cannot simply take it back, and the seller cannot simply take it
    let why = "the seller has accepted it";
    refused(&mut n, 0, &e, "cancel", &u64le(id), 0, why);
    refused(&mut n, 1, &e, "cancel", &u64le(id), 0, BUYER);
    let why = "the buyer still has time";
    refused(&mut n, 1, &e, "claim", &u64le(id), 0, why);
    refused(&mut n, 0, &e, "claim", &u64le(id), 0, SELLER);
    for u in [1, 2] {
        refused(&mut n, u, &e, "release", &u64le(id), 0, BUYER);
        refused(&mut n, u, &e, "dispute", &u64le(id), 0, BUYER);
    }
    let why = "nobody has asked the arbiter";
    refused(&mut n, 2, &e, "decide", &args(&[], &[id, 0]), 0, why);
    let had = balances(&n);
    let r = done(&mut n, 0, &e, "release", &u64le(id));
    assert_eq!(r.ret, args(&[], &[700, 0]));
    assert_eq!(balances(&n), [had[0] - FEE, had[1] + 700, had[2]]);
    assert_eq!(n.balance(&e), 0);
    // over is over
    for (u, m) in [
        (0, "release"),
        (0, "cancel"),
        (0, "dispute"),
        (0, "claim"),
        (1, "refund"),
        (1, "claim"),
    ] {
        refused(&mut n, u, &e, m, &u64le(id), 0, OVER);
    }
    refused(&mut n, 1, &e, "accept", &yes, 0, OVER);
    refused(&mut n, 2, &e, "decide", &args(&[], &[id, 1]), 0, OVER);
}

#[test]
fn escrow_gives_the_money_back() {
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    let deadline = n.c.height() + 40;
    // the buyer changes their mind in time; the seller does not want the deal; the seller gives up later, also in a dispute
    for (by, method, accepted, disputed) in [
        (0, "cancel", false, false),
        (1, "refund", false, false),
        (1, "refund", true, false),
        (1, "refund", true, true),
    ] {
        let id = if accepted {
            agreed(&mut n, &e, 300, deadline, 9)
        } else {
            opened(&mut n, &e, 300, deadline, 9)
        };
        if disputed {
            done(&mut n, 0, &e, "dispute", &u64le(id));
        }
        for u in [0, 2] {
            refused(&mut n, u, &e, "refund", &u64le(id), 0, SELLER);
        }
        let mut want = balances(&n);
        want[by] -= FEE;
        want[0] += 300;
        assert_eq!(
            done(&mut n, by, &e, method, &u64le(id)).ret,
            args(&[], &[0, 300])
        );
        assert_eq!(balances(&n), want, "{method}");
        assert_eq!(n.balance(&e), 0);
    }
    // an offer nobody accepted in time cannot be accepted any more, but the buyer gets it back
    let at = n.c.height() + 5;
    let id = opened(&mut n, &e, 300, at, 9);
    let yes = agree(&n, &e, id);
    until(&mut n, at);
    let why = "the deadline is over";
    refused(&mut n, 1, &e, "accept", &yes, 0, why);
    refused(&mut n, 1, &e, "claim", &u64le(id), 0, NOT_YET);
    done(&mut n, 0, &e, "cancel", &u64le(id));
    assert_eq!(n.balance(&e), 0);
}

#[test]
fn escrow_does_not_wait_for_ever() {
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    // the buyer says nothing: in block `deadline`, not one earlier, it belongs to the seller, and it is too late to object
    let at = n.c.height() + 8;
    let id = agreed(&mut n, &e, 500, at, 6);
    until(&mut n, at - 1);
    let why = "the buyer still has time";
    refused(&mut n, 1, &e, "claim", &u64le(id), 0, why);
    let why = "the deadline is over";
    refused(&mut n, 0, &e, "dispute", &u64le(id), 0, why);
    let had = balances(&n);
    done(&mut n, 1, &e, "claim", &u64le(id));
    assert_eq!(balances(&n), [had[0], had[1] + 500 - FEE, had[2]]);
    // the last block in which the buyer can object
    let at = n.c.height() + 8;
    let id = agreed(&mut n, &e, 500, at, 6);
    until(&mut n, at - 1);
    done(&mut n, 0, &e, "dispute", &u64le(id));
    let end = n.c.height() + 6;
    let v = n.view(&e, "deal", &u64le(id)).ret;
    assert_eq!((num(&v[216..224]), num(&v[224..232])), (2, end));
    // the deadline means nothing any more; the arbiter says nothing: in block `end` it goes back to the buyer
    refused(&mut n, 1, &e, "claim", &u64le(id), 0, BUYER);
    until(&mut n, end - 1);
    let why = "the arbiter still has time";
    refused(&mut n, 0, &e, "claim", &u64le(id), 0, why);
    let had = balances(&n);
    done(&mut n, 0, &e, "claim", &u64le(id)); // in block `end`, not one later
    assert_eq!(n.c.height(), end);
    assert_eq!(balances(&n), [had[0] + 500 - FEE, had[1], had[2]]);
    // the last block in which the arbiter can decide, and the first in which it is too late
    let at = n.c.height() + 90;
    let (one, two) = (
        agreed(&mut n, &e, 500, at, 6),
        agreed(&mut n, &e, 500, at, 5),
    );
    done(&mut n, 0, &e, "dispute", &u64le(one));
    done(&mut n, 0, &e, "dispute", &u64le(two)); // both end in the same block
    let end = n.c.height() + 5;
    until(&mut n, end - 1);
    done(&mut n, 2, &e, "decide", &args(&[], &[one, 500]));
    let why = "the time for a decision is over";
    refused(&mut n, 2, &e, "decide", &args(&[], &[two, 500]), 0, why);
    done(&mut n, 0, &e, "claim", &u64le(two));
    assert_eq!(n.balance(&e), 0);
}

#[test]
fn escrow_lets_the_arbiter_decide() {
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    let tok = token(&mut n, 10_000);
    done(&mut n, 0, &tok, "approve", &args(&[&e], &[0, 9_000]));
    let deadline = n.c.height() + 90;
    for (part, tokens) in [(0, false), (333, false), (1_000, false), (333, true)] {
        let what = if tokens { tok } else { COINS };
        let value = if tokens { 0 } else { 1_000 };
        let input = offer(&n, &what, 1_000, deadline, 30);
        let r = n.call(0, &e, "open", &input, value);
        assert!(r.ok, "{}", r.error);
        let id = num(&r.ret);
        let yes = agree(&n, &e, id);
        done(&mut n, 1, &e, "accept", &yes);
        done(&mut n, 0, &e, "dispute", &u64le(id));
        let why = "it is disputed already";
        refused(&mut n, 0, &e, "dispute", &u64le(id), 0, why);
        let say = args(&[], &[id, part]);
        for u in [0, 1] {
            let why = "only the arbiter can do this";
            refused(&mut n, u, &e, "decide", &say, 0, why);
        }
        let why = "more than there is in the deal";
        refused(&mut n, 2, &e, "decide", &args(&[], &[id, 1_001]), 0, why);
        let why = "this call takes no coins";
        refused(&mut n, 2, &e, "decide", &say, 5, why);
        let has = |n: &Net| -> Vec<u64> {
            if tokens {
                let of = |i| n.view_u64(&tok, "balance_of", &n.addr(i));
                (0..3).map(of).collect()
            } else {
                balances(n)
            }
        };
        let had = has(&n);
        let r = done(&mut n, 2, &e, "decide", &say);
        assert_eq!(r.ret, args(&[], &[part, 1_000 - part]));
        let fee = if tokens { 0 } else { FEE };
        assert_eq!(
            has(&n),
            [had[0] + 1_000 - part, had[1] + part, had[2] - fee]
        );
        assert_eq!(n.view_u64(&tok, "balance_of", &e), 0);
        assert_eq!(n.balance(&e), 0);
    }
    // the buyer can still give in during a dispute
    let id = agreed(&mut n, &e, 40, deadline, 30);
    done(&mut n, 0, &e, "dispute", &u64le(id));
    let had = n.balance(&n.addr(1));
    done(&mut n, 0, &e, "release", &u64le(id));
    assert_eq!(n.balance(&n.addr(1)), had + 40);
}

#[test]
fn escrow_refuses_what_makes_no_sense() {
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    let (a, b, c, h) = (n.addr(0), n.addr(1), n.addr(2), n.c.height() + 1_000);
    let tok = token(&mut n, 100);
    let deal = |what: &Address, amount, seller: &Address, arbiter: &Address, d, j| {
        [
            args(&[what], &[amount]),
            args(&[seller, arbiter, &TERMS], &[d, j]),
        ]
        .concat()
    };
    let three = "buyer, seller and arbiter must be three different ones";
    let exactly = "send exactly the amount with the call";
    let own = "a token cannot take part in its own deal";
    for (input, coins, why) in [
        (
            deal(&COINS, 0, &b, &c, h, 9),
            0,
            "amount must be above zero",
        ),
        (
            deal(&COINS, 5, &COINS, &c, h, 9),
            5,
            "nobody has the zero address",
        ),
        (
            deal(&COINS, 5, &b, &COINS, h, 9),
            5,
            "nobody has the zero address",
        ),
        (
            deal(&COINS, 5, &e, &c, h, 9),
            5,
            "the escrow cannot take part in a deal",
        ),
        (
            deal(&COINS, 5, &b, &e, h, 9),
            5,
            "the escrow cannot take part in a deal",
        ),
        (deal(&tok, 5, &tok, &c, h, 9), 0, own),
        (deal(&tok, 5, &b, &tok, h, 9), 0, own),
        (deal(&COINS, 5, &a, &c, h, 9), 5, three),
        (deal(&COINS, 5, &b, &a, h, 9), 5, three),
        (deal(&COINS, 5, &b, &b, h, 9), 5, three),
        (
            deal(&COINS, 5, &b, &c, 3, 9),
            5,
            "the deadline is in the past",
        ),
        (
            deal(&COINS, 5, &b, &c, u64::MAX, 9),
            5,
            "the deadline is too far away",
        ),
        (
            deal(&COINS, 5, &b, &c, h, 0),
            5,
            "the arbiter needs some time",
        ),
        (
            deal(&COINS, 5, &b, &c, h, u64::MAX),
            5,
            "too much time for the arbiter",
        ),
        (deal(&COINS, 5, &b, &c, h, 9), 4, exactly),
        (deal(&COINS, 5, &b, &c, h, 9), 6, exactly),
        (deal(&tok, 5, &b, &c, h, 9), 5, "this call takes no coins"),
        (
            deal(&tok, 5, &b, &c, h, 9),
            0,
            "the token refused: approve this contract first",
        ),
        (
            deal(&[8; 32], 5, &b, &c, h, 9),
            0,
            "this contract does not answer like a token",
        ),
        (
            [deal(&COINS, 5, &b, &c, h, 9), vec![0]].concat(),
            5,
            "unexpected extra input",
        ),
        (args(&[&COINS], &[5]), 5, "input too short"),
    ] {
        refused(&mut n, 0, &e, "open", &input, coins, why);
    }
    // the deadline is not in the past by one block only
    let now = n.c.height() + 1;
    let why = "the deadline is in the past";
    refused(
        &mut n,
        0,
        &e,
        "open",
        &deal(&COINS, 5, &b, &c, now, 9),
        5,
        why,
    );
    // a token that takes a part of each transfer for itself would leave the last one without
    let greedy = greedy_token(&mut n);
    let why = "the token did not deliver the whole amount";
    refused(
        &mut n,
        0,
        &e,
        "open",
        &deal(&greedy, 100, &b, &c, h, 9),
        0,
        why,
    );
    let id = agreed(&mut n, &e, 10, h, 9);
    let none = "this call takes no coins";
    for (u, m) in [
        (0, "release"),
        (0, "cancel"),
        (0, "dispute"),
        (0, "claim"),
        (1, "refund"),
    ] {
        refused(&mut n, u, &e, m, &u64le(id), 1, none);
        refused(&mut n, u, &e, m, b"", 0, "input too short");
        refused(
            &mut n,
            u,
            &e,
            m,
            &args(&[], &[id, 0]),
            0,
            "unexpected extra input",
        );
        refused(&mut n, u, &e, m, &u64le(id + 1), 0, OVER);
    }
}

/// 900 random calls by three people on coins and tokens, against a model of a few lines. After each: every balance, what each deal says, and the
/// contract holds exactly what the open deals are worth.
#[test]
fn escrow_random_use_matches_the_model() {
    #[derive(Clone)]
    struct D {
        tok: bool,
        /// buyer, seller, arbiter
        p: [usize; 3],
        amount: u64,
        deadline: u64,
        judge: u64,
        state: u64,
        until: u64,
    }
    let mut d = Dice(20261225);
    let mut n = Net::new(3);
    let e = escrow(&mut n);
    let tok = token(&mut n, 3_000_000);
    let who: Vec<Address> = (0..3).map(|i| n.addr(i)).collect();
    for a in &who[1..] {
        done(&mut n, 0, &tok, "transfer", &args(&[a], &[1_000_000]));
    }
    for u in 0..3 {
        done(&mut n, u, &tok, "approve", &args(&[&e], &[0, u64::MAX]));
    }
    let mut have = [1_000_000i64; 3];
    let mut deals: BTreeMap<u64, D> = BTreeMap::new();
    let (mut next, mut yes, mut no) = (0u64, BTreeMap::new(), 0);
    for step in 0..900 {
        let (mut u, h) = (d.pick(3) as usize, n.c.height() + 1);
        // mostly a deal that is open
        let id = match (deals.len(), d.pick(8)) {
            (0, _) | (_, 0) => d.pick(next + 2),
            (len, _) => *deals.keys().nth(d.pick(len as u64) as usize).unwrap(),
        };
        let coins = balances(&n);
        let mut coin = [0i64; 3];
        let deal = deals.get(&id).cloned();
        // five times out of six something that makes sense, by somebody who may be allowed to do it
        let kind = match (&deal, d.pick(6)) {
            (None, 1..) => 0,
            (_, 0) => d.pick(16),
            (Some(_), _) if deals.len() < 4 => 0,
            (Some(x), _) => {
                let fits: &[u64] = match x.state {
                    0 => &[3, 3, 3, 3, 3, 6, 8],
                    1 => &[9, 9, 9, 9, 7, 8, 14, 14],
                    _ => &[12, 12, 12, 14, 14, 7, 8],
                };
                fits[d.pick(fits.len() as u64) as usize]
            }
        };
        if let (Some(x), true) = (&deal, d.pick(6) > 0) {
            u = x.p[match kind {
                3..=5 | 8 => 1,
                12 | 13 => 2,
                14.. if x.state == 1 => 1,
                _ => 0,
            }];
        }
        let is = |i: usize| deal.as_ref().is_some_and(|x| x.p[i] == u);
        let state = deal.as_ref().map_or(9, |x| x.state);
        // how it ends, if it does: what the seller gets
        let mut end: Option<u64> = None;
        let (method, input, value, want) = match kind {
            0..=2 => {
                let p = match d.pick(4) {
                    0 => [u, d.pick(3) as usize, d.pick(3) as usize],
                    1 => [u, (u + 2) % 3, (u + 1) % 3],
                    _ => [u, (u + 1) % 3, (u + 2) % 3],
                };
                let x = D {
                    tok: d.pick(2) == 1,
                    p,
                    amount: 1 + d.pick(900),
                    deadline: h + d.pick(70),
                    judge: d.pick(40),
                    state: 0,
                    until: 0,
                };
                let ok = x.p[0] != x.p[1]
                    && x.p[1] != x.p[2]
                    && x.p[0] != x.p[2]
                    && x.deadline > h
                    && x.judge > 0;
                let what = if x.tok { tok } else { COINS };
                let input = [
                    args(&[&what], &[x.amount]),
                    args(
                        &[&who[x.p[1]], &who[x.p[2]], &TERMS],
                        &[x.deadline, x.judge],
                    ),
                ]
                .concat();
                let value = if x.tok { 0 } else { x.amount };
                if ok {
                    if x.tok {
                        have[u] -= x.amount as i64
                    } else {
                        coin[u] -= x.amount as i64
                    }
                    deals.insert(next, x);
                    next += 1;
                }
                ("open", input, value, ok)
            }
            3..=5 => {
                let ok = is(1) && state == 0 && h < deal.as_ref().unwrap().deadline;
                let input = if deal.is_some() {
                    agree(&n, &e, id)
                } else {
                    [u64le(id), vec![0; 32]].concat()
                };
                if ok {
                    deals.get_mut(&id).unwrap().state = 1;
                }
                ("accept", input, 0, ok)
            }
            6 => {
                let ok = is(0) && state == 0;
                end = ok.then_some(0);
                ("cancel", u64le(id), 0, ok)
            }
            7 => {
                let ok = is(0) && (state == 1 || state == 2);
                end = ok.then(|| deal.as_ref().unwrap().amount);
                ("release", u64le(id), 0, ok)
            }
            8 => {
                let ok = is(1);
                end = ok.then_some(0);
                ("refund", u64le(id), 0, ok)
            }
            9..=11 => {
                let ok = is(0) && state == 1 && h < deal.as_ref().unwrap().deadline;
                if ok {
                    let x = deals.get_mut(&id).unwrap();
                    (x.state, x.until) = (2, h + x.judge);
                }
                ("dispute", u64le(id), 0, ok)
            }
            12 | 13 => {
                let part = d.pick(1_000);
                let ok = is(2)
                    && state == 2
                    && h < deal.as_ref().unwrap().until
                    && part <= deal.as_ref().unwrap().amount;
                end = ok.then_some(part);
                ("decide", args(&[], &[id, part]), 0, ok)
            }
            _ => {
                let late = deal.as_ref();
                let ok = is(1) && state == 1 && h >= late.unwrap().deadline
                    || is(0) && state == 2 && h >= late.unwrap().until;
                end = ok.then(|| if state == 1 { late.unwrap().amount } else { 0 });
                ("claim", u64le(id), 0, ok)
            }
        };
        if let Some(part) = end {
            let x = deals.remove(&id).unwrap();
            let to = if x.tok { &mut have } else { &mut coin };
            to[x.p[1]] += part as i64;
            to[x.p[0]] += (x.amount - part) as i64;
        }
        let r = n.call(u, &e, method, &input, value);
        assert_eq!(r.ok, want, "step {step}: {method} {id} by {u}: {}", r.error);
        if r.ok {
            *yes.entry(method).or_insert(0) += 1
        } else {
            no += 1
        }
        coin[u] -= FEE as i64;
        for i in 0..3 {
            assert_eq!(
                n.balance(&who[i]) as i64,
                coins[i] as i64 + coin[i],
                "step {step}: coins of {i}"
            );
            assert_eq!(
                n.view_u64(&tok, "balance_of", &who[i]) as i64,
                have[i],
                "step {step}"
            );
        }
        let worth = |t| -> u64 {
            deals
                .values()
                .filter(|x| x.tok == t)
                .map(|x| x.amount)
                .sum()
        };
        assert_eq!(n.balance(&e), worth(false), "step {step}");
        assert_eq!(
            n.view_u64(&tok, "balance_of", &e),
            worth(true),
            "step {step}"
        );
        for (id, x) in &deals {
            let v = n.view(&e, "deal", &u64le(*id)).ret;
            let t = [x.amount, x.deadline, x.judge, x.state, x.until];
            assert_eq!(v[192..], args(&[], &t), "step {step}, deal {id}");
        }
    }
    println!(
        "{yes:?} done, {no} refused, {next} deals, {} still open",
        deals.len()
    );
    for (m, least) in [
        ("open", 80),
        ("accept", 50),
        ("cancel", 5),
        ("release", 10),
        ("refund", 10),
        ("dispute", 20),
        ("decide", 5),
        ("claim", 5),
    ] {
        assert!(yes.get(m).copied().unwrap_or(0) >= least, "{m}: {yes:?}");
    }
    assert!(no > 200);
}

// ---------- collection ----------

fn collection(n: &mut Net, most: u64) -> Address {
    let (t, r) = n.deploy(
        0,
        COLLECTION,
        &[u64le(most), b"BIRD Hundred Birds".to_vec()].concat(),
    );
    assert!(r.ok, "{}", r.error);
    t
}
const NOT_YOURS: &str = "it belongs to somebody else";
fn new_item(to: &Address, link: &str) -> Vec<u8> {
    [args(&[to, &sha3(link.as_bytes())], &[]), link.into()].concat()
}
fn items(n: &Net, t: &Address, who: &Address) -> Vec<u64> {
    let v = n.view(t, "items_of", &args(&[who], &[0])).ret;
    let v: Vec<u64> = v.chunks(8).map(num).collect();
    assert_eq!(v[0], v.len() as u64 - 1);
    v[1..].to_vec()
}

#[test]
fn collection_items_exist_once() {
    let mut n = Net::new(3);
    let t = collection(&mut n, 3);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    for (m, want) in [
        ("standard", &b"QNS-1"[..]),
        ("symbol", b"BIRD"),
        ("name", b"Hundred Birds"),
        ("owner", &a),
        ("most", &u64le(3)),
        ("total_supply", &u64le(0)),
        ("made", &u64le(0)),
    ] {
        assert_eq!(n.view(&t, m, b"").ret, want, "{m}");
    }
    let link = "https://example.org/0.png";
    let r = done(&mut n, 0, &t, "mint", &new_item(&b, link));
    assert_eq!(num(&r.ret), 0);
    assert_eq!(r.events[0].topic, b"Moved");
    assert_eq!(r.events[0].data, args(&[&[0; 32], &b], &[0]));
    assert_eq!(n.view(&t, "owner_of", &u64le(0)).ret, b);
    let v = n.view(&t, "item", &u64le(0)).ret;
    assert_eq!(
        v,
        [
            args(&[&b, &[0; 32], &sha3(link.as_bytes())], &[]),
            link.into()
        ]
        .concat()
    );
    // not the owner of the collection
    let why = "only the owner can do this";
    refused(&mut n, 1, &t, "mint", &new_item(&b, ""), 0, why);
    refused(&mut n, 1, &t, "set_owner", &b, 0, why);
    done(&mut n, 0, &t, "mint", &new_item(&b, ""));
    // who has it gives it away; nobody else can, not even the owner of the collection
    for u in [0, 2] {
        refused(&mut n, u, &t, "transfer", &args(&[&c], &[0]), 0, NOT_YOURS);
        refused(&mut n, u, &t, "burn", &u64le(0), 0, NOT_YOURS);
        refused(&mut n, u, &t, "approve", &args(&[&c], &[0]), 0, NOT_YOURS);
    }
    for (input, why) in [
        (
            args(&[&[0; 32]], &[0]),
            "the zero address cannot have items",
        ),
        (
            args(&[&t], &[0]),
            "the collection cannot have its own items",
        ),
        (args(&[&b], &[0]), "it is there already"),
        (args(&[&c], &[2]), "no such item"),
        (args(&[&c], &[0, 0]), "unexpected extra input"),
        (c.to_vec(), "input too short"),
    ] {
        refused(&mut n, 1, &t, "transfer", &input, 0, why);
    }
    let r = done(&mut n, 1, &t, "transfer", &args(&[&c], &[0]));
    assert_eq!(r.events[0].data, args(&[&b, &c], &[0]));
    assert_eq!((items(&n, &t, &b), items(&n, &t, &c)), (vec![1], vec![0]));
    refused(&mut n, 1, &t, "transfer", &args(&[&a], &[0]), 0, NOT_YOURS);
    // destroyed ones count: there are never more than were promised
    done(&mut n, 2, &t, "burn", &u64le(0));
    assert_eq!(n.view_u64(&t, "total_supply", b""), 1);
    let gone = "no such item";
    for m in ["owner_of", "item"] {
        assert_eq!(n.view(&t, m, &u64le(0)).error, format!("abort: {gone}"));
    }
    refused(&mut n, 2, &t, "transfer", &args(&[&b], &[0]), 0, gone);
    refused(&mut n, 2, &t, "burn", &u64le(0), 0, gone);
    let r = done(&mut n, 0, &t, "mint", &new_item(&a, "x"));
    assert_eq!(num(&r.ret), 2, "ids are never used twice");
    let why = "all items of this collection were made";
    refused(&mut n, 0, &t, "mint", &new_item(&a, "y"), 0, why);
}

#[test]
fn collection_permission_is_for_one_item_and_one_owner() {
    let mut n = Net::new(3);
    let t = collection(&mut n, 9);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    for _ in 0..3 {
        done(&mut n, 0, &t, "mint", &new_item(&a, ""));
    }
    let not = "the owner has not allowed you to move it";
    let go = |from: &Address, to: &Address, id| args(&[from, to], &[id]);
    refused(&mut n, 1, &t, "transfer_from", &go(&a, &b, 1), 0, not);
    let why = "you need no permission from yourself";
    refused(&mut n, 0, &t, "approve", &args(&[&a], &[1]), 0, why);
    refused(
        &mut n,
        0,
        &t,
        "approve",
        &args(&[&b], &[7]),
        0,
        "no such item",
    );
    let r = done(&mut n, 0, &t, "approve", &args(&[&b], &[1]));
    assert_eq!(r.events[0].topic, b"Allowed");
    assert_eq!(n.view(&t, "item", &u64le(1)).ret[32..64], b);
    // not another item, not another person, not from another person
    refused(&mut n, 1, &t, "transfer_from", &go(&a, &b, 0), 0, not);
    refused(&mut n, 2, &t, "transfer_from", &go(&a, &c, 1), 0, not);
    refused(&mut n, 0, &t, "transfer_from", &go(&a, &c, 1), 0, not);
    refused(&mut n, 1, &t, "transfer_from", &go(&c, &b, 1), 0, NOT_YOURS);
    // taken back
    done(&mut n, 0, &t, "approve", &args(&[&[0; 32]], &[1]));
    refused(&mut n, 1, &t, "transfer_from", &go(&a, &b, 1), 0, not);
    // used once; the next owner has not allowed anything
    done(&mut n, 0, &t, "approve", &args(&[&b], &[1]));
    done(&mut n, 1, &t, "transfer_from", &go(&a, &c, 1));
    assert_eq!(items(&n, &t, &c), [1]);
    refused(&mut n, 1, &t, "transfer_from", &go(&c, &b, 1), 0, not);
    // also gone when the owner gives it away in between
    done(&mut n, 0, &t, "approve", &args(&[&b], &[2]));
    done(&mut n, 0, &t, "transfer", &args(&[&c], &[2]));
    refused(&mut n, 1, &t, "transfer_from", &go(&c, &b, 2), 0, not);
    // and when the item comes back
    done(&mut n, 2, &t, "transfer", &args(&[&a], &[2]));
    refused(&mut n, 1, &t, "transfer_from", &go(&a, &b, 2), 0, not);
}

#[test]
fn collection_refuses_what_makes_no_sense() {
    let mut n = Net::new(3);
    let a = n.addr(0);
    let sym = "symbol must be 1-10 of A-Z and 0-9";
    let name = "name must be 1-32 bytes of printable text";
    for (most, text, why) in [
        (1, "BIRD", "give the symbol, a space and the name"),
        (1, "bird Birds", sym),
        (1, " Birds", sym),
        (1, "BIRDSBIRDSB Birds", sym),
        (1, "BIRD ", name),
        (1, "BIRD Bi\nrds", name),
        (1, "BIRD Bi\u{202e}rds", name),
        (1, "BIRD Birds\u{200b}", name),
        (1, "BIRD 123456789012345678901234567890123", name),
        (0, "BIRD Birds", "a collection needs at least one item"),
    ] {
        let (_, r) = n.deploy(0, COLLECTION, &[u64le(most), text.into()].concat());
        assert_eq!(r.error, format!("abort: {why}"), "{text}");
    }
    let t = collection(&mut n, 9);
    let link = "a link has at most 200 ASCII characters and no spaces";
    for bad in ["a b", "a\n", "caf\u{e9}", &"x".repeat(201)] {
        refused(&mut n, 0, &t, "mint", &new_item(&a, bad), 0, link);
    }
    done(&mut n, 0, &t, "mint", &new_item(&a, &"x".repeat(200)));
    refused(&mut n, 0, &t, "mint", &a, 0, "input too short");
    let zero = "the zero address cannot have items";
    refused(&mut n, 0, &t, "mint", &new_item(&[0; 32], ""), 0, zero);
    let zero = "the zero address cannot be the owner";
    refused(&mut n, 0, &t, "set_owner", &[0; 32], 0, zero);
    // coins sent by mistake would be lost
    let none = "this call takes no coins";
    let (b, me) = (n.addr(1), args(&[&a, &n.addr(1)], &[0]));
    for (m, input) in [
        ("mint", new_item(&a, "")),
        ("transfer", args(&[&b], &[0])),
        ("approve", args(&[&b], &[0])),
        ("transfer_from", me),
        ("burn", u64le(0)),
        ("set_owner", b.to_vec()),
    ] {
        refused(&mut n, 0, &t, m, &input, 5, none);
    }
    // the right to make new ones given up for good
    done(&mut n, 0, &t, "set_owner", b"");
    assert!(n.view(&t, "owner", b"").ret.is_empty());
    let why = "only the owner can do this";
    refused(&mut n, 0, &t, "mint", &new_item(&a, ""), 0, why);
    refused(&mut n, 0, &t, "set_owner", &a, 0, why);
}

/// 600 random calls by three people, against a model: who has what, who may move what, and the lists without a gap or a double.
#[test]
fn collection_random_use_matches_the_model() {
    let mut d = Dice(777);
    let mut n = Net::new(3);
    let t = collection(&mut n, 100);
    let who: Vec<Address> = (0..3).map(|i| n.addr(i)).collect();
    let mut model: BTreeMap<u64, (usize, Option<usize>)> = BTreeMap::new();
    let (mut next, mut yes, mut no) = (0u64, BTreeMap::new(), 0);
    for step in 0..600 {
        let (u, x, y) = (d.pick(3) as usize, d.pick(3) as usize, d.pick(3) as usize);
        let id = d.pick(next + 1);
        let it = model.get(&id).copied();
        let (method, input, ok) = match d.pick(10) {
            0 | 1 => {
                let ok = u == 0 && next < 100;
                if ok {
                    model.insert(next, (x, None));
                    next += 1;
                }
                ("mint", new_item(&who[x], &format!("n{step}")), ok)
            }
            2..=4 => {
                let ok = it.is_some_and(|i| i.0 == u) && x != u;
                if ok {
                    model.insert(id, (x, None));
                }
                ("transfer", args(&[&who[x]], &[id]), ok)
            }
            5 | 6 => {
                let ok = it.is_some_and(|i| i.0 == u) && x != u;
                if ok {
                    model.get_mut(&id).unwrap().1 = Some(x);
                }
                ("approve", args(&[&who[x]], &[id]), ok)
            }
            7 | 8 => {
                // mostly an item somebody was allowed to move
                let open = model.iter().find(|(_, i)| i.1.is_some());
                let (id, from, by) = match (open, d.pick(3)) {
                    (Some((id, i)), 1..) => (*id, i.0, i.1.unwrap()),
                    _ => (id, y, u),
                };
                let ok = model.get(&id) == Some(&(from, Some(by))) && x != from;
                if ok {
                    model.insert(id, (x, None));
                }
                let r = n.call(
                    by,
                    &t,
                    "transfer_from",
                    &args(&[&who[from], &who[x]], &[id]),
                    0,
                );
                assert_eq!(r.ok, ok, "step {step}: {}", r.error);
                *yes.entry("transfer_from").or_insert(0) += ok as u32;
                continue;
            }
            _ => {
                let ok = it.is_some_and(|i| i.0 == u);
                if ok {
                    model.remove(&id);
                }
                ("burn", u64le(id), ok)
            }
        };
        let r = n.call(u, &t, method, &input, 0);
        assert_eq!(r.ok, ok, "step {step}: {method} {id}: {}", r.error);
        *yes.entry(method).or_insert(0) += ok as u32;
        no += !ok as u32;
        assert_eq!(n.view_u64(&t, "total_supply", b""), model.len() as u64);
        for (i, a) in who.iter().enumerate() {
            let mut list = Vec::new();
            loop {
                let v = n
                    .view(&t, "items_of", &args(&[a], &[list.len() as u64]))
                    .ret;
                if v.len() == 8 {
                    assert_eq!(num(&v), list.len() as u64);
                    break;
                }
                list.extend(v[8..].chunks(8).map(num));
            }
            list.sort();
            let want: Vec<u64> = model
                .iter()
                .filter(|(_, m)| m.0 == i)
                .map(|(id, _)| *id)
                .collect();
            assert_eq!(list, want, "step {step}: items of {i}");
        }
        for (id, m) in &model {
            let v = n.view(&t, "item", &u64le(*id)).ret;
            assert_eq!(v[..32], who[m.0]);
            assert_eq!(v[32..64], m.1.map_or([0; 32], |i| who[i]));
        }
    }
    // nothing is left behind of what was destroyed: three things per item, one count and one list entry per owner, 5 of the collection
    let st = &n.c.state.v3.storage[&t];
    let allowed = model.values().filter(|m| m.1.is_some()).count();
    let owners = (0..3).filter(|i| model.values().any(|m| m.0 == *i)).count();
    assert_eq!(st.len(), model.len() * 3 + allowed + owners + 6);
    println!(
        "{yes:?} done, {no} refused, {} of {next} items left",
        model.len()
    );
    for (m, least) in [
        ("mint", 30),
        ("transfer", 15),
        ("approve", 10),
        ("transfer_from", 10),
        ("burn", 10),
    ] {
        assert!(yes[m] >= least, "{m}: {yes:?}");
    }
}

// ---------- exchange ----------

const ANY: u64 = u64::MAX;
/// It is larger than the others and asks both tokens: more gas than the tests here usually buy.
fn deploy_x(n: &mut Net, input: &[u8]) -> (Address, Receipt) {
    n.deploy_with(0, EXCHANGE, input, 3_000_000)
}
fn market(n: &mut Net, a: &Address, b: &Address) -> Address {
    let (t, r) = deploy_x(n, &[&args(&[a, b], &[])[..], b"LP Pool share"].concat());
    assert!(r.ok, "{}", r.error);
    t
}
/// A in the pool, B in the pool, shares
fn state(n: &Net, x: &Address) -> [u64; 3] {
    let v = n.view(x, "pool", b"").ret;
    [num(&v[64..72]), num(&v[72..80]), num(&v[80..88])]
}
/// Two tokens, 10 billion of each with alice, 1 billion of each with bob and carol, all of it allowed to the exchange.
fn two_tokens(n: &mut Net) -> (Address, Address, Address) {
    let (p, q) = (token(n, 12_000_000_000), token(n, 12_000_000_000));
    let x = market(n, &p, &q);
    for t in [&p, &q] {
        for u in 1..3 {
            let to = n.addr(u);
            done(n, 0, t, "transfer", &args(&[&to], &[1_000_000_000]));
        }
        for u in 0..3 {
            done(n, u, t, "approve", &args(&[&x], &[0, u64::MAX]));
        }
    }
    (p, q, x)
}
fn tokens(n: &Net, t: &Address, u: usize) -> u64 {
    n.view_u64(t, "balance_of", &n.addr(u))
}

#[test]
fn exchange_known_numbers() {
    let mut n = Net::new(3);
    let (p, q, x) = two_tokens(&mut n);
    let empty = n.view(&x, "quote", &args(&[], &[0, 5]));
    assert_eq!(empty.error, "abort: the pool is empty");
    let why = "the pool is empty";
    refused(&mut n, 1, &x, "swap", &args(&[], &[0, 5, 0, ANY]), 0, why);
    // the first one sets the price; root(10^6 * 5*10^6) = 2236067.97, 1,000 of which nobody gets
    let r = done(
        &mut n,
        0,
        &x,
        "add",
        &args(&[], &[1_000_000, 5_000_000, 0, ANY]),
    );
    assert_eq!(r.ret, args(&[], &[1_000_000, 5_000_000, 2_235_067]));
    assert_eq!(state(&n, &x), [1_000_000, 5_000_000, 2_236_067]);
    assert_eq!(tokens(&n, &x, 0), 2_235_067);
    assert_eq!(n.view(&x, "standard", b"").ret, b"QTS-1");
    assert_eq!(n.view(&x, "symbol", b"").ret, b"LP");
    // 1,000 of A: 3 stay as the fee, 997 buy floor(997 * 5,000,000 / 1,000,997) = 4,980
    assert_eq!(
        num(&n.view(&x, "quote", &args(&[], &[0, 1_000])).ret),
        4_980
    );
    let why = "less than you asked for";
    refused(
        &mut n,
        1,
        &x,
        "swap",
        &args(&[], &[0, 1_000, 4_981, ANY]),
        0,
        why,
    );
    let r = done(&mut n, 1, &x, "swap", &args(&[], &[0, 1_000, 4_980, ANY]));
    assert_eq!(num(&r.ret), 4_980);
    assert_eq!(state(&n, &x), [1_001_000, 4_995_020, 2_236_067]);
    assert_eq!(tokens(&n, &p, 1), 1_000_000_000 - 1_000);
    assert_eq!(tokens(&n, &q, 1), 1_000_000_000 + 4_980);
    // and back: 15 stay (14.94 rounded up), 4,965 buy floor(4,965 * 1,001,000 / 4,999,985) = 993
    let r = done(&mut n, 1, &x, "swap", &args(&[], &[1, 4_980, 0, ANY]));
    assert_eq!(num(&r.ret), 993, "there and back costs a little");
    // a second one gives in the pool's proportion, rounded up: never more than they said, never better than those before
    let [a, b, s] = state(&n, &x);
    let r = done(
        &mut n,
        2,
        &x,
        "add",
        &args(&[], &[10_000, 1_000_000, 0, ANY]),
    );
    let new = 10_000 * s / a;
    let up = |x: u64, y: u64, z: u64| (x as u128 * y as u128).div_ceil(z as u128) as u64;
    assert_eq!(r.ret, args(&[], &[up(new, a, s), up(new, b, s), new]));
    assert_eq!(r.events.last().unwrap().topic, b"Added");
    // out again: not more than was put in
    let r = done(&mut n, 2, &x, "take_out", &args(&[], &[new, 0, 0, ANY]));
    let (got_a, got_b) = (num(&r.ret[..8]), num(&r.ret[8..]));
    assert!(got_a <= up(new, a, s) && got_b <= up(new, b, s));
    assert!(got_a + 2 >= up(new, a, s) && got_b + 2 >= up(new, b, s));
    assert_eq!(tokens(&n, &x, 2), 0);
    // everybody leaves: what the 1,000 shares of nobody are worth stays, and the pool goes on working
    let all = tokens(&n, &x, 0);
    done(&mut n, 0, &x, "take_out", &args(&[], &[all, 0, 0, ANY]));
    let [a, b, s] = state(&n, &x);
    assert!(s == 1_000 && a > 0 && b > 0, "{a} {b} {s}");
    done(
        &mut n,
        1,
        &x,
        "add",
        &args(&[], &[1_000_000, 9_000_000, 0, ANY]),
    );
    done(&mut n, 1, &x, "swap", &args(&[], &[1, 70_000, 0, ANY]));
    for t in 0..2 {
        assert_eq!(n.view_u64([&p, &q][t], "balance_of", &x), state(&n, &x)[t]);
    }
}

#[test]
fn exchange_with_coins() {
    let mut n = Net::new(3);
    let tok = token(&mut n, 1_000_000);
    for coins_first in [true, false] {
        let (a, b) = if coins_first {
            (COINS, tok)
        } else {
            (tok, COINS)
        };
        let x = market(&mut n, &a, &b);
        let order = |coins: u64, toks: u64| {
            if coins_first {
                [coins, toks]
            } else {
                [toks, coins]
            }
        };
        let (c, t) = if coins_first { (0u64, 1u64) } else { (1, 0) };
        done(&mut n, 0, &tok, "approve", &args(&[&x], &[0, 500_000]));
        let [m0, m1] = order(20_000, 80_000);
        let fill = args(&[], &[m0, m1, 0, ANY]);
        let why = "send exactly the most you give with the call";
        for wrong in [0, 19_999, 20_001] {
            refused(&mut n, 0, &x, "add", &fill, wrong, why);
        }
        let r = n.call(0, &x, "add", &fill, 20_000);
        assert!(r.ok, "{}", r.error);
        assert_eq!(
            (n.balance(&x), n.view_u64(&tok, "balance_of", &x)),
            (20_000, 80_000)
        );
        // too many coins for the tokens: the rest comes back
        let [m0, m1] = order(9_000, 4_000);
        let had = n.balance(&n.addr(0));
        let r = n.call(0, &x, "add", &args(&[], &[m0, m1, 0, ANY]), 9_000);
        assert!(r.ok, "{}", r.error);
        assert_eq!(n.balance(&n.addr(0)), had - 1_000 - FEE);
        assert_eq!(n.balance(&x), 21_000);
        // buy tokens with coins
        let buy = args(&[], &[c, 1_000, 0, ANY]);
        let want = num(&n.view(&x, "quote", &args(&[], &[c, 1_000])).ret);
        let why = "send exactly the amount with the call";
        refused(&mut n, 1, &x, "swap", &buy, 999, why);
        refused(&mut n, 1, &x, "swap", &buy, 0, why);
        let before = tokens(&n, &tok, 1);
        let r = n.call(1, &x, "swap", &buy, 1_000);
        assert!(r.ok, "{}", r.error);
        assert_eq!((num(&r.ret), tokens(&n, &tok, 1) - before), (want, want));
        // and tokens back into coins
        done(&mut n, 1, &tok, "approve", &args(&[&x], &[0, want]));
        let sell = args(&[], &[t, want, 0, ANY]);
        refused(&mut n, 1, &x, "swap", &sell, 1, "this call takes no coins");
        let had = n.balance(&n.addr(1));
        let r = done(&mut n, 1, &x, "swap", &sell);
        assert_eq!(n.balance(&n.addr(1)), had + num(&r.ret) - FEE);
        assert!(num(&r.ret) < 1_000);
        assert_eq!(n.balance(&x), state(&n, &x)[c as usize]);
        // an ordinary payment does not move the price
        let price = n.view(&x, "quote", &args(&[], &[c, 1_000])).ret;
        pay(&mut n, 2, &x, 50_000);
        assert_eq!(n.view(&x, "quote", &args(&[], &[c, 1_000])).ret, price);
        let shares = tokens(&n, &x, 0);
        let r = done(&mut n, 0, &x, "take_out", &args(&[], &[shares, 0, 0, ANY]));
        assert!(num(&r.ret[c as usize * 8..][..8]) <= 21_010);
    }
}

#[test]
fn exchange_refuses_what_makes_no_sense() {
    let mut n = Net::new(3);
    let (p, q, x) = two_tokens(&mut n);
    let init = |a: &Address, b: &Address, t: &str| [&args(&[a, b], &[])[..], t.as_bytes()].concat();
    let no = "this contract does not answer like a token";
    for (input, why) in [
        (init(&p, &p, "LP Pool"), "the two sides must be different"),
        (
            init(&COINS, &COINS, "LP Pool"),
            "the two sides must be different",
        ),
        (init(&p, &[5; 32], "LP Pool"), no),
        (init(&n.addr(1), &q, "LP Pool"), no),
        (init(&p, &q, "LP"), "give the symbol, a space and the name"),
        (
            init(&p, &q, "lp Pool"),
            "symbol must be 1-10 of A-Z and 0-9",
        ),
        (p.to_vec(), "input too short"),
    ] {
        let (_, r) = deploy_x(&mut n, &input);
        assert_eq!(r.error, format!("abort: {why}"));
    }
    let zero = "amount must be above zero";
    let large = "the numbers are too large";
    let less = "less than you asked for";
    let few = "fewer shares than you asked for";
    let late = "too late: the order was only good until an earlier block";
    let add = |a, b, s, u| args(&[], &[a, b, s, u]);
    refused(&mut n, 0, &x, "add", &add(0, 5, 0, ANY), 0, zero);
    refused(&mut n, 0, &x, "add", &add(5, 0, 0, ANY), 0, zero);
    refused(
        &mut n,
        0,
        &x,
        "add",
        &add(1_000, 1_000, 0, ANY),
        0,
        "too little for a new pool",
    );
    refused(&mut n, 0, &x, "add", &add(2_000, 2_000, 1_001, ANY), 0, few);
    refused(
        &mut n,
        0,
        &x,
        "add",
        &add(2_000, 2_000, 0, ANY),
        1,
        "this call takes no coins",
    );
    done(&mut n, 0, &x, "add", &add(3_000_000, 1_000_000, 0, ANY));
    let now = n.c.height();
    refused(&mut n, 1, &x, "add", &add(9, 9, 0, now), 0, late);
    refused(&mut n, 1, &x, "swap", &add(0, 9, 0, now), 0, late);
    refused(&mut n, 0, &x, "take_out", &add(9, 0, 0, now), 0, late);
    refused(
        &mut n,
        1,
        &x,
        "swap",
        &add(2, 9, 0, ANY),
        0,
        "the side must be 0 or 1",
    );
    refused(
        &mut n,
        1,
        &x,
        "swap",
        &add(ANY, 9, 0, ANY),
        0,
        "the side must be 0 or 1",
    );
    refused(&mut n, 1, &x, "swap", &add(0, 0, 0, ANY), 0, zero);
    refused(&mut n, 1, &x, "swap", &add(0, 1, 0, ANY), 0, less); // all of it would be the fee
    refused(&mut n, 1, &x, "swap", &add(0, ANY, 0, ANY), 0, large);
    refused(
        &mut n,
        1,
        &x,
        "swap",
        &add(0, 9, 0, ANY)[..31],
        0,
        "input too short",
    );
    // more than the caller has
    let sorry = "the token refused: approve this contract first";
    refused(
        &mut n,
        1,
        &x,
        "swap",
        &add(0, 2_000_000_000, 0, ANY),
        0,
        sorry,
    );
    refused(&mut n, 1, &x, "add", &add(1, 1, 0, ANY), 0, few);
    refused(&mut n, 0, &x, "take_out", &add(0, 0, 0, ANY), 0, zero);
    refused(
        &mut n,
        0,
        &x,
        "take_out",
        &add(1, 0, 0, ANY),
        0,
        "too few shares to be worth anything",
    );
    refused(
        &mut n,
        1,
        &x,
        "take_out",
        &add(10, 0, 0, ANY),
        0,
        "insufficient token balance",
    );
    refused(
        &mut n,
        0,
        &x,
        "take_out",
        &add(1_000, 1_733, 0, ANY),
        0,
        less,
    );
    refused(&mut n, 0, &x, "take_out", &add(1_000, 0, 578, ANY), 0, less);
    // good in the last block it names
    let next = n.c.height() + 1;
    done(&mut n, 0, &x, "take_out", &add(1_000, 1_732, 577, next));
    // nobody can make shares, and the 1,000 of nobody stay
    for m in ["mint", "burn"] {
        assert!(!n.call(0, &x, m, &args(&[&n.addr(0)], &[5]), 0).ok);
    }
    assert_eq!(
        n.view_u64(&x, "balance_of", b"nobody-has-these-exchange-shares"),
        1_000
    );
    // a token that keeps a part for itself
    let greedy = greedy_token(&mut n);
    let y = market(&mut n, &greedy, &q);
    done(&mut n, 0, &q, "approve", &args(&[&y], &[0, 50_000]));
    let why = "the token did not deliver the whole amount";
    refused(&mut n, 0, &y, "add", &add(5_000, 5_000, 0, ANY), 0, why);
}

/// The first one fills the pool with next to nothing, then gives it a lot, so that one share is worth a fortune and everybody after loses by
/// rounding. Here it costs the attacker far more than the victim.
#[test]
fn exchange_first_one_cannot_rob_the_second() {
    let mut n = Net::new(3);
    let (p, q, x) = two_tokens(&mut n);
    done(&mut n, 0, &x, "add", &args(&[], &[1_001, 1_001, 0, ANY]));
    assert_eq!(tokens(&n, &x, 0), 1);
    // tokens sent by hand change nothing
    done(&mut n, 0, &p, "transfer", &args(&[&x], &[1_000_000]));
    done(&mut n, 0, &q, "transfer", &args(&[&x], &[1_000_000]));
    assert_eq!(state(&n, &x), [1_001; 3]);
    // through swaps back and forth the pool does grow, by the fees
    for _ in 0..5 {
        done(&mut n, 0, &x, "swap", &args(&[], &[0, 10_000_000, 0, ANY]));
        done(&mut n, 0, &x, "swap", &args(&[], &[1, 10_000_000, 0, ANY]));
    }
    let [a, b, s] = state(&n, &x);
    println!("one share is now worth {} and {}", a / s, b / s);
    let r = done(
        &mut n,
        1,
        &x,
        "add",
        &args(&[], &[100_000_000, 100_000_000, 0, ANY]),
    );
    let (put, new) = ([num(&r.ret[..8]), num(&r.ret[8..16])], num(&r.ret[16..]));
    let r = done(&mut n, 1, &x, "take_out", &args(&[], &[new, 0, 0, ANY]));
    // the victim loses at most what one unit of each side is
    assert!(num(&r.ret[..8]) + 1 >= put[0] && num(&r.ret[8..]) + 1 >= put[1]);
}

/// The largest numbers there are: right or refused, never wrong.
#[test]
fn exchange_with_huge_numbers() {
    let mut n = Net::new(3);
    let (p, q) = (token(&mut n, u64::MAX), token(&mut n, u64::MAX));
    let x = market(&mut n, &p, &q);
    for t in [&p, &q] {
        done(&mut n, 0, t, "approve", &args(&[&x], &[0, u64::MAX]));
    }
    let big = u64::MAX - 10_000_000;
    let r = done(&mut n, 0, &x, "add", &args(&[], &[big, big, 0, ANY]));
    assert_eq!(
        num(&r.ret[16..]),
        big - 1_000,
        "the root of a square is exact"
    );
    for give in [0, 1] {
        let was = state(&n, &x);
        let r = done(
            &mut n,
            0,
            &x,
            "swap",
            &args(&[], &[give, 10_000_000, 0, ANY]),
        );
        let (is, i) = (state(&n, &x), give as usize);
        // both sides are nearly the same, so it pays what came in without the fee, less one for rounding at most
        assert!((9_969_999..=9_970_001).contains(&num(&r.ret)));
        assert_eq!(is[i] - was[i], 10_000_000);
        assert_eq!(was[1 - i] - is[1 - i], num(&r.ret));
        let why = "the numbers are too large";
        let too_much = args(&[], &[give, 40_000_000, 0, ANY]);
        refused(&mut n, 0, &x, "swap", &too_much, 0, why);
    }
    // one unit against all there is: the price is what it is, and the pool is never empty
    let y = market(&mut n, &p, &q);
    for t in [&p, &q] {
        done(&mut n, 0, t, "approve", &args(&[&y], &[0, u64::MAX]));
    }
    let r = done(&mut n, 0, &x, "take_out", &args(&[], &[big / 2, 0, 0, ANY]));
    let half = num(&r.ret[..8]);
    done(&mut n, 0, &y, "add", &args(&[], &[1, half, 0, ANY]));
    let r = done(&mut n, 0, &y, "swap", &args(&[], &[0, half / 2, 0, ANY]));
    let [a, b, _] = state(&n, &y);
    assert!(num(&r.ret) < half && a == half / 2 + 1 && b >= 1, "{a} {b}");
}

/// 600 random calls by three people against a model that computes in another way. After each: every balance, the pool holds what it says, a trade
/// never makes the product smaller, and a share is never worth less than before.
#[test]
fn exchange_random_use_matches_the_model() {
    let mut d = Dice(31337);
    let mut n = Net::new(3);
    let (p, q, x) = two_tokens(&mut n);
    let mut have = [[0u64; 3]; 3]; // tokens p and q, shares; by person
    for (u, h) in have.iter_mut().enumerate() {
        *h = [tokens(&n, &p, u), tokens(&n, &q, u), 0];
    }
    let (mut pool, mut all) = ([0u64; 2], 0u64);
    let (mut yes, mut no) = (BTreeMap::new(), 0);
    let mul = |a: u64, b: u64| a as u128 * b as u128;
    for step in 0..600 {
        let u = d.pick(3) as usize;
        let size = 10u64.pow(1 + d.pick(9) as u32);
        let (was, was_all) = (pool, all);
        let (method, input, want) = match d.pick(8) {
            0 | 1 => {
                let most = [1 + d.pick(size), 1 + d.pick(size)];
                let (new, put) = if all == 0 {
                    // the root by trying bits, from the top
                    let mut r = 0u64;
                    for bit in (0..64).rev() {
                        let t = r | 1 << bit;
                        if mul(t, t) <= mul(most[0], most[1]) {
                            r = t
                        }
                    }
                    (r.saturating_sub(1_000), most)
                } else {
                    let s = (0..2).map(|i| mul(most[i], all) / pool[i] as u128).min();
                    let s = s.unwrap() as u64;
                    // the smallest amount that is worth the shares
                    (
                        s,
                        [0, 1].map(|i| {
                            let y = (mul(s, pool[i]) / all as u128) as u64;
                            if mul(y, all) < mul(s, pool[i]) {
                                y + 1
                            } else {
                                y
                            }
                        }),
                    )
                };
                let ok = new > 0 && have[u][0] >= put[0] && have[u][1] >= put[1];
                if ok {
                    all += new + if all == 0 { 1_000 } else { 0 };
                    have[u][2] += new;
                    for i in 0..2 {
                        have[u][i] -= put[i];
                        pool[i] += put[i];
                    }
                }
                ("add", args(&[], &[most[0], most[1], 0, ANY]), ok)
            }
            2 | 3 => {
                let mine = have[u][2];
                let s = if d.pick(3) == 0 {
                    mine + d.pick(2)
                } else {
                    d.pick(mine + 2)
                };
                let out = [0, 1].map(|i| {
                    if all == 0 {
                        0
                    } else {
                        (mul(s, pool[i]) / all as u128) as u64
                    }
                });
                let ok = s > 0 && s <= mine && out[0] > 0 && out[1] > 0;
                if ok {
                    all -= s;
                    have[u][2] -= s;
                    for i in 0..2 {
                        have[u][i] += out[i];
                        pool[i] -= out[i];
                    }
                }
                ("take_out", args(&[], &[s, 0, 0, ANY]), ok)
            }
            _ => {
                let (give, amount) = (d.pick(2) as usize, 1 + d.pick(size));
                // the most that can be paid out so that the product, without the fee, does not get smaller
                let net = amount - (amount * 3).div_ceil(1_000);
                let k = mul(pool[give], pool[1 - give]);
                let left = k.div_ceil((pool[give] + net).max(1) as u128) as u64;
                let out = pool[1 - give] - left;
                let ok = all > 0 && out > 0 && have[u][give] >= amount;
                let least = if d.pick(6) == 0 { out + 1 } else { out };
                let ok = ok && least == out;
                if ok {
                    pool[give] += amount;
                    pool[1 - give] -= out;
                    have[u][give] -= amount;
                    have[u][1 - give] += out;
                }
                ("swap", args(&[], &[give as u64, amount, least, ANY]), ok)
            }
        };
        let r = n.call(u, &x, method, &input, 0);
        assert_eq!(r.ok, want, "step {step}: {method} by {u}: {}", r.error);
        *yes.entry(method).or_insert(0) += r.ok as u32;
        no += !r.ok as u32;
        assert_eq!(
            state(&n, &x),
            [pool[0], pool[1], all],
            "step {step}: {method}"
        );
        for (u, h) in have.iter().enumerate() {
            for (i, t) in [&p, &q, &x].into_iter().enumerate() {
                assert_eq!(tokens(&n, t, u), h[i], "step {step}: {i} of {u}");
            }
        }
        assert_eq!(n.view_u64(&p, "balance_of", &x), pool[0]);
        assert_eq!(n.view_u64(&q, "balance_of", &x), pool[1]);
        if was_all > 0 {
            if method == "swap" {
                assert!(mul(pool[0], pool[1]) >= mul(was[0], was[1]));
            } else {
                for i in 0..2 {
                    assert!(
                        mul(pool[i], was_all) >= mul(was[i], all),
                        "step {step}: a share lost"
                    );
                }
            }
        }
    }
    println!("{yes:?} done, {no} refused, the pool: {pool:?}, {all} shares");
    for (m, least) in [("add", 40), ("take_out", 40), ("swap", 80)] {
        assert!(yes[m] >= least, "{m}: {yes:?}");
    }
    assert!(no > 50);
}

/// What it costs, so that people know how much gas to buy.
#[test]
fn what_the_market_contracts_cost() {
    let mut n = Net::new(3);
    let show = |what: &str, r: Receipt| {
        assert!(r.ok, "{what}: {}", r.error);
        println!("{what}: {} gas", r.gas_used);
        // a call fits into the 2 coins the wallet suggests, a deploy into what the command and the wallet buy for its size
        let bought = match what {
            "deploy escrow" => crate::client::deploy_gas(ESCROW.len()),
            "deploy collection" => crate::client::deploy_gas(COLLECTION.len()),
            "deploy exchange" => crate::client::deploy_gas(EXCHANGE.len()),
            _ => 2_000_000,
        };
        assert!(r.gas_used < bought, "{what}: {} of {bought}", r.gas_used);
        r
    };
    let (b, h) = (n.addr(1), n.c.height() + 99);
    let tok = token(&mut n, 1_000_000);
    let (e, r) = n.deploy(0, ESCROW, b"");
    show("deploy escrow", r);
    let input = offer(&n, &COINS, 50, h, 9);
    show("open", n.call(0, &e, "open", &input, 50));
    let yes = agree(&n, &e, 0);
    show("accept", n.call(1, &e, "accept", &yes, 0));
    show("dispute", n.call(0, &e, "dispute", &u64le(0), 0));
    show("decide", n.call(2, &e, "decide", &args(&[], &[0, 20]), 0));
    n.call(0, &tok, "approve", &args(&[&e], &[0, 50]), 0);
    let input = offer(&n, &tok, 50, h, 9);
    show("open with tokens", n.call(0, &e, "open", &input, 0));
    let yes = agree(&n, &e, 1);
    show("accept", n.call(1, &e, "accept", &yes, 0));
    show("release tokens", n.call(0, &e, "release", &u64le(1), 0));
    let (t, r) = n.deploy(0, COLLECTION, &[&u64le(9)[..], b"BIRD Birds"].concat());
    show("deploy collection", r);
    show(
        "mint",
        n.call(0, &t, "mint", &new_item(&b, "https://example.org/1.png"), 0),
    );
    show(
        "transfer",
        n.call(1, &t, "transfer", &args(&[&n.addr(2)], &[0]), 0),
    );
    let (x, r) = deploy_x(
        &mut n,
        &[&args(&[&COINS, &tok], &[])[..], b"LP Pool"].concat(),
    );
    show("deploy exchange", r);
    n.call(0, &tok, "approve", &args(&[&x], &[0, 900_000]), 0);
    show(
        "add",
        n.call(0, &x, "add", &args(&[], &[9_000, 90_000, 0, ANY]), 9_000),
    );
    show(
        "swap coins",
        n.call(1, &x, "swap", &args(&[], &[0, 500, 0, ANY]), 500),
    );
    show(
        "swap tokens",
        n.call(0, &x, "swap", &args(&[], &[1, 500, 0, ANY]), 0),
    );
    show(
        "take_out",
        n.call(0, &x, "take_out", &args(&[], &[500, 0, 0, ANY]), 0),
    );
}

/// What the contracts say about themselves is true: every method is there and described, and what the reading ones answer has the fields
/// they name. A page that shows them by name would otherwise show wrong numbers.
#[test]
fn contracts_describe_themselves_correctly() {
    use crate::about;
    const STANDARD: &[u8] = include_bytes!("../contracts/build/standard_token.wasm");
    const TIMELOCK: &[u8] = include_bytes!("../contracts/build/timelock.wasm");
    for (name, code) in [
        ("escrow", ESCROW),
        ("collection", COLLECTION),
        ("exchange", EXCHANGE),
        ("standard_token", STANDARD),
        ("timelock", TIMELOCK),
    ] {
        assert_eq!(about::check(code), Vec::<String>::new(), "{name}");
    }
    let mut n = Net::new(3);
    let (a, b, h) = (n.addr(0), n.addr(1), n.c.height() + 99);
    let tok = token(&mut n, 90_000);
    let e = escrow(&mut n);
    opened(&mut n, &e, 50, h, 9);
    let birds = collection(&mut n, 9);
    done(
        &mut n,
        0,
        &birds,
        "mint",
        &new_item(&b, "https://example.org/1.png"),
    );
    let x = market(&mut n, &COINS, &tok);
    done(&mut n, 0, &tok, "approve", &args(&[&x], &[0, 90_000]));
    let r = n.call(0, &x, "add", &args(&[], &[9_000, 80_000, 0, ANY]), 9_000);
    assert!(r.ok, "{}", r.error);
    let (lock, r) = n.deploy(0, TIMELOCK, b"");
    assert!(r.ok, "{}", r.error);
    let input = args(&[&b], &[h, h, h, 1]);
    assert!(n.call(0, &lock, "lock_coins", &input, 40).ok);
    let mut asked = 0;
    for c in [tok, e, birds, x, lock] {
        let code = &n.c.state.v3.code.get(&n.c.state.v3.contracts[&c].code_hash);
        let says = about::of(code.as_ref().unwrap()).unwrap();
        for m in says.methods.iter().filter(|m| !m.writes) {
            // the first item, lock or deal; bob; a small amount
            let input: Vec<u8> = (m.args.iter())
                .flat_map(|f| match f.name.as_str() {
                    "who" => b.to_vec(),
                    "owner" | "spender" => a.to_vec(),
                    "amount" => u64le(500),
                    _ => vec![0; f.kind.size().unwrap()],
                })
                .collect();
            assert!(about::read(&m.args, &input).is_some());
            let f = n.view(&c, &m.name, &input);
            assert!(f.ok, "{}: {}", m.name, f.error);
            let got = about::read(&m.returns, &f.ret);
            assert!(got.is_some(), "{} answers {:?}", m.name, f.ret);
            asked += 1;
        }
    }
    assert_eq!(asked, 8 + 2 + 10 + 9 + 2);
    // some values, to see that the fields are in the right order
    let deal = about::of(ESCROW).unwrap();
    let v = n.view(&e, "deal", &u64le(0)).ret;
    let v: BTreeMap<_, _> = (about::read(&deal.method("deal").unwrap().returns, &v).unwrap())
        .into_iter()
        .collect();
    assert_eq!(v["buyer"], hex::encode(a));
    assert_eq!(
        (&v["amount"][..], v["deadline"].clone()),
        ("50", h.to_string())
    );
    let locks = about::of(TIMELOCK).unwrap();
    let v = n.view(&lock, "lock", &u64le(0)).ret;
    let v: BTreeMap<_, _> = (about::read(&locks.method("lock").unwrap().returns, &v).unwrap())
        .into_iter()
        .collect();
    assert_eq!((&v["to"], &v["cancellable"][..]), (&hex::encode(b), "1"));
}
