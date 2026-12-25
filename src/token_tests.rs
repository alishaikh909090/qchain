//! QTS-1, the token standard (contracts/TOKEN_STANDARD.md), and the example that follows it: every method, every
//! refusal, and random use compared with a model.

use super::*;

const TOKEN: &[u8] = include_bytes!("../contracts/build/standard_token.wasm");

fn init(supply: u64, decimals: u64, mintable: u64, text: &str) -> Vec<u8> {
    [
        &u64le(supply)[..],
        &u64le(decimals),
        &u64le(mintable),
        text.as_bytes(),
    ]
    .concat()
}
fn args(addrs: &[&Address], nums: &[u64]) -> Vec<u8> {
    let mut v: Vec<u8> = addrs.iter().flat_map(|a| a.to_vec()).collect();
    nums.iter().for_each(|n| v.extend(u64le(*n)));
    v
}
fn token(n: &mut Net, supply: u64, mintable: u64) -> Address {
    let (t, r) = n.deploy(0, TOKEN, &init(supply, 2, mintable, "QTK Quick Token"));
    assert!(r.ok, "{}", r.error);
    t
}
/// The call fails with exactly this reason and leaves the token's storage as it was.
fn refused(n: &mut Net, u: usize, t: &Address, method: &str, input: &[u8], why: &str) {
    let before = n.c.state.v3.storage[t].clone();
    let r = n.call(u, t, method, input, 0);
    assert!(!r.ok, "{method} should be refused: {why}");
    assert_eq!(r.error, format!("abort: {why}"), "{method}");
    assert!(r.events.is_empty());
    assert_eq!(n.c.state.v3.storage[t], before);
}

#[test]
fn says_what_it_is() {
    let mut n = Net::new(P);
    let t = token(&mut n, 100_000, 0);
    assert_eq!(n.view(&t, "standard", b"").ret, b"QTS-1");
    assert_eq!(n.view(&t, "symbol", b"").ret, b"QTK");
    assert_eq!(n.view(&t, "name", b"").ret, b"Quick Token");
    assert_eq!(n.view(&t, "decimals", b"").ret, [2]);
    assert_eq!(n.view_u64(&t, "total_supply", b""), 100_000);
    assert_eq!(n.view_u64(&t, "balance_of", &n.addr(0)), 100_000);
    assert!(
        n.view(&t, "owner", b"").ret.is_empty(),
        "nobody can ever mint"
    );
}

#[test]
fn refuses_a_token_that_makes_no_sense() {
    let mut n = Net::new(P);
    for (input, why) in [
        (
            init(1, 2, 0, "QTK"),
            "give the symbol, a space and the name",
        ),
        (
            init(1, 2, 0, "qtk Quick"),
            "symbol must be 1-10 of A-Z and 0-9",
        ),
        (
            init(1, 2, 0, " Quick"),
            "symbol must be 1-10 of A-Z and 0-9",
        ),
        (
            init(1, 2, 0, "ELEVENCHARS Quick"),
            "symbol must be 1-10 of A-Z and 0-9",
        ),
        (
            init(1, 2, 0, "QTK "),
            "name must be 1-32 bytes of printable text",
        ),
        (
            init(1, 2, 0, "QTK a\nb"),
            "name must be 1-32 bytes of printable text",
        ),
        (
            init(1, 2, 0, &format!("QTK {}", "x".repeat(33))),
            "name must be 1-32 bytes of printable text",
        ),
        (
            init(1, 2, 0, "QTK Qu\u{202e}kci"),
            "name must be 1-32 bytes of printable text",
        ),
        (init(1, 10, 0, "QTK Quick"), "at most 9 decimals"),
        (init(1, 2, 2, "QTK Quick"), "mintable must be 0 or 1"),
        (
            init(0, 2, 0, "QTK Quick"),
            "a token without supply and without minting is useless",
        ),
        (vec![1, 2, 3], "input too short"),
    ] {
        let (a, r) = n.deploy(0, TOKEN, &input);
        assert_eq!(r.error, format!("abort: {why}"));
        assert!(!n.c.state.v3.contracts.contains_key(&a), "nothing was made");
    }
    let mut bad = init(1, 2, 0, "QTK ");
    bad.extend([0xff, 0xfe]);
    assert!(n.deploy(0, TOKEN, &bad).1.error.contains("printable text"));
}

#[test]
fn transfers() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 0);
    let (a, b) = (n.addr(0), n.addr(1));
    let r = n.call(0, &t, "transfer", &args(&[&b], &[300]), 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(r.events.len(), 1);
    assert_eq!(r.events[0].topic, b"Transfer");
    assert_eq!(r.events[0].data, args(&[&a, &b], &[300]));
    assert_eq!(n.view_u64(&t, "balance_of", &a), 700);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 300);
    // to oneself: nothing is made or lost
    assert!(n.call(1, &t, "transfer", &args(&[&b], &[300]), 0).ok);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 300);
    // everything: the entry is gone from storage
    let keys = n.c.state.v3.storage[&t].iter().count();
    assert!(n.call(1, &t, "transfer", &args(&[&a], &[300]), 0).ok);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 0);
    assert_eq!(n.c.state.v3.storage[&t].iter().count(), keys - 1);
    let short = "insufficient token balance";
    refused(&mut n, 1, &t, "transfer", &args(&[&a], &[1]), short);
    refused(&mut n, 0, &t, "transfer", &args(&[&b], &[1_001]), short);
    refused(&mut n, 0, &t, "transfer", &args(&[&b], &[u64::MAX]), short);
    let zero = "amount must be above zero";
    refused(&mut n, 0, &t, "transfer", &args(&[&b], &[0]), zero);
    let to_zero = "the zero address cannot hold tokens";
    refused(&mut n, 0, &t, "transfer", &args(&[&[0; 32]], &[1]), to_zero);
    let to_self = "the token contract itself cannot hold its tokens";
    refused(&mut n, 0, &t, "transfer", &args(&[&t], &[1]), to_self);
    refused(&mut n, 0, &t, "transfer", &b, "input too short");
    let long = args(&[&b], &[1, 1]);
    refused(&mut n, 0, &t, "transfer", &long, "unexpected extra input");
}

#[test]
fn allowances() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 0);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    // bob may take 100 of alice's tokens
    let r = n.call(0, &t, "approve", &args(&[&b], &[0, 100]), 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(r.events[0].topic, b"Approval");
    assert_eq!(r.events[0].data, args(&[&a, &b], &[100]));
    let take = |x| args(&[&a, &c], &[x]);
    refused(
        &mut n,
        2,
        &t,
        "transfer_from",
        &take(1),
        "more than the allowance",
    );
    assert!(n.call(1, &t, "transfer_from", &take(60), 0).ok);
    assert_eq!(n.view_u64(&t, "balance_of", &c), 60);
    assert_eq!(n.view_u64(&t, "allowance", &args(&[&a, &b], &[])), 40);
    // alice wants to change 100 to 50 and does not know that 60 are gone: refused, so bob cannot take 60 + 50
    let late = args(&[&b], &[100, 50]);
    refused(
        &mut n,
        0,
        &t,
        "approve",
        &late,
        "the allowance is not what you think it is",
    );
    assert!(n.call(0, &t, "approve", &args(&[&b], &[40, 0]), 0).ok);
    refused(
        &mut n,
        1,
        &t,
        "transfer_from",
        &take(1),
        "more than the allowance",
    );
    // an allowance above the balance gives no more than the balance, and a refused take does not use it up
    assert!(n.call(0, &t, "approve", &args(&[&b], &[0, u64::MAX]), 0).ok);
    refused(
        &mut n,
        1,
        &t,
        "transfer_from",
        &take(941),
        "insufficient token balance",
    );
    assert!(n.call(1, &t, "transfer_from", &take(940), 0).ok);
    assert_eq!(n.view_u64(&t, "balance_of", &a), 0);
    // a take of nothing would put a line into the lists of two people who did not ask for it
    refused(
        &mut n,
        2,
        &t,
        "transfer_from",
        &args(&[&a, &b], &[0]),
        "amount must be above zero",
    );
    let own = args(&[&a], &[0, 5]);
    refused(
        &mut n,
        0,
        &t,
        "approve",
        &own,
        "you need no allowance from yourself",
    );
}

#[test]
fn minting_and_burning() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 1);
    let (a, b) = (n.addr(0), n.addr(1));
    let only = "only the owner can do this";
    assert_eq!(n.view(&t, "owner", b"").ret, a);
    refused(&mut n, 1, &t, "mint", &args(&[&b], &[5]), only);
    let r = n.call(0, &t, "mint", &args(&[&b], &[500]), 0);
    assert_eq!(r.events[0].data, args(&[&[0; 32], &b], &[500]));
    assert_eq!(n.view_u64(&t, "total_supply", b""), 1_500);
    let r = n.call(1, &t, "burn", &u64le(200), 0);
    assert_eq!(r.events[0].data, args(&[&b, &[0; 32]], &[200]));
    assert_eq!(n.view_u64(&t, "total_supply", b""), 1_300);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 300);
    let short = "insufficient token balance";
    refused(&mut n, 1, &t, "burn", &u64le(301), short);
    let much = "the supply would be too large";
    refused(&mut n, 0, &t, "mint", &args(&[&b], &[u64::MAX]), much);
    // the right to mint goes to bob, then to nobody for good
    refused(&mut n, 1, &t, "set_owner", &b, only);
    assert!(n.call(0, &t, "set_owner", &b, 0).ok);
    refused(&mut n, 0, &t, "mint", &args(&[&a], &[5]), only);
    assert!(n.call(1, &t, "mint", &args(&[&a], &[5]), 0).ok);
    refused(&mut n, 1, &t, "set_owner", &[7; 31], "input too short");
    assert!(n.call(1, &t, "set_owner", b"", 0).ok);
    refused(&mut n, 1, &t, "mint", &args(&[&a], &[5]), only);
    refused(&mut n, 1, &t, "set_owner", &b, only);
    assert!(n.view(&t, "owner", b"").ret.is_empty());
    assert_eq!(n.view_u64(&t, "total_supply", b""), 1_305);
    // a token with a fixed supply has no owner from the start
    let f = token(&mut n, 10, 0);
    refused(&mut n, 0, &f, "mint", &args(&[&a], &[1]), only);
    refused(&mut n, 0, &f, "set_owner", &a, only);
}

/// The old dripper calls `transfer` and `balance_of` of whatever token it is given: contracts written for the plain example
/// work with the standard, too.
/// Until v0.26.0 coins sent with a token's method stayed in the contract, and nobody could ever take them out.
#[test]
fn coins_sent_by_mistake_come_back() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 1);
    let (a, b) = (n.addr(0), n.addr(1));
    for (m, input) in [
        ("transfer", args(&[&b], &[5])),
        ("approve", args(&[&b], &[0, 5])),
        ("transfer_from", args(&[&a, &b], &[5])),
        ("mint", args(&[&b], &[5])),
        ("burn", u64le(5)),
        ("set_owner", b.to_vec()),
    ] {
        let had = n.balance(&a);
        let r = n.call(0, &t, m, &input, 700);
        assert_eq!(r.error, "abort: this call takes no coins", "{m}");
        assert_eq!((n.balance(&a), n.balance(&t)), (had - FEE, 0));
    }
}

#[test]
fn other_contracts_can_use_it() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 0);
    let (d, r) = n.deploy(0, DRIPPER, &t);
    assert!(r.ok);
    assert!(n.call(0, &t, "transfer", &args(&[&d], &[150]), 0).ok);
    assert!(n.call(1, &d, "drip", b"", 0).ok);
    assert_eq!(n.view_u64(&t, "balance_of", &n.addr(1)), 100);
    assert_eq!(n.view_u64(&d, "left", b""), 50);
    assert!(!n.call(2, &d, "drip", b"", 0).ok);
}

/// 300 random calls by three people, right and wrong ones, against a model of a few lines. After each: the same answer (done
/// or refused), the same balances and allowances, and balances that add up to the supply.
#[test]
fn random_use_matches_the_model() {
    let mut x64 = 20261224u64; // xorshift: the same calls in every run
    let mut pick = |n: u64| {
        x64 ^= x64 << 13;
        x64 ^= x64 >> 7;
        x64 ^= x64 << 17;
        x64 % n
    };
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000, 1);
    let who: Vec<Address> = (0..3).map(|i| n.addr(i)).collect();
    let (mut bal, mut allow, mut supply) = ([1_000u64, 0, 0], [[0u64; 3]; 3], 1_000u64);
    let (mut done, mut not) = (0, 0);
    for step in 0..300 {
        let (u, x, y) = (pick(3) as usize, pick(3) as usize, pick(3) as usize);
        let v: u64 = match pick(12) {
            0 => 0,
            1 => u64::MAX - pick(3),
            _ => 1 + pick(399),
        };
        let (method, input, want) = match pick(6) {
            0 | 1 => {
                let ok = v > 0 && bal[u] >= v;
                if ok {
                    bal[u] -= v;
                    bal[x] += v;
                }
                ("transfer", args(&[&who[x]], &[v]), ok)
            }
            2 => {
                let now = if pick(5) > 0 { allow[u][x] } else { v };
                let ok = u != x && now == allow[u][x];
                if ok {
                    allow[u][x] = v;
                }
                ("approve", args(&[&who[x]], &[now, v]), ok)
            }
            3 => {
                let ok = v > 0 && allow[x][u] >= v && bal[x] >= v;
                if ok {
                    allow[x][u] -= v;
                    bal[x] -= v;
                    bal[y] += v;
                }
                ("transfer_from", args(&[&who[x], &who[y]], &[v]), ok)
            }
            4 => {
                let ok = u == 0 && v > 0 && supply.checked_add(v).is_some();
                if ok {
                    supply += v;
                    bal[x] += v;
                }
                ("mint", args(&[&who[x]], &[v]), ok)
            }
            _ => {
                let ok = v > 0 && bal[u] >= v;
                if ok {
                    bal[u] -= v;
                    supply -= v;
                }
                ("burn", u64le(v), ok)
            }
        };
        let r = n.call(u, &t, method, &input, 0);
        assert_eq!(r.ok, want, "step {step}: {method} {v}: {}", r.error);
        if r.ok {
            done += 1
        } else {
            not += 1
        }
        for i in 0..3 {
            assert_eq!(n.view_u64(&t, "balance_of", &who[i]), bal[i], "step {step}");
            for j in 0..3 {
                let a = n.view_u64(&t, "allowance", &args(&[&who[i], &who[j]], &[]));
                assert_eq!(a, allow[i][j], "step {step}");
            }
        }
        assert_eq!(n.view_u64(&t, "total_supply", b""), supply);
        assert_eq!(bal.iter().sum::<u64>(), supply);
    }
    assert!(done > 100 && not > 50, "{done} done, {not} refused");
    println!("{done} done, {not} refused, all as the model says");
}

/// What it costs, so that a wallet can buy the right amount. Not a rule: a token may be written differently.
#[test]
fn costs_less_than_one_coin() {
    let mut n = Net::new(P);
    let t = token(&mut n, 1_000_000, 1);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    let mut most = 0;
    for (u, m, input) in [
        (0, "transfer", args(&[&b], &[5])),
        (0, "approve", args(&[&b], &[0, 9])),
        (1, "transfer_from", args(&[&a, &c], &[5])),
        (0, "mint", args(&[&c], &[5])),
        (0, "burn", u64le(5)),
    ] {
        let r = n.call(u, &t, m, &input, 0);
        assert!(r.ok, "{m}: {}", r.error);
        println!("{m}: {} gas", r.gas_used);
        most = most.max(r.gas_used);
    }
    assert!(most < 500_000, "a wallet that buys 1,000,000 has room");
}

/// The node's index of token movements: what it holds after following the chain is what it makes later from the stored
/// receipts (a database of a version that had no such index), and both are what the contracts did.
#[test]
fn index_of_movements() {
    use crate::store::{BY_HOLDER, BY_TOKEN, Item, Role, Store};
    let mut n = Net::new(P);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    let mut stored: Vec<(crate::chain::Block, Vec<Receipt>)> = vec![];
    let from = n.c.height();
    let keep = |n: &Net, stored: &mut Vec<_>| {
        stored.push((n.c.tip().clone(), n.c.state.v3.receipts.clone()))
    };
    let t = token(&mut n, 1_000, 1);
    keep(&n, &mut stored);
    let f = token(&mut n, 9, 0);
    keep(&n, &mut stored);
    for (u, t, m, input) in [
        (0, &t, "transfer", args(&[&b], &[100])),
        (0, &f, "transfer", args(&[&b], &[9])),
        (0, &t, "transfer", args(&[&b], &[5_000])), // refused: no movement
        (1, &t, "transfer", args(&[&b], &[1])),     // to oneself: one line, not two
        (0, &t, "approve", args(&[&c], &[0, 50])),  // no movement
        (2, &t, "transfer_from", args(&[&a, &b], &[50])), // carol signs, the others hold
        (1, &t, "burn", u64le(10)),
    ] {
        n.call(u, t, m, &input, 0);
        keep(&n, &mut stored);
    }
    assert_eq!(from, 0);
    let dir = std::env::temp_dir().join(format!("qchain-tokens-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let genesis = n.c.block_full(0).unwrap().header.hash();
    let s = Store::open(&dir, CID, genesis, Some(Role::Rpc), true).unwrap();
    for (block, receipts) in &stored {
        s.commit(&[Item {
            stored: None,
            block,
            receipts,
            sent: &[],
        }])
        .unwrap();
    }
    let h = |i: u64| from + i;
    let look = |s: &Store| {
        assert_eq!(s.token_height(), s.index_height());
        let of = |x: &Address| s.tokens_of(x);
        // bob signed for `t` himself, so it comes before `f`
        assert_eq!(of(&b), [(t, h(9), true), (f, h(4), false)]);
        // carol moved tokens but never had any; alice made and sent both
        assert_eq!(of(&c), []);
        assert_eq!(of(&a), [(t, h(8), true), (f, h(4), true)]);
        assert_eq!(of(&[0; 32]), [], "nobody is not a holder");
        let of_t = s.token_moves(BY_TOKEN, &t, 100);
        let heights: Vec<u64> = of_t.iter().map(|x| x.0).collect();
        assert_eq!(heights, [h(9), h(8), h(6), h(3), h(1)]);
        assert_eq!(s.token_moves(BY_HOLDER, &b, 100).len(), 5);
        assert_eq!(s.token_moves(BY_HOLDER, &b, 2).len(), 2);
        assert_eq!(s.token_moves(BY_HOLDER, &c, 100), []);
        for (block, rs) in &stored {
            for r in rs {
                let i = block.txs.iter().position(|t| t.id() == r.tx).unwrap() as u32;
                assert!(s.has_token_moves((block.header.height, i), r));
            }
        }
    };
    look(&s);
    // as v0.24.1 leaves it: no such tables; and after that version followed a few more blocks
    s.forget_tokens();
    assert_eq!((s.token_height(), s.tokens_of(&b).len()), (0, 0));
    let blocks: Vec<_> = stored.iter().map(|x| x.0.clone()).collect();
    let at = |h: u64| blocks.iter().find(|b| b.header.height == h).cloned();
    assert_eq!(s.fill_tokens(&at).unwrap(), 7);
    look(&s);
    assert_eq!(s.fill_tokens(&at).unwrap(), 7, "again: the same");
    look(&s);
    // a block that cannot be read: the index does not claim to be complete, so the next start tries again
    s.fill_tokens(&|h| at(h).filter(|b| b.header.height != 3))
        .unwrap();
    assert_eq!(s.token_height(), 0);
    s.fill_tokens(&at).unwrap();
    look(&s);
    s.clear_indexes().unwrap();
    assert_eq!((s.token_height(), s.tokens_of(&b).len()), (0, 0));
    drop(s);
    std::fs::remove_dir_all(&dir).ok();
}

/// What the pages get to see: asked of the contracts, and nothing a contract says is taken for something it is not.
#[test]
fn tokens_as_the_pages_see_them() {
    use crate::chain::ViewSnapshot;
    use crate::tokens::describe;
    let mut n = Net::new(P);
    let t = token(&mut n, u64::MAX, 1);
    let old = n
        .deploy(1, super::TOKEN, &[&u64le(500)[..], b"Old"].concat())
        .0;
    let not = n.deploy(1, DRIPPER, &t).0;
    let s = ViewSnapshot::of(&n.c.state, n.c.height());
    let d = |a: &Address| describe(&s, a, Some(&n.addr(0))).unwrap();
    let x = d(&t);
    assert_eq!(x["standard"], "QTS-1");
    assert_eq!(
        (&x["symbol"], &x["name"]),
        (&"QTK".into(), &"Quick Token".into())
    );
    assert_eq!(x["decimals"], 2);
    assert_eq!(
        x["supply"],
        u64::MAX.to_string(),
        "text: no digit lost in JavaScript"
    );
    assert_eq!(x["balance"], u64::MAX.to_string());
    assert_eq!(x["owner"], hex::encode(n.addr(0)));
    assert!(x["admin"].is_null());
    // the plain example from before the standard: a name and balances, no more
    let x = d(&old);
    assert!(x["standard"].is_null() && x["decimals"].is_null() && x["symbol"].is_null());
    assert_eq!((&x["name"], &x["supply"]), (&"Old".into(), &"500".into()));
    // not a token at all
    let x = d(&not);
    assert!(x["standard"].is_null() && x["balance"].is_null() && x["supply"].is_null());
    assert!(
        describe(&s, &n.addr(0), None).is_none(),
        "no contract there"
    );
}
