//! The contracts that keep other people's money: multisig and time lock. Every method, every refusal, and long random use
//! compared with a model.

use super::*;
use std::collections::BTreeMap;

const MULTISIG: &[u8] = include_bytes!("../contracts/build/multisig.wasm");
const TIMELOCK: &[u8] = include_bytes!("../contracts/build/timelock.wasm");
const STANDARD: &[u8] = include_bytes!("../contracts/build/standard_token.wasm");

pub(super) fn args(addrs: &[&Address], nums: &[u64]) -> Vec<u8> {
    let mut v: Vec<u8> = addrs.iter().flat_map(|a| a.to_vec()).collect();
    nums.iter().for_each(|n| v.extend(u64le(*n)));
    v
}
fn owners(need: u64, who: &[Address]) -> Vec<u8> {
    [u64le(need), who.concat()].concat()
}
pub(super) fn num(b: &[u8]) -> u64 {
    u64::from_le_bytes(b.try_into().unwrap())
}
/// The call fails with exactly this reason and leaves the contract's storage and coins as they were.
pub(super) fn refused(
    n: &mut Net,
    u: usize,
    t: &Address,
    method: &str,
    input: &[u8],
    coins: u64,
    why: &str,
) {
    let before = n.c.state.v3.storage[t].clone();
    let had = n.c.state.acct(t).balance;
    let r = n.call(u, t, method, input, coins);
    assert!(!r.ok, "{method} should be refused: {why}");
    assert_eq!(r.error, format!("abort: {why}"), "{method}");
    assert_eq!(n.c.state.v3.storage[t], before);
    assert_eq!(n.c.state.acct(t).balance, had);
}
pub(super) fn pay(n: &mut Net, u: usize, to: &Address, amount: u64) {
    let tx = n.tx(u, TxKind::Transfer { to: *to, amount }, 1);
    assert!(n.block(&[tx]).is_empty());
}
pub(super) fn done(n: &mut Net, u: usize, t: &Address, method: &str, input: &[u8]) -> Receipt {
    let r = n.call(u, t, method, input, 0);
    assert!(r.ok, "{method}: {}", r.error);
    r
}
pub(super) fn token(n: &mut Net, supply: u64) -> Address {
    let init = [&args(&[], &[supply, 0, 0])[..], b"TOK Token"].concat();
    let (t, r) = n.deploy(0, STANDARD, &init);
    assert!(r.ok, "{}", r.error);
    t
}
/// xorshift: the same calls in every run
pub(super) struct Dice(pub(super) u64);
impl Dice {
    pub(super) fn pick(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

// ---------- multisig ----------

fn digest(n: &Net, w: &Address, id: u64) -> Vec<u8> {
    n.view(w, "proposal", &u64le(id)).ret[..32].to_vec()
}
fn approve(n: &Net, w: &Address, id: u64) -> Vec<u8> {
    [u64le(id), digest(n, w, id)].concat()
}
/// alice, bob and carol, two of whom must agree, with 1,000 coins
fn wallet(n: &mut Net) -> Address {
    let who = [n.addr(0), n.addr(1), n.addr(2)];
    let (w, r) = n.deploy(0, MULTISIG, &owners(2, &who));
    assert!(r.ok, "{}", r.error);
    pay(n, 2, &w, 1_000);
    w
}

#[test]
fn multisig_pays_only_when_enough_agree() {
    let mut n = Net::new(3);
    let w = wallet(&mut n);
    let to = [7u8; 32];
    assert_eq!(
        n.view(&w, "owners_of", b"").ret,
        owners(2, &[n.addr(0), n.addr(1), n.addr(2)])
    );
    let r = done(&mut n, 0, &w, "propose_pay", &args(&[&to], &[600]));
    assert_eq!(num(&r.ret), 0);
    let p = n.view(&w, "proposal", &u64le(0)).ret;
    assert_eq!(p[32..64], n.addr(0)); // who proposed it
    // alice approves; the first owners; a payment
    assert_eq!(
        (num(&p[64..72]), num(&p[72..80]), num(&p[80..88])),
        (0b001, 0, 0)
    );
    assert_eq!(p[88..], args(&[&to], &[600]));
    // the digest can be computed by who does not trust the node
    let m = [
        b"qchain/multisig/v1",
        &w[..],
        &u64le(0),
        &p[72..80],
        &p[80..81],
        &p[88..],
    ]
    .concat();
    assert_eq!(p[..32], sha3(&m));
    refused(
        &mut n,
        0,
        &w,
        "execute",
        &u64le(0),
        0,
        "not enough owners have approved it",
    );
    let again = approve(&n, &w, 0);
    refused(
        &mut n,
        0,
        &w,
        "approve",
        &again,
        0,
        "you have already approved it",
    );
    done(&mut n, 1, &w, "approve", &again);
    // bob changes his mind, then carol agrees
    done(&mut n, 1, &w, "revoke", &u64le(0));
    refused(
        &mut n,
        1,
        &w,
        "revoke",
        &u64le(0),
        0,
        "you have not approved it",
    );
    refused(
        &mut n,
        2,
        &w,
        "execute",
        &u64le(0),
        0,
        "not enough owners have approved it",
    );
    done(&mut n, 2, &w, "approve", &again);
    done(&mut n, 1, &w, "execute", &u64le(0)); // any owner, also one who did not approve
    assert_eq!(n.c.state.acct(&to).balance, 600);
    assert_eq!(n.c.state.acct(&w).balance, 400);
    // once and never again
    for m in ["execute", "revoke"] {
        refused(&mut n, 0, &w, m, &u64le(0), 0, "no such open proposal");
    }
    refused(&mut n, 0, &w, "approve", &again, 0, "no such open proposal");
    // more than there is: nothing happens, and it can be done once the coins are there
    done(&mut n, 0, &w, "propose_pay", &args(&[&to], &[500]));
    let a = approve(&n, &w, 1);
    done(&mut n, 1, &w, "approve", &a);
    refused(
        &mut n,
        0,
        &w,
        "execute",
        &u64le(1),
        0,
        "the wallet has fewer coins",
    );
    pay(&mut n, 2, &w, 100);
    done(&mut n, 0, &w, "execute", &u64le(1));
    assert_eq!(
        (n.c.state.acct(&to).balance, n.c.state.acct(&w).balance),
        (1_100, 0)
    );
    // the last approval taken back: the proposal is gone
    done(&mut n, 2, &w, "propose_pay", &args(&[&to], &[1]));
    done(&mut n, 2, &w, "revoke", &u64le(2));
    refused(
        &mut n,
        0,
        &w,
        "execute",
        &u64le(2),
        0,
        "no such open proposal",
    );
    let ids = |n: &Net, below| n.view(&w, "open", &u64le(below)).ret;
    assert_eq!(ids(&n, u64::MAX), u64le(3), "ids are never used twice");
    for _ in 0..3 {
        done(&mut n, 0, &w, "propose_pay", &args(&[&to], &[1]));
    }
    done(&mut n, 0, &w, "revoke", &u64le(4));
    assert_eq!(ids(&n, u64::MAX), args(&[], &[6, 5, 3]));
    assert_eq!(ids(&n, 5), args(&[], &[6, 3]));
}

#[test]
fn multisig_listens_to_its_owners_only() {
    let mut n = Net::new(3);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    // carol is no owner here
    let (w, r) = n.deploy(2, MULTISIG, &owners(1, &[a, b]));
    assert!(r.ok);
    pay(&mut n, 0, &w, 50);
    let only = "only an owner can do this";
    refused(&mut n, 2, &w, "propose_pay", &args(&[&c], &[50]), 0, only);
    refused(&mut n, 2, &w, "propose_owners", &owners(1, &[c]), 0, only);
    refused(
        &mut n,
        2,
        &w,
        "propose_call",
        &[&args(&[&c], &[0, 1])[..], b"x"].concat(),
        0,
        only,
    );
    done(&mut n, 0, &w, "propose_pay", &args(&[&b], &[50]));
    let ap = approve(&n, &w, 0);
    refused(&mut n, 2, &w, "approve", &ap, 0, only);
    refused(&mut n, 2, &w, "execute", &u64le(0), 0, only);
    refused(&mut n, 2, &w, "revoke", &u64le(0), 0, only);
    // a node that lies about what proposal 0 is gets no approval for it
    let mut wrong = ap.clone();
    wrong[20] ^= 1;
    refused(
        &mut n,
        1,
        &w,
        "approve",
        &wrong,
        0,
        "this is not the proposal you were shown",
    );
    // coins sent with a call are a mistake
    let coins = "send coins with an ordinary payment";
    refused(&mut n, 0, &w, "propose_pay", &args(&[&b], &[5]), 9, coins);
    // proposals that make no sense
    for (m, input, why) in [
        (
            "propose_pay",
            args(&[&b], &[0]),
            "amount must be above zero",
        ),
        (
            "propose_pay",
            args(&[&[0; 32]], &[1]),
            "nobody has the zero address",
        ),
        (
            "propose_pay",
            args(&[&w], &[1]),
            "the wallet cannot pay itself",
        ),
        (
            "propose_pay",
            args(&[&b], &[1, 1]),
            "unexpected extra input",
        ),
        ("propose_pay", b.to_vec(), "input too short"),
        (
            "propose_call",
            [&args(&[&w], &[0, 5])[..], b"count"].concat(),
            "the wallet cannot call itself",
        ),
        (
            "propose_call",
            [&args(&[&b], &[0, 6])[..], b"count"].concat(),
            "give the length of the method's name, then the name",
        ),
        (
            "propose_call",
            args(&[&b], &[0, 0]),
            "give the length of the method's name, then the name",
        ),
        (
            "propose_call",
            args(&[&b], &[0, u64::MAX]),
            "give the length of the method's name, then the name",
        ),
        (
            "propose_call",
            [&args(&[&b], &[0, 1])[..], &[0xff]].concat(),
            "the method's name must be text",
        ),
        (
            "propose_call",
            [&args(&[&b], &[0, 1])[..], &[b'x'; 5000]].concat(),
            "input too long",
        ),
        ("propose_call", b.to_vec(), "input too short"),
    ] {
        refused(&mut n, 0, &w, m, &input, 0, why);
    }
}

#[test]
fn multisig_refuses_owners_that_make_no_sense() {
    let mut n = Net::new(3);
    let (a, b) = (n.addr(0), n.addr(1));
    let many: Vec<Address> = (1..=17u8).map(|i| [i; 32]).collect();
    let bad = |w: Address| {
        vec![
            (
                owners(0, &[a, b]),
                "the number that must agree does not fit the owners",
            ),
            (
                owners(3, &[a, b]),
                "the number that must agree does not fit the owners",
            ),
            (owners(1, &[]), "give 1 to 16 owners"),
            (owners(1, &many), "give 1 to 16 owners"),
            (owners(1, &[a, b, a]), "an owner is named twice"),
            (
                owners(1, &[a, [0; 32]]),
                "the zero address cannot be an owner",
            ),
            (owners(1, &[a, w]), "the wallet cannot own itself"),
            (
                [owners(1, &[a]), vec![1]].concat(),
                "an address has 32 bytes",
            ),
            (vec![1, 2], "input too short"),
        ]
    };
    let count = bad([9; 32]).len();
    for i in 0..count {
        let will_be = vm::contract_address(&a, n.c.state.acct(&a).nonce);
        let (input, why) = bad(will_be).remove(i);
        let (w, r) = n.deploy(0, MULTISIG, &input);
        assert_eq!(r.error, format!("abort: {why}"));
        assert!(!n.c.state.v3.contracts.contains_key(&w));
    }
    let (w, r) = n.deploy(0, MULTISIG, &owners(16, &many[..16]));
    assert!(r.ok, "16 owners fit: {}", r.error);
    let (w1, _) = n.deploy(0, MULTISIG, &owners(1, &[a, b]));
    assert_ne!(w, w1);
    for (input, why) in bad(w1) {
        refused(&mut n, 0, &w1, "propose_owners", &input, 0, why);
    }
}

#[test]
fn multisig_changes_its_owners() {
    let mut n = Net::new(3);
    let (a, b, c) = (n.addr(0), n.addr(1), n.addr(2));
    let w = wallet(&mut n);
    // carol's key was stolen: a payment she and the thief want is open and has enough approvals
    done(&mut n, 2, &w, "propose_pay", &args(&[&c], &[1_000]));
    let ap0 = approve(&n, &w, 0);
    done(&mut n, 0, &w, "propose_owners", &owners(2, &[b, a]));
    let ap1 = approve(&n, &w, 1);
    done(&mut n, 1, &w, "approve", &ap1);
    done(&mut n, 0, &w, "execute", &u64le(1));
    assert_eq!(n.view(&w, "owners_of", b"").ret, owners(2, &[b, a]));
    refused(
        &mut n,
        2,
        &w,
        "execute",
        &u64le(0),
        0,
        "only an owner can do this",
    );
    let void = "the owners changed since: this proposal is void";
    refused(&mut n, 0, &w, "approve", &ap0, 0, void);
    refused(&mut n, 0, &w, "execute", &u64le(0), 0, void);
    assert!(!n.view(&w, "proposal", &u64le(0)).ok);
    assert_eq!(
        n.view(&w, "open", &u64le(u64::MAX)).ret,
        u64le(2),
        "a void one is not open"
    );
    // bob is number 0 now: the bits belong to the new order
    done(&mut n, 1, &w, "propose_pay", &args(&[&a], &[1_000]));
    assert_eq!(num(&n.view(&w, "proposal", &u64le(2)).ret[64..72]), 1);
    let ap = approve(&n, &w, 2);
    done(&mut n, 0, &w, "approve", &ap);
    done(&mut n, 0, &w, "execute", &u64le(2));
    assert_eq!(n.c.state.acct(&w).balance, 0);
}

#[test]
fn multisig_holds_tokens_and_calls_contracts() {
    let mut n = Net::new(3);
    let w = wallet(&mut n);
    let (b, t) = (n.addr(1), token(&mut n, 1_000));
    done(&mut n, 0, &t, "transfer", &args(&[&w], &[300]));
    let send = |x: u64| {
        let head = args(&[&t], &[0, 8]);
        [&head[..], b"transfer", &args(&[&b], &[x])].concat()
    };
    let agree = |n: &mut Net, id: u64| {
        let ap = approve(n, &w, id);
        done(n, 1, &w, "approve", &ap);
    };
    done(&mut n, 0, &w, "propose_call", &send(200));
    agree(&mut n, 0);
    let r = done(&mut n, 2, &w, "execute", &u64le(0));
    let topics: Vec<&[u8]> = r.events.iter().map(|e| &e.topic[..]).collect();
    assert_eq!(topics, [&b"Transfer"[..], b"Executed"]);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 200);
    assert_eq!(n.view_u64(&t, "balance_of", &w), 100);
    // the token refuses: the proposal stays open and works later
    done(&mut n, 0, &w, "propose_call", &send(101));
    agree(&mut n, 1);
    refused(
        &mut n,
        0,
        &w,
        "execute",
        &u64le(1),
        0,
        "the called contract refused",
    );
    done(&mut n, 0, &t, "transfer", &args(&[&w], &[1]));
    done(&mut n, 0, &w, "execute", &u64le(1));
    assert_eq!(n.view_u64(&t, "balance_of", &w), 0);
    // coins sent along, and the answer comes back: the piggy bank
    let (piggy, _) = n.deploy(0, PIGGY, b"");
    let call = |to: &Address, coins: u64, m: &str, input: &[u8]| {
        [
            &args(&[to], &[coins, m.len() as u64])[..],
            m.as_bytes(),
            input,
        ]
        .concat()
    };
    done(
        &mut n,
        0,
        &w,
        "propose_call",
        &call(&piggy, 400, "deposit", b""),
    );
    agree(&mut n, 2);
    done(&mut n, 0, &w, "execute", &u64le(2));
    assert_eq!(
        (n.c.state.acct(&piggy).balance, n.c.state.acct(&w).balance),
        (400, 600)
    );
    done(
        &mut n,
        0,
        &w,
        "propose_call",
        &call(&piggy, 0, "deposit_of", &w),
    );
    agree(&mut n, 3);
    assert_eq!(num(&done(&mut n, 0, &w, "execute", &u64le(3)).ret), 400);
    for (id, input, why) in [
        (
            4,
            call(&piggy, 601, "deposit", b""),
            "the wallet has fewer coins",
        ),
        (
            5,
            call(&b, 0, "deposit", b""),
            "no contract at that address",
        ),
        (
            6,
            call(&piggy, 0, "init", b""),
            "the called contract refused",
        ),
    ] {
        done(&mut n, 0, &w, "propose_call", &input);
        agree(&mut n, id);
        refused(&mut n, 0, &w, "execute", &u64le(id), 0, why);
    }
    // a multisig can own a multisig
    let (outer, r) = n.deploy(0, MULTISIG, &owners(1, &[w]));
    assert!(r.ok);
    pay(&mut n, 0, &outer, 5);
    done(
        &mut n,
        0,
        &w,
        "propose_call",
        &call(&outer, 0, "propose_pay", &args(&[&b], &[5])),
    );
    agree(&mut n, 7);
    done(&mut n, 0, &w, "execute", &u64le(7));
    let had = n.c.state.acct(&b).balance;
    done(
        &mut n,
        0,
        &w,
        "propose_call",
        &call(&outer, 0, "execute", &u64le(0)),
    );
    agree(&mut n, 8); // bob pays 2 coins for this
    done(&mut n, 0, &w, "execute", &u64le(8));
    assert_eq!(n.c.state.acct(&b).balance, had - 2 + 5);
}

/// 1,000 random calls by three people, of whom two or three are owners at a time, against a model.
#[test]
fn multisig_random_use_matches_the_model() {
    struct P {
        set: u64,
        votes: [bool; 3],
        pay: Option<u64>,
        owners: Option<(u64, Vec<usize>)>,
    }
    let mut d = Dice(20261225);
    let mut n = Net::new(3);
    let all: Vec<Address> = (0..3).map(|i| n.addr(i)).collect();
    let w = wallet(&mut n);
    let to = [7u8; 32];
    let (mut coins, mut paid, mut need, mut own, mut set) =
        (1_000u64, 0u64, 2u64, vec![0, 1, 2], 0);
    let mut open: BTreeMap<u64, P> = BTreeMap::new();
    let (mut next, mut yes, mut no, mut changes, mut payments) = (0u64, 0, 0, 0, 0);
    for step in 0..1_000 {
        let u = d.pick(3) as usize;
        // mostly one of the newest that can still be done, sometimes any number
        let ids: Vec<u64> = open
            .iter()
            .filter(|(_, p)| p.set == set)
            .map(|x| *x.0)
            .collect();
        let id = match (ids.len() as u64, d.pick(6)) {
            (0, _) | (_, 0) => next.saturating_sub(d.pick(4)),
            (k, _) => ids[(k - 1 - d.pick(k.min(3))) as usize],
        };
        let mine = own.contains(&u);
        let live = open.get(&id).is_some_and(|p| p.set == set);
        let (method, input, want) = match d.pick(10) {
            0 | 1 => {
                let x = 1 + d.pick(300);
                if mine {
                    let mut votes = [false; 3];
                    votes[u] = true;
                    open.insert(
                        next,
                        P {
                            set,
                            votes,
                            pay: Some(x),
                            owners: None,
                        },
                    );
                    next += 1;
                }
                ("propose_pay", args(&[&to], &[x]), mine)
            }
            2 => {
                let mut who: Vec<usize> = (0..3).collect();
                who.rotate_left(d.pick(3) as usize);
                who.truncate(2 + d.pick(2) as usize);
                let k = 1 + d.pick(who.len() as u64);
                let input = owners(k, &who.iter().map(|i| all[*i]).collect::<Vec<_>>());
                if mine {
                    let mut votes = [false; 3];
                    votes[u] = true;
                    open.insert(
                        next,
                        P {
                            set,
                            votes,
                            pay: None,
                            owners: Some((k, who)),
                        },
                    );
                    next += 1;
                }
                ("propose_owners", input, mine)
            }
            3..=5 => {
                let seen = if live {
                    digest(&n, &w, id)
                } else {
                    vec![1; 32]
                };
                let ok = mine && live && !open[&id].votes[u];
                if ok {
                    open.get_mut(&id).unwrap().votes[u] = true;
                }
                ("approve", [u64le(id), seen].concat(), ok)
            }
            6 => {
                let ok = mine && live && open[&id].votes[u];
                if ok {
                    let p = open.get_mut(&id).unwrap();
                    p.votes[u] = false;
                    if p.votes == [false; 3] {
                        open.remove(&id);
                    }
                }
                ("revoke", u64le(id), ok)
            }
            _ => {
                let enough = live && {
                    let p = &open[&id];
                    p.votes.iter().filter(|v| **v).count() as u64 >= need
                        && p.pay.is_none_or(|x| x <= coins)
                };
                let ok = mine && enough;
                if ok {
                    let p = open.remove(&id).unwrap();
                    if let Some(x) = p.pay {
                        coins -= x;
                        paid += x;
                        payments += 1;
                    }
                    if let Some((k, who)) = p.owners {
                        (need, own) = (k, who);
                        set += 1;
                        changes += 1;
                    }
                }
                ("execute", u64le(id), ok)
            }
        };
        let r = n.call(u, &w, method, &input, 0);
        assert_eq!(r.ok, want, "step {step}: {method} {id} by {u}: {}", r.error);
        if r.ok {
            yes += 1
        } else {
            no += 1
        }
        if coins < 200 {
            pay(&mut n, u, &w, 1_000);
            coins += 1_000;
        }
        assert_eq!(n.c.state.acct(&w).balance, coins, "step {step}");
        assert_eq!(n.c.state.acct(&to).balance, paid, "step {step}");
        let now: Vec<Address> = own.iter().map(|i| all[*i]).collect();
        assert_eq!(n.view(&w, "owners_of", b"").ret, owners(need, &now));
        for (id, p) in &open {
            let v = n.view(&w, "proposal", &u64le(*id));
            assert_eq!(v.ok, p.set == set, "step {step}, proposal {id}");
            if v.ok {
                let bits = num(&v.ret[64..72]);
                for (at, i) in own.iter().enumerate() {
                    assert_eq!(bits >> at & 1 == 1, p.votes[*i], "step {step}");
                }
            }
        }
    }
    println!("{yes} done, {no} refused, {changes} changes of owners, {payments} payments");
    assert!(yes > 400 && no > 200 && changes >= 10 && payments >= 10);
}

// ---------- time lock ----------

fn lock_input(to: &Address, start: u64, cliff: u64, end: u64, c: u64) -> Vec<u8> {
    args(&[to], &[start, cliff, end, c])
}
fn clock(n: &mut Net) -> Address {
    let (t, r) = n.deploy(0, TIMELOCK, b"");
    assert!(r.ok, "{}", r.error);
    t
}
/// Empty blocks until the next one has height `h`.
pub(super) fn until(n: &mut Net, h: u64) {
    while n.c.height() + 1 < h {
        n.block(&[]);
    }
    assert_eq!(n.c.height() + 1, h);
}

#[test]
fn timelock_all_at_once() {
    let mut n = Net::new(3);
    let t = clock(&mut n);
    let b = n.addr(1);
    let end = n.c.height() + 8;
    let r = n.call(0, &t, "lock_coins", &lock_input(&b, end, end, end, 0), 700);
    assert!(r.ok, "{}", r.error);
    assert_eq!(num(&r.ret), 0);
    assert_eq!(n.c.state.acct(&t).balance, 700);
    let v = n.view(&t, "lock", &u64le(0)).ret;
    assert_eq!(num(&v[..8]), 0);
    assert_eq!(v[8..40], [0; 32]);
    assert_eq!((&v[40..72], &v[72..104]), (&n.addr(0)[..], &b[..]));
    assert_eq!(num(&v[104..112]), 700);
    assert_eq!(
        n.view(&t, "locks_of", &args(&[&b], &[0])).ret,
        args(&[], &[1, 0])
    );
    refused(
        &mut n,
        0,
        &t,
        "claim",
        &u64le(0),
        0,
        "only the receiver can do this",
    );
    refused(
        &mut n,
        0,
        &t,
        "cancel",
        &u64le(0),
        0,
        "this lock cannot be cancelled",
    );
    until(&mut n, end - 1);
    refused(
        &mut n,
        1,
        &t,
        "claim",
        &u64le(0),
        0,
        "nothing can be taken yet",
    );
    let had = n.c.state.acct(&b).balance;
    let r = done(&mut n, 1, &t, "claim", &u64le(0)); // in block `end`, not one earlier
    assert_eq!((num(&r.ret), n.c.height()), (700, end));
    assert_eq!(n.c.state.acct(&b).balance, had + 700 - 2);
    refused(
        &mut n,
        1,
        &t,
        "claim",
        &u64le(0),
        0,
        "no such lock, or all of it was taken",
    );
}

#[test]
fn timelock_little_by_little_and_cancelled() {
    let mut n = Net::new(3);
    let t = clock(&mut n);
    let (a, b) = (n.addr(0), n.addr(1));
    let s = n.c.height() + 1;
    // 1,000 over 30 blocks, nothing before 10 of them
    let r = n.call(
        0,
        &t,
        "lock_coins",
        &lock_input(&b, s, s + 10, s + 30, 1),
        1_000,
    );
    assert!(r.ok, "{}", r.error);
    until(&mut n, s + 9);
    refused(
        &mut n,
        1,
        &t,
        "claim",
        &u64le(0),
        0,
        "nothing can be taken yet",
    );
    assert_eq!(num(&done(&mut n, 1, &t, "claim", &u64le(0)).ret), 333); // 1000 * 10 / 30
    assert_eq!(num(&done(&mut n, 1, &t, "claim", &u64le(0)).ret), 366 - 333);
    refused(
        &mut n,
        1,
        &t,
        "cancel",
        &u64le(0),
        0,
        "only who made the lock can do this",
    );
    until(&mut n, s + 20);
    let had = n.c.state.acct(&a).balance;
    // in block s + 20: 666 have grown and stay, 334 go back
    assert_eq!(num(&done(&mut n, 0, &t, "cancel", &u64le(0)).ret), 334);
    assert_eq!(n.c.state.acct(&a).balance, had + 334 - 2);
    refused(
        &mut n,
        0,
        &t,
        "cancel",
        &u64le(0),
        0,
        "this lock cannot be cancelled",
    );
    assert_eq!(num(&n.view(&t, "lock", &u64le(0)).ret[..8]), 666 - 366);
    assert_eq!(num(&done(&mut n, 1, &t, "claim", &u64le(0)).ret), 300);
    assert_eq!(n.c.state.acct(&t).balance, 0);
    // cancelled before the cliff: nothing had grown, the lock is gone
    let s = n.c.height() + 1;
    n.call(
        0,
        &t,
        "lock_coins",
        &lock_input(&b, s, s + 50, s + 90, 1),
        80,
    );
    assert_eq!(num(&done(&mut n, 0, &t, "cancel", &u64le(1)).ret), 80);
    refused(
        &mut n,
        1,
        &t,
        "claim",
        &u64le(1),
        0,
        "no such lock, or all of it was taken",
    );
    // at the end there is nothing to cancel
    let s = n.c.height() + 1;
    n.call(0, &t, "lock_coins", &lock_input(&b, s, s, s + 1, 1), 80);
    refused(
        &mut n,
        0,
        &t,
        "cancel",
        &u64le(2),
        0,
        "all of it has grown already",
    );
}

#[test]
fn timelock_refuses_what_makes_no_sense() {
    let mut n = Net::new(3);
    let t = clock(&mut n);
    let b = n.addr(1);
    let h = 1_000;
    let order = "the heights must be in order: start, cliff, end";
    for (input, coins, why) in [
        (lock_input(&b, h, h, h, 0), 0, "there is nothing to lock"),
        (
            lock_input(&[0; 32], h, h, h, 0),
            5,
            "nobody has the zero address",
        ),
        (
            lock_input(&t, h, h, h, 0),
            5,
            "the time lock cannot be the receiver",
        ),
        (lock_input(&b, h + 1, h, h + 2, 0), 5, order),
        (lock_input(&b, h, h + 3, h + 2, 0), 5, order),
        (lock_input(&b, 1, 1, 2, 0), 5, "the end is in the past"),
        (
            lock_input(&b, h, h, u64::MAX, 0),
            5,
            "the end is too far away",
        ),
        (lock_input(&b, h, h, h, 2), 5, "cancellable must be 0 or 1"),
        (args(&[&b], &[h, h, h]), 5, "input too short"),
        (args(&[&b], &[h, h, h, 0, 0]), 5, "unexpected extra input"),
    ] {
        refused(&mut n, 0, &t, "lock_coins", &input, coins, why);
    }
    for m in ["claim", "cancel"] {
        refused(
            &mut n,
            0,
            &t,
            m,
            &u64le(0),
            0,
            "no such lock, or all of it was taken",
        );
        refused(&mut n, 0, &t, m, &u64le(0), 3, "this call takes no coins");
    }
    // tokens
    let tok = token(&mut n, 100);
    let with =
        |token: &Address, x: u64| [args(&[token], &[x]), lock_input(&b, h, h, h, 0)].concat();
    let ask = "the token refused: approve this contract first";
    refused(&mut n, 0, &t, "lock_tokens", &with(&tok, 5), 0, ask);
    refused(
        &mut n,
        0,
        &t,
        "lock_tokens",
        &with(&tok, 0),
        0,
        "there is nothing to lock",
    );
    refused(
        &mut n,
        0,
        &t,
        "lock_tokens",
        &with(&tok, 5),
        1,
        "this call takes no coins",
    );
    refused(
        &mut n,
        0,
        &t,
        "lock_tokens",
        &with(&[0; 32], 5),
        0,
        "nobody has the zero address",
    );
    let no = "this contract does not answer like a token";
    for a in [[8; 32], t] {
        refused(&mut n, 0, &t, "lock_tokens", &with(&a, 5), 0, no);
    }
    let own = [args(&[&tok], &[5]), lock_input(&tok, h, h, h, 0)].concat();
    refused(
        &mut n,
        0,
        &t,
        "lock_tokens",
        &own,
        0,
        "a token cannot be its own receiver",
    );
}

/// A token that takes a tenth of each transfer for itself would leave the last receiver without: refused.
#[test]
fn timelock_refuses_a_token_that_delivers_less() {
    let wat = br#"(module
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
        (call $set (i32.const 0) (i32.const 1) (i32.const 8) (i32.const 8))))"#;
    let code = wat::parse_bytes(wat).unwrap();
    let mut n = Net::new(3);
    let t = clock(&mut n);
    let (tok, r) = n.deploy(0, &code, b"");
    assert!(r.ok, "{}", r.error);
    let input = [
        args(&[&tok], &[100]),
        lock_input(&n.addr(1), 500, 500, 500, 0),
    ]
    .concat();
    let why = "the token did not deliver the whole amount";
    refused(&mut n, 0, &t, "lock_tokens", &input, 0, why);
}

/// 500 random calls on coin and token locks of three people, against a model of a few lines. After each: every balance, what each lock
/// says, and the contract holds exactly what the locks still owe.
#[test]
fn timelock_random_use_matches_the_model() {
    #[derive(Clone)]
    struct L {
        tok: bool,
        from: usize,
        to: usize,
        amount: u64,
        taken: u64,
        h: (u64, u64, u64),
        c: bool,
    }
    let grown = |l: &L, h: u64| match l.h {
        (_, cliff, _) if h < cliff => 0,
        (_, _, end) if h >= end => l.amount,
        (s, _, e) => (l.amount as u128 * (h - s) as u128 / (e - s) as u128) as u64,
    };
    let mut d = Dice(424242);
    let mut n = Net::new(3);
    let t = clock(&mut n);
    let tok = token(&mut n, 30_000_000_000);
    let who: Vec<Address> = (0..3).map(|i| n.addr(i)).collect();
    for a in &who[1..] {
        done(&mut n, 0, &tok, "transfer", &args(&[a], &[10_000_000_000]));
    }
    for u in 0..3 {
        done(&mut n, u, &tok, "approve", &args(&[&t], &[0, u64::MAX]));
    }
    let mut have = [10_000_000_000u64; 3]; // tokens
    let mut locks: BTreeMap<u64, L> = BTreeMap::new();
    let (mut next, mut yes, mut no) = (0u64, BTreeMap::new(), 0);
    for step in 0..500 {
        let (u, h) = (d.pick(3) as usize, n.c.height() + 1);
        let id = next.saturating_sub(1 + d.pick(8));
        let coins: Vec<u64> = who.iter().map(|a| n.c.state.acct(a).balance).collect();
        let mut change = [0i64; 3];
        let (method, input, value, want) = match d.pick(10) {
            0..=3 => {
                let tokens = d.pick(2) == 1;
                let amount = if tokens {
                    1 + d.pick(4_000_000_000)
                } else {
                    1 + d.pick(3_000)
                };
                let s = (h + d.pick(12)).saturating_sub(6);
                let cliff = s + d.pick(10);
                let end = cliff + d.pick(25);
                let (to, c) = (d.pick(3) as usize, d.pick(2));
                let ok = end > h && (!tokens || have[u] >= amount);
                if ok {
                    let l = L {
                        tok: tokens,
                        from: u,
                        to,
                        amount,
                        taken: 0,
                        h: (s, cliff, end),
                        c: c == 1,
                    };
                    locks.insert(next, l);
                    next += 1;
                    if tokens {
                        have[u] -= amount
                    } else {
                        change[u] -= amount as i64
                    }
                }
                let rest = lock_input(&who[to], s, cliff, end, c);
                if tokens {
                    (
                        "lock_tokens",
                        [args(&[&tok], &[amount]), rest].concat(),
                        0,
                        ok,
                    )
                } else {
                    ("lock_coins", rest, amount, ok)
                }
            }
            4..=7 => {
                let x = locks.get(&id).map_or(0, |l| grown(l, h) - l.taken);
                let ok = x > 0 && locks[&id].to == u;
                if ok {
                    let l = locks.get_mut(&id).unwrap();
                    l.taken += x;
                    if l.tok {
                        have[u] += x
                    } else {
                        change[u] += x as i64
                    }
                    if l.taken == l.amount {
                        locks.remove(&id);
                    }
                }
                ("claim", u64le(id), 0, ok)
            }
            _ => {
                let back = locks.get(&id).map_or(0, |l| l.amount - grown(l, h));
                let ok = back > 0 && locks[&id].from == u && locks[&id].c;
                if ok {
                    let l = locks.get_mut(&id).unwrap();
                    l.amount -= back;
                    l.h = (h, h, h);
                    l.c = false;
                    if l.tok {
                        have[u] += back
                    } else {
                        change[u] += back as i64
                    }
                    if l.taken == l.amount {
                        locks.remove(&id);
                    }
                }
                ("cancel", u64le(id), 0, ok)
            }
        };
        let r = n.call(u, &t, method, &input, value);
        assert_eq!(r.ok, want, "step {step}: {method} {id} by {u}: {}", r.error);
        if r.ok {
            *yes.entry(method).or_insert(0) += 1
        } else {
            no += 1
        }
        change[u] -= vm::gas_fee(GAS) as i64;
        for i in 0..3 {
            let now = n.c.state.acct(&who[i]).balance;
            assert_eq!(
                now as i64,
                coins[i] as i64 + change[i],
                "step {step}: coins of {i}"
            );
            assert_eq!(
                n.view_u64(&tok, "balance_of", &who[i]),
                have[i],
                "step {step}"
            );
        }
        let owed = |tokens| -> u64 {
            let of = locks.values().filter(|l| l.tok == tokens);
            of.map(|l| l.amount - l.taken).sum()
        };
        assert_eq!(n.c.state.acct(&t).balance, owed(false), "step {step}");
        assert_eq!(
            n.view_u64(&tok, "balance_of", &t),
            owed(true),
            "step {step}"
        );
        for (id, l) in &locks {
            let v = n.view(&t, "lock", &u64le(*id)).ret;
            assert_eq!(
                num(&v[..8]),
                grown(l, n.c.height()) - l.taken,
                "step {step}, lock {id}"
            );
        }
    }
    println!(
        "{yes:?} done, {no} refused, {next} locks, {} still open",
        locks.len()
    );
    for (m, least) in [
        ("lock_coins", 20),
        ("lock_tokens", 20),
        ("claim", 40),
        ("cancel", 10),
    ] {
        assert!(yes[m] >= least, "{m}: {}", yes[m]);
    }
    assert!(no > 100);
}

/// What it costs, so that people know how much gas to buy.
#[test]
fn what_the_wallet_contracts_cost() {
    let mut n = Net::new(3);
    let w = wallet(&mut n);
    let b = n.addr(1);
    let show = |what: &str, r: Receipt| {
        assert!(r.ok, "{what}: {}", r.error);
        println!("{what}: {} gas", r.gas_used);
        assert!(r.gas_used < 1_000_000);
    };
    show(
        "propose_pay",
        n.call(0, &w, "propose_pay", &args(&[&b], &[5]), 0),
    );
    let ap = approve(&n, &w, 0);
    show("approve", n.call(1, &w, "approve", &ap, 0));
    show("execute", n.call(1, &w, "execute", &u64le(0), 0));
    let t = clock(&mut n);
    let h = n.c.height() + 1;
    show(
        "lock_coins",
        n.call(0, &t, "lock_coins", &lock_input(&b, h, h, h + 9, 0), 90),
    );
    show("claim", n.call(1, &t, "claim", &u64le(0), 0));
    let tok = token(&mut n, 100);
    n.call(0, &tok, "approve", &args(&[&t], &[0, 50]), 0);
    let input = [args(&[&tok], &[50]), lock_input(&b, h, h, h + 99, 0)].concat();
    show("lock_tokens", n.call(0, &t, "lock_tokens", &input, 0));
    show("claim tokens", n.call(1, &t, "claim", &u64le(1), 0));
}

// ---------- the node's list of coins that contracts sent ----------

/// Which coins a contract sent is in no receipt. The node notes it while it executes a block; the notes are not in the encoded state, the state
/// root or a comparison of two states. The index made of them says who got what, also after a version without it followed the chain.
#[test]
fn coins_sent_by_contracts_are_listed() {
    use crate::store::{BY_HOLDER, BY_TX, Item, Role, Store};
    let mut n = Net::new(3);
    let mut ran: Vec<(Block, Ran)> = vec![];
    let keep = |n: &Net, ran: &mut Vec<_>| ran.push((n.c.tip().clone(), n.c.state.v3.ran()));
    let (a, b) = (n.addr(0), n.addr(1));
    let (w, _) = n.deploy(0, MULTISIG, &owners(1, &[a, b]));
    keep(&n, &mut ran);
    let (piggy, _) = n.deploy(0, PIGGY, b"");
    keep(&n, &mut ran);
    pay(&mut n, 0, &w, 1_000);
    keep(&n, &mut ran);
    assert!(
        n.c.state.v3.sent.0.is_empty(),
        "an ordinary payment is no contract's"
    );
    let go = |n: &mut Net, ran: &mut Vec<_>, u: usize, c: &Address, m: &str, i: &[u8], v: u64| {
        let r = n.call(u, c, m, i, v);
        ran.push((n.c.tip().clone(), n.c.state.v3.ran()));
        r
    };
    let call = |to: &Address, coins: u64, m: &str, input: &[u8]| {
        [
            &args(&[to], &[coins, m.len() as u64])[..],
            m.as_bytes(),
            input,
        ]
        .concat()
    };
    // the coins a caller sends along are in the transaction already
    assert!(go(&mut n, &mut ran, 0, &piggy, "deposit", b"", 40).ok);
    assert!(n.c.state.v3.sent.0.is_empty());
    assert!(
        go(
            &mut n,
            &mut ran,
            0,
            &w,
            "propose_pay",
            &args(&[&b], &[70]),
            0
        )
        .ok
    );
    let paid = go(&mut n, &mut ran, 0, &w, "execute", &u64le(0), 0);
    assert!(paid.ok);
    let noted = |n: &Net| -> Vec<(Address, Address, u64)> {
        let v = &n.c.state.v3.sent.0;
        v.iter().map(|x| (x.from, x.to, x.amount)).collect()
    };
    assert_eq!(noted(&n), [(w, b, 70)]);
    // the notes are nowhere in the state
    let mut bare = n.c.state.clone();
    bare.v3.sent = Notes::default();
    assert_eq!(
        crate::codec::to_vec(&bare).unwrap(),
        crate::codec::to_vec(&n.c.state).unwrap()
    );
    assert_eq!(state_root(&bare), state_root(&n.c.state));
    assert_eq!(bare, n.c.state);
    // from contract to contract, and one that fails: nothing
    go(
        &mut n,
        &mut ran,
        0,
        &w,
        "propose_call",
        &call(&piggy, 30, "deposit", b""),
        0,
    );
    assert!(go(&mut n, &mut ran, 1, &w, "execute", &u64le(1), 0).ok);
    assert_eq!(noted(&n), [(w, piggy, 30)]);
    go(
        &mut n,
        &mut ran,
        0,
        &w,
        "propose_pay",
        &args(&[&b], &[5_000]),
        0,
    );
    assert!(!go(&mut n, &mut ran, 0, &w, "execute", &u64le(2), 0).ok);
    assert!(noted(&n).is_empty(), "a failed call sent nothing");
    // two in one block, one transaction each
    let one = |n: &Net, u: usize, input: Vec<u8>| {
        let kind = TxKind::Call {
            contract: piggy,
            method: "withdraw".into(),
            input,
            amount: 0,
            gas: GAS,
        };
        n.tx(u, kind, 2)
    };
    assert!(go(&mut n, &mut ran, 1, &piggy, "deposit", b"", 9).ok);
    let txs = [one(&n, 0, u64le(15)), one(&n, 1, u64le(9))];
    assert!(n.block(&txs).is_empty());
    keep(&n, &mut ran);
    assert_eq!(n.c.state.v3.sent.0.len(), 2);

    let dir = std::env::temp_dir().join(format!("qchain-sent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let genesis = n.c.block_full(0).unwrap().header.hash();
    let s = Store::open(&dir, CID, genesis, Some(Role::Rpc), true).unwrap();
    let put = |s: &Store, part: &[(Block, Ran)]| {
        for (block, r) in part {
            let item = Item {
                stored: None,
                block,
                receipts: &r.0,
                sent: &r.1,
            };
            s.commit(&[item]).unwrap();
        }
    };
    put(&s, &ran);
    assert_eq!((s.sent_from(), s.begin_sent().unwrap()), (1, None));
    let of = |s: &Store, by: u8, x: &[u8; 32]| -> Vec<(Address, Address, u64)> {
        s.sent(by, x, 100)
            .into_iter()
            .map(|x| (x.2, x.3, x.4))
            .collect()
    };
    assert_eq!(
        of(&s, BY_HOLDER, &b),
        [(piggy, b, 9), (w, b, 70)],
        "newest first"
    );
    assert_eq!(of(&s, BY_HOLDER, &a), [(piggy, a, 15)]);
    assert_eq!(of(&s, BY_HOLDER, &w), [(w, piggy, 30), (w, b, 70)]);
    assert_eq!(of(&s, BY_HOLDER, &piggy).len(), 3);
    assert_eq!(of(&s, BY_TX, &paid.tx), [(w, b, 70)]);
    assert_eq!(s.sent(BY_HOLDER, &b, 1).len(), 1);
    // as an older version leaves it, in the middle of the chain: known from the next block on, and it says so
    s.clear_indexes().unwrap();
    let cut = ran.len() - 1;
    put(&s, &ran[..cut]);
    s.forget_tokens();
    let top = ran[cut - 1].0.header.height;
    assert_eq!(s.begin_sent().unwrap(), Some(top + 1));
    assert_eq!(s.begin_sent().unwrap(), None, "said once");
    put(&s, &ran[cut..]);
    assert_eq!(s.sent_from(), top + 1);
    assert_eq!(of(&s, BY_HOLDER, &b), [(piggy, b, 9)]);
    drop(s);
    std::fs::remove_dir_all(&dir).ok();
}
