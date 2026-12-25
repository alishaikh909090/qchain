//! What only protocol 5 has (docs/PROTOCOL_SPEC.md §17), each time beside what protocol 3 does.
use super::contract_tests::*;
use crate::chain::*;
use crate::crypto::*;
use crate::demo::{CID, finalize, invariants};
use crate::rules::{COIN, rules};
use crate::vm;

const NOW: u64 = 1_798_000_000_000;

/// Four validators with these stakes (coins), and one user with a million.
struct Four {
    c: Chain,
    vals: Vec<Keypair>,
    user: Keypair,
    supply: u64,
}
impl Four {
    fn new(protocol: u32, stakes: [u64; 4]) -> Four {
        let coin = rules(protocol).coin;
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let user = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: (vals.iter().zip(stakes))
                .map(|(v, s)| (v.pk.clone(), s * coin))
                .collect(),
            alloc: vec![(user.address(), 1_000_000 * coin)],
        };
        Four {
            c: Chain::from_genesis_protocol(&g, protocol),
            vals,
            user,
            supply: (stakes.iter().sum::<u64>() + 1_000_000) * coin,
        }
    }
    fn leader(&self) -> Address {
        self.c.proposer_for(self.c.height() + 1, 0)
    }
    fn made(&self, txs: &[Tx], time: u64) -> (Block, Vec<(Hash, Reject)>) {
        let votes = self.c.tip().votes.clone();
        let (b, d) = self.c.propose(self.leader(), 0, txs, votes, time);
        let active = |i: &usize| self.c.state.is_active(&self.vals[*i].address());
        let who: Vec<usize> = (0..4).filter(active).collect();
        (finalize(&self.vals, b, &who), d)
    }
    fn commit(&mut self, b: Block) {
        self.c.commit(b).unwrap();
        invariants(&self.c, self.supply);
    }
    fn block(&mut self, txs: &[Tx], time: u64) {
        let (b, d) = self.made(txs, time);
        assert!(d.is_empty(), "{d:?}");
        self.commit(b);
    }
    /// A coin for each fee that validator `i` has to pay.
    fn fund(&mut self, i: usize, time: u64) {
        let (to, amount) = (self.vals[i].address(), 100 * COIN);
        let t = self.tx(&self.user, TxKind::Transfer { to, amount }, COIN);
        self.block(&[t], time);
    }
    fn tx(&self, k: &Keypair, kind: TxKind, fee: u64) -> Tx {
        Tx::build(k, kind, fee, self.c.state.acct(&k.address()).nonce, CID)
    }
}

/// F62. Up to protocol 3 the hash of a block chooses the next leader, and the leader chooses the hash: with another time in the header, of which it has
/// thousands. Here a validator with a tenth of the stake leads every block from the first one that is its turn. Under protocol 5 it gets its tenth.
#[test]
fn a_leader_cannot_choose_the_next_one() {
    let mut led = [0, 0];
    for (i, protocol) in [3, 5].into_iter().enumerate() {
        let mut n = Four::new(protocol, [100_000, 300_000, 300_000, 300_000]);
        let cheat = n.vals[0].address();
        let mut time = NOW;
        while n.leader() != cheat {
            time += 1000;
            n.block(&[], time);
        }
        for _ in 0..60 {
            time += 1000;
            let ours = n.leader() == cheat;
            led[i] += ours as usize;
            let (mut b, _) = n.made(&[], time);
            if ours && protocol == 3 {
                // any time up to 15 s ahead gets the others' votes, and the state does not depend on it
                let next = |b: &Block| {
                    pick_proposer(
                        &n.c.state.active_set(),
                        &b.header.hash(),
                        b.header.height + 1,
                        0,
                    )
                };
                while next(&b) != cheat {
                    b.header.time += 1;
                }
                assert!(b.header.time < time + 15_000);
                b.votes.clear();
                b = finalize(&n.vals, b, &[0, 1, 2, 3]);
            } else if ours {
                // the same attempt: whatever it does with its block, the next one is not its own
                let mut after = vec![];
                for ahead in 0..20 {
                    let mut one = Chain::from_genesis_protocol(
                        &Genesis {
                            chain_id: CID,
                            validators: vec![],
                            alloc: vec![],
                        },
                        5,
                    );
                    let t = n.tx(
                        &n.user,
                        TxKind::Transfer {
                            to: [7; 32],
                            amount: 1 + ahead,
                        },
                        COIN,
                    );
                    let (x, _) = n.made(&[t], time + ahead * 700);
                    one.state = n.c.validate_proposal(&x).unwrap();
                    one.blocks.push(x);
                    after.push(one.proposer_for(b.header.height + 1, 0));
                }
                after.dedup();
                assert_eq!(after.len(), 1);
                assert_ne!(after[0], cheat);
            }
            n.commit(b);
        }
    }
    assert_eq!(led[0], 60, "protocol 3: every single block");
    assert!(
        (5..=7).contains(&led[1]),
        "protocol 5: a tenth, but {}",
        led[1]
    );
}

/// The new coins are for the time that went by, whoever leads and however many blocks there are.
#[test]
fn the_reward_is_for_time() {
    let minted = |every: u64| {
        let mut n = Four::new(5, [100_000; 4]);
        for t in (0..=120_000).step_by(every as usize) {
            n.block(&[], NOW + t);
        }
        n.block(&[], NOW + 120_000); // pays for the last stretch
        n.c.state.minted
    };
    let want = 120 * 30 * COIN;
    for every in [1_000, 2_500, 30_000, 60_000] {
        assert_eq!(minted(every), want, "a block every {every} ms");
    }
    // protocol 3 makes thirty times as many for the same two minutes
    let old = |every: u64| {
        let mut n = Four::new(3, [100_000; 4]);
        (0..120_000 / every).for_each(|i| n.block(&[], NOW + i * every));
        n.c.state.minted
    };
    assert_eq!((old(1_000), old(30_000)), (120_000, 4_000));

    // a chain that stood still for ten days gets one minute of it
    let mut n = Four::new(5, [100_000; 4]);
    n.block(&[], NOW);
    assert_eq!(n.c.state.minted, 0, "the time since 1970 is not paid");
    n.block(&[], NOW + 864_000_000);
    assert_eq!(n.c.state.minted, 0);
    n.block(&[], NOW + 864_000_500);
    assert_eq!(n.c.state.minted, 60 * 30 * COIN);
    n.block(&[], NOW + 864_000_500);
    assert_eq!(n.c.state.minted, (60_000 + 500) * 30_000);

    // what a leader gets does not depend on the time it writes itself, and time does not go back
    let gets = |time: u64| {
        let (b, _) = n.made(&[], time);
        let s = n.c.validate_proposal(&b).unwrap();
        (s.minted, s.acct(&b.header.proposer).balance)
    };
    let tip = n.c.tip().header.time;
    assert_eq!(gets(tip), gets(tip + 15_000));
    let (mut b, _) = n.made(&[], tip);
    b.header.time -= 1;
    assert!(matches!(n.c.validate_proposal(&b), Err(Reject::BadTime)));
}

/// Delegators get their share of it as before (`invariants` counts every coin after every block).
#[test]
fn delegators_share_the_reward_for_time() {
    let mut n = Four::new(5, [100_000; 4]);
    let (user, v0) = (n.user.address(), n.vals[0].address());
    let small = TxKind::Delegate {
        validator: v0,
        amount: 1_000 * COIN - 1,
    };
    let t = n.tx(&n.user, small, COIN);
    assert!(matches!(
        n.made(&[t], NOW).1[0].1,
        Reject::DelegationTooSmall
    ));
    let t = n.tx(
        &n.user,
        TxKind::Delegate {
            validator: v0,
            amount: 100_000 * COIN,
        },
        COIN,
    );
    n.block(&[t], NOW);
    let mut led = 0;
    for i in 1..=50 {
        led += (i > 1 && n.leader() == v0) as u64;
        n.block(&[], NOW + i * 1_000);
    }
    // half of v0's stake is the user's: half of 30 coins for each block v0 led, minus a tenth
    let owed = n.c.state.pending_reward(&v0, &user);
    assert!(
        owed.abs_diff(led * 13_500_000) <= led,
        "{owed} for {led} blocks"
    );
    assert!(
        (19..=21).contains(&led),
        "two fifths of the stake: {led} of 50"
    );
    let had = n.c.state.acct(&user).balance;
    let t = n.tx(&n.user, TxKind::ClaimRewards { validator: v0 }, COIN / 10);
    n.block(&[t], NOW + 60_000);
    assert!(n.c.state.acct(&user).balance > had + owed - COIN / 10 - 1);
}

/// A leader cannot carry transactions for less than the lowest fee, its own included.
#[test]
fn the_lowest_fee_is_a_rule() {
    for (protocol, fee, ok) in [(3, 0, true), (5, 99_999, false), (5, 100_000, true)] {
        let n = Four::new(protocol, [100_000; 4]);
        let t = n.tx(
            &n.user,
            TxKind::Transfer {
                to: [7; 32],
                amount: 5,
            },
            fee,
        );
        let (b, dropped) = n.made(std::slice::from_ref(&t), NOW);
        assert_eq!(dropped.is_empty(), ok, "{dropped:?}");
        if !ok {
            assert!(matches!(dropped[0].1, Reject::FeeTooLow));
            let mut b = b;
            b.txs = vec![t];
            b.header.tx_root = tx_root(&b.txs);
            assert!(matches!(n.c.validate_proposal(&b), Err(Reject::FeeTooLow)));
        }
    }
    let mut n = Four::new(5, [100_000; 4]);
    // gas and the lowest fee are not added; the higher one counts
    let call = |gas| TxKind::Call {
        contract: [1; 32],
        method: "x".into(),
        input: vec![],
        amount: 0,
        gas,
    };
    for (gas, fee, ok) in [
        (1, 99_999, false),
        (1, 100_000, true),
        (100_001, 100_000, false),
        (100_001, 100_001, true),
    ] {
        let t = n.tx(&n.user, call(gas), fee);
        assert_eq!(n.made(&[t], NOW).1.is_empty(), ok, "{gas} gas for {fee}");
    }
    // free: coming back from jail, and showing that a validator signed twice
    let t = n.tx(&n.vals[1], TxKind::Unjail, 0);
    assert!(matches!(n.made(&[t], NOW).1[0].1, Reject::NotJailed));
    let sign = |h: u8| {
        let kind = crate::consensus::VoteKind::Prevote;
        SignedVote::sign(&n.vals[2], CID, kind, 1, 0, Some([h; 32])).sig
    };
    // and nothing else, whatever it is
    let (contract, validator, admin) = ([1; 32], n.vals[0].address(), None);
    let (code, input, gas, amount) = (vec![], vec![], 1, COIN);
    for kind in [
        TxKind::Transfer {
            to: [7; 32],
            amount,
        },
        TxKind::Stake { amount },
        TxKind::Unstake { amount },
        TxKind::Delegate { validator, amount },
        TxKind::Undelegate { validator, amount },
        TxKind::SetCommission { bps: 1 },
        TxKind::ClaimRewards { validator },
        TxKind::SetAdmin { contract, admin },
        TxKind::Upgrade {
            contract,
            code: code.clone(),
            input: input.clone(),
            gas,
        },
        TxKind::Deploy {
            code,
            input,
            gas,
            admin,
        },
        call(1),
    ] {
        let t = n.tx(&n.user, kind, 0);
        assert!(matches!(n.made(&[t], NOW).1[0].1, Reject::FeeTooLow));
    }
    let e = Evidence {
        offender: n.vals[2].address(),
        kind: crate::consensus::VoteKind::Prevote,
        height: 1,
        round: 0,
        hash_a: Some([1; 32]),
        sig_a: sign(1),
        hash_b: Some([2; 32]),
        sig_b: sign(2),
    };
    let t = n.tx(&n.vals[1], TxKind::Evidence(Box::new(e)), 0);
    n.block(&[t], NOW);
    assert!(n.c.state.validators[&n.vals[2].address()].tombstoned);
}

/// Stakes are counted in millionths too.
#[test]
fn a_validator_needs_ten_thousand_coins() {
    let mut n = Four::new(5, [100_000; 4]);
    let user = n.user.address();
    for (amount, active) in [(10_000 * COIN - 1, false), (1, true)] {
        let t = n.tx(&n.user, TxKind::Stake { amount }, COIN);
        n.block(&[t], NOW);
        assert_eq!(n.c.state.is_active(&user), active);
    }
    assert_eq!(
        n.c.state.v5.turns.len(),
        4,
        "its first turn is counted from the next block on"
    );
    n.block(&[], NOW);
    assert_eq!(n.c.state.v5.turns.len(), 5);
}

/// Contracts can ask for the time, in a call, in a call from another contract, and in a view.
#[test]
fn contracts_know_the_time() {
    let clock = wat(
        r#"(module (import "env" "time" (func $t (result i64))) (import "env" "set_return" (func $r (param i32 i32)))
        (memory (export "memory") 1)
        (func (export "now") (i64.store (i32.const 0) (call $t)) (call $r (i32.const 0) (i32.const 8))))"#,
    );
    let ask = wat(
        r#"(module (import "env" "call" (func $c (param i32 i32 i32 i32 i32 i64 i64) (result i32)))
        (import "env" "input_read" (func $i (param i32))) (import "env" "return_read" (func $rr (param i32)))
        (import "env" "set_return" (func $r (param i32 i32)))
        (memory (export "memory") 1) (data (i32.const 100) "now")
        (func (export "ask") (call $i (i32.const 0))
          (drop (call $c (i32.const 0) (i32.const 100) (i32.const 3) (i32.const 0) (i32.const 0) (i64.const 0) (i64.const 0)))
          (call $rr (i32.const 0)) (call $r (i32.const 0) (i32.const 8))))"#,
    );
    let deploy = |n: &mut Four, code: &[u8], time| {
        let at = vm::contract_address(&n.user.address(), n.c.state.acct(&n.user.address()).nonce);
        let kind = TxKind::Deploy {
            code: code.to_vec(),
            input: vec![],
            gas: 1_000_000,
            admin: None,
        };
        let t = n.tx(&n.user, kind, rules(n.c.state.protocol).gas_fee(1_000_000));
        n.block(&[t], time);
        (at, n.c.state.v3.receipts[0].clone())
    };
    let mut n = Four::new(5, [100_000; 4]);
    let (c, r) = deploy(&mut n, &clock, NOW);
    assert!(r.ok, "{}", r.error);
    let (a, r) = deploy(&mut n, &ask, NOW);
    assert!(r.ok, "{}", r.error);
    for (contract, method, input, time, want) in [
        (c, "now", vec![], NOW + 1_999, NOW / 1000 + 1),
        (a, "ask", c.to_vec(), NOW + 20_000, NOW / 1000 + 20),
    ] {
        let kind = TxKind::Call {
            contract,
            method: method.into(),
            input: input.clone(),
            amount: 0,
            gas: 1_000_000,
        };
        let t = n.tx(&n.user, kind, COIN);
        n.block(&[t], time);
        let r = &n.c.state.v3.receipts[0];
        assert!(r.ok, "{}", r.error);
        assert_eq!(r.ret, u64le(want));
        n.block(&[], time + 7_000); // a view sees the newest block's time
        let f = view_call(&n.c.state, &contract, method, input, [0; 32], n.c.height()).unwrap();
        assert_eq!(f.ret, u64le((time + 7_000) / 1000));
    }
    let mut old = Four::new(3, [100_000; 4]);
    let r = deploy(&mut old, &clock, NOW).1;
    assert_eq!(r.error, "cannot instantiate (imports or memory)");
}

/// One storage read, whatever the contract asks to see: 12,000, and 2 for each byte that is stored.
#[test]
fn reading_is_paid_by_the_byte() {
    let code = wat(
        r#"(module (import "env" "storage_read" (func $s (param i32 i32 i32 i32) (result i32)))
        (import "env" "storage_write" (func $w (param i32 i32 i32 i32)))
        (import "env" "input_read" (func $i (param i32)))
        (memory (export "memory") 2)
        (func (export "init") (call $w (i32.const 0) (i32.const 1) (i32.const 0) (i32.const 10000)))
        (func (export "read") (call $i (i32.const 0))
          (drop (call $s (i32.const 0) (i32.const 1) (i32.const 100) (i32.load (i32.const 1))))))"#,
    );
    let costs = |protocol: u32| {
        let mut n = Net::new(protocol);
        let (c, r) = n.deploy(0, &code, b"");
        assert!(r.ok, "{}", r.error);
        let cost = |key: u8, cap: u32| {
            let input = [&[key][..], &cap.to_le_bytes()].concat();
            n.view(&c, "read", &input).gas_used
        };
        let nothing = cost(9, 10_000); // no such key
        [0, 10, 10_000, 60_000].map(|cap| cost(0, cap) - nothing)
    };
    assert_eq!(costs(3), [0, 10, 10_000, 10_000]);
    assert_eq!(costs(5), [20_000; 4]);
    // too little gas for the bytes: the read fails, and all of the gas is used
    let mut n = Net::new(5);
    let (c, _) = n.deploy(0, &code, b"");
    let all = |gas| {
        let kind = TxKind::Call {
            contract: c,
            method: "read".into(),
            input: vec![0; 5],
            amount: 0,
            gas,
        };
        n.tx(1, kind, FEE)
    };
    let need = n.view(&c, "read", &[0; 5]).gas_used;
    let (short, enough) = (all(need - 1), all(need));
    let r = n.run(short);
    assert_eq!(
        (r.ok, r.error.as_str(), r.gas_used),
        (false, "out of gas", need - 1)
    );
    let mut again = enough;
    again.body.nonce += 1;
    let again = Tx::build(&n.users[1], again.body.kind, FEE, again.body.nonce, CID);
    assert!(n.run(again).ok);
}

/// Calls inside a contract cost twice as much, everything else the same.
#[test]
fn calls_cost_twice_as_much() {
    let code = |body: &str| {
        wat(&format!(
            r#"(module (memory (export "memory") 1) (table 1 funcref) (elem (i32.const 0) $f) (type $t (func)) (func $f)
            (func (export "run") (local $i i32) (loop $l {body}
              (br_if $l (i32.lt_u (local.tee $i (i32.add (local.get $i) (i32.const 1))) (i32.const 1000))))))"#
        ))
    };
    let used = |protocol: u32, body: &str| {
        let code = code(body);
        let mut n = Net::new(protocol);
        let (c, r) = n.deploy(0, &code, b"");
        assert!(r.ok, "{}", r.error);
        let r = n.call(1, &c, "run", b"", 0);
        assert!(r.ok, "{}", r.error);
        r.gas_used - vm::GAS_CALL_BASE - code.len() as u64 * rules(protocol).gas_call_code_byte
    };
    for (body, more) in [
        ("", 0),
        ("(call $f)", 3),
        ("(call_indirect (type $t) (i32.const 0))", 6),
    ] {
        assert_eq!(used(5, body), used(3, body) + 1000 * more, "{body}");
    }
}

/// A contract hears why the one it called failed.
#[test]
fn a_caller_learns_why() {
    // input: address, then the method's name; answers with what return_read gives after the call
    let ask = wat(
        r#"(module (import "env" "call" (func $c (param i32 i32 i32 i32 i32 i64 i64) (result i32)))
        (import "env" "input_read" (func $i (param i32))) (import "env" "input_len" (func $n (result i32)))
        (import "env" "return_read" (func $rr (param i32))) (import "env" "return_len" (func $rl (result i32)))
        (import "env" "set_return" (func $r (param i32 i32)))
        (memory (export "memory") 1)
        (func (export "ask") (call $i (i32.const 0))
          (drop (call $c (i32.const 0) (i32.const 32) (i32.sub (call $n) (i32.const 32)) (i32.const 0) (i32.const 0) (i64.const 0) (i64.const 100000)))
          (call $rr (i32.const 1000)) (call $r (i32.const 1000) (call $rl))))"#,
    );
    // 85 times a sign of three bytes and one letter: 256 bytes, and with "abort: " before it too many
    let long = "€".repeat(85) + "x";
    let bad = wat(&format!(
        r#"(module (import "env" "abort" (func $a (param i32 i32))) (memory (export "memory") 1)
        (data (i32.const 0) "not today") (data (i32.const 100) "{long}")
        (func (export "says") (call $a (i32.const 0) (i32.const 9)))
        (func (export "long") (call $a (i32.const 100) (i32.const 256)))
        (func (export "trap") (unreachable))
        (func (export "fine"))
        (func (export "spin") (loop (br 0))))"#
    ));
    for protocol in [3, 5] {
        let mut n = Net::new(protocol);
        let (a, _) = n.deploy(0, &ask, b"");
        let (b, r) = n.deploy(0, &bad, b"");
        assert!(r.ok, "{}", r.error);
        let mut hears = |to: &Address, method: &str| {
            let r = n.call(1, &a, "ask", &[&to[..], method.as_bytes()].concat(), 0);
            assert!(r.ok, "{method}: {}", r.error);
            String::from_utf8(r.ret).unwrap()
        };
        for (method, why) in [
            ("says", "abort: not today"),
            ("trap", "trap: unreachable"),
            ("spin", "out of gas"),
            ("none", "no such method"),
            ("init", "no such method"),
            ("fine", ""),
        ] {
            assert_eq!(hears(&b, method), if protocol == 5 { why } else { "" });
        }
        let cut = hears(&b, "long");
        if protocol == 5 {
            assert_eq!(
                cut,
                format!("abort: {}", "€".repeat(83)),
                "{} bytes",
                cut.len()
            );
        }
        assert_eq!(
            hears(&[9; 32], "says"),
            "",
            "nobody there: the status says it"
        );
        assert_eq!(hears(&a, "ask"), "", "already running: the status says it");
    }
}

/// The older protocols' states are encoded as `derive` did it before protocol 5 came; every state survives the way to a file and back.
#[test]
fn states_are_encoded_as_before() {
    #[derive(serde::Serialize)]
    struct Before<'a> {
        accounts: &'a Accounts,
        validators: &'a Validators,
        unbonding: &'a Vec<Unbond>,
        delegations: &'a Delegations,
        minted: u64,
        burned: u64,
        protocol: u32,
        v2: &'a StateV2,
        v3: &'a StateV3,
    }
    for protocol in [1, 2, 3, 5] {
        let mut n = Four::new(protocol, [100_000; 4]);
        let coin = rules(protocol).coin;
        let t = n.tx(
            &n.user,
            TxKind::Delegate {
                validator: n.vals[0].address(),
                amount: 5_000 * coin,
            },
            coin,
        );
        n.block(&[t], NOW);
        let t = n.tx(&n.vals[1], TxKind::Unstake { amount: 7 }, 0);
        if protocol < 5 {
            n.block(&[t], NOW + 1_000);
        }
        n.block(&[], NOW + 2_000);
        let s = &n.c.state;
        let bytes = crate::codec::to_vec(s).unwrap();
        let old = Before {
            accounts: &s.accounts,
            validators: &s.validators,
            unbonding: &s.unbonding,
            delegations: &s.delegations,
            minted: s.minted,
            burned: s.burned,
            protocol: s.protocol,
            v2: &s.v2,
            v3: &s.v3,
        };
        let old = crate::codec::to_vec(&old).unwrap();
        assert_eq!(bytes[..old.len()], old);
        assert_eq!(bytes.len() > old.len(), protocol == 5);
        let back: State = crate::codec::from_slice(&bytes).unwrap();
        assert_eq!(&back, s);
        assert_eq!(state_root(&back), state_root(s));
        assert!(crate::codec::from_slice::<State>(&bytes[..bytes.len() - 1]).is_err());
        if protocol < 3 {
            continue;
        }
        // the part of the state root that is not in the trees
        let rest = rest_v3(s);
        let r = rest_from_bytes(&rest).unwrap();
        assert_eq!((r.minted, r.protocol, &r.v5), (s.minted, protocol, &s.v5));
        assert_eq!(rest_v3(&r), rest);
        for cut in [0, rest.len() / 2, rest.len() - 1] {
            assert!(rest_from_bytes(&rest[..cut]).is_none());
        }
        assert!(rest_from_bytes(&[&rest[..], &[0]].concat()).is_none());
        // the time and whose turn it is are committed to
        if protocol == 5 {
            let root = state_root(s);
            for change in [
                |s: &mut State| s.v5.time += 1,
                |s: &mut State| s.v5.gap += 1,
                |s: &mut State| s.v5.turns[0].1 += 1,
            ] {
                let mut t = s.clone();
                change(&mut t);
                assert_ne!(state_root(&t), root);
            }
        }
    }
}

/// A contract that writes `len` bytes under a key of one byte ("put": key, len), removes it ("del": key), or writes it and fails ("fail").
fn shelf() -> Vec<u8> {
    wat(
        r#"(module (import "env" "storage_write" (func $w (param i32 i32 i32 i32)))
        (import "env" "storage_remove" (func $d (param i32 i32) (result i32)))
        (import "env" "storage_read" (func $s (param i32 i32 i32 i32) (result i32)))
        (import "env" "input_read" (func $i (param i32))) (import "env" "set_return" (func $r (param i32 i32)))
        (memory (export "memory") 2)
        (func $put (export "put") (call $i (i32.const 0)) (call $w (i32.const 0) (i32.const 1) (i32.const 8) (i32.load (i32.const 1))))
        (func $del (export "del") (call $i (i32.const 0)) (drop (call $d (i32.const 0) (i32.const 1))))
        (func (export "fail") (call $put) unreachable)
        (func (export "both") (call $put) (call $del))
        (func (export "get") (call $i (i32.const 0)) (i32.store (i32.const 4) (call $s (i32.const 0) (i32.const 1) (i32.const 100) (i32.const 20000)))
          (call $r (i32.const 4) (i32.const 4))))"#,
    )
}
fn put(key: u8, len: u32) -> Vec<u8> {
    [&[key][..], &len.to_le_bytes()].concat()
}

/// Who stores something leaves a deposit for as long as it is there, and gets it back whoever removes it.
#[test]
fn storing_takes_a_deposit() {
    let mut n = Net::new(5);
    let (c, r) = n.deploy(0, &shelf(), b"");
    assert!(r.ok, "{}", r.error);
    let free = |n: &Net| [0, 1, 2].map(|u| n.c.state.acct(&n.addr(u)).balance);
    // what one call changes in the coins that each of the three can spend, its fee left out
    let go = |n: &mut Net, u: usize, method: &str, input: &[u8], ok: bool| {
        let had = free(n);
        let trial = ViewSnapshot::of(&n.c.state, n.c.height())
            .trial(&c, method, input.to_vec(), n.addr(u), 0)
            .unwrap();
        let r = n.call(u, &c, method, input, 0);
        assert_eq!((r.ok, &r.error), (ok, &trial.0.error), "{method}");
        let mut d = [0, 1, 2].map(|i| free(n)[i] as i64 - had[i] as i64);
        d[u] += FEE as i64;
        assert_eq!(
            trial.1 as i64,
            if ok { -d[u] } else { 0 },
            "what the trial said"
        );
        d
    };
    let of = |len: i64| (64 + 1 + len) * COIN as i64 / 1000;
    assert_eq!(of(935), COIN as i64); // a coin for 1,000 bytes
    assert_eq!(go(&mut n, 0, "put", &put(1, 100), true), [-of(100), 0, 0]);
    // the same size again, by somebody else: the deposit stays whose it is
    assert_eq!(go(&mut n, 1, "put", &put(1, 100), true), [0, 0, 0]);
    // another size: the old one goes back, the new one is the writer's
    assert_eq!(
        go(&mut n, 1, "put", &put(1, 40), true),
        [of(100), -of(40), 0]
    );
    assert_eq!(
        go(&mut n, 1, "put", &put(1, 41), true),
        [0, of(40) - of(41), 0]
    );
    // a call that fails, and one that takes away what it wrote, change nothing
    assert_eq!(go(&mut n, 2, "fail", &put(1, 9), false), [0, 0, 0]);
    assert_eq!(go(&mut n, 2, "fail", &put(2, 9), false), [0, 0, 0]);
    assert_eq!(go(&mut n, 2, "both", &put(3, 9), true), [0, 0, 0]);
    // the contract sees its value and not the 32 bytes before it
    assert_eq!(n.view(&c, "get", &[1]).ret, 41u32.to_le_bytes());
    // whoever removes it
    assert_eq!(go(&mut n, 2, "del", &[1], true), [0, of(41), 0]);
    assert_eq!(go(&mut n, 2, "del", &[1], true), [0, 0, 0]);
    assert_eq!(n.c.state.v5.deposits, 0);
    // an empty value has one, too
    assert_eq!(go(&mut n, 2, "put", &put(0, 0), true), [0, 0, -of(0)]);
    assert_eq!(n.view(&c, "get", &[0]).ret, 0u32.to_le_bytes());
    assert_eq!(n.c.state.v5.deposits, of(0) as u64);
    // protocol 3 keeps nothing
    let mut n = Net::new(3);
    let (c, _) = n.deploy(0, &shelf(), b"");
    let had = n.c.state.acct(&n.addr(1)).balance;
    assert!(n.call(1, &c, "put", &put(1, 100), 0).ok);
    assert_eq!(n.c.state.acct(&n.addr(1)).balance, had - 4); // the fee
}

/// Without enough coins for the deposit the call fails like any other: the fee is paid and nothing else happens.
#[test]
fn no_deposit_no_storage() {
    let mut n = Net::new(5);
    let (c, _) = n.deploy(0, &shelf(), b"");
    let most = 65 * COIN / 1000 + 16_000 * COIN / 1000;
    let have = n.c.state.acct(&n.addr(1)).balance;
    // leaves bob what three calls and the deposit cost, less one unit
    let t = n.tx(
        1,
        TxKind::Transfer {
            to: n.addr(2),
            amount: have - LEAST - 3 * FEE - most + 1,
        },
        LEAST,
    );
    assert!(n.block(&[t]).is_empty());
    let r = n.call(1, &c, "put", &put(1, 16_000), 0);
    // two fees are left besides it
    assert!(r.ok, "{}", r.error);
    assert!(n.call(1, &c, "del", &[1], 0).ok);
    let trial = ViewSnapshot::of(&n.c.state, n.c.height())
        .trial(&c, "put", put(1, 16_000), n.addr(1), 0)
        .unwrap();
    assert!(trial.0.ok); // before the fee it would still do
    let (root, r) = (
        n.c.state.v3.storage.root(),
        n.call(1, &c, "put", &put(1, 16_000), 0),
    );
    assert_eq!((r.ok, r.error.as_str()), (false, NO_DEPOSIT));
    assert_eq!((r.events.len(), r.ret.len()), (0, 0));
    assert_eq!(n.c.state.v3.storage.root(), root);
    assert_eq!(n.c.state.acct(&n.addr(1)).balance, most - 1);
    assert_eq!(n.c.state.v5.deposits, 0);
    let trial = ViewSnapshot::of(&n.c.state, n.c.height())
        .trial(&c, "put", put(1, 16_000), n.addr(1), 0)
        .unwrap();
    assert_eq!((trial.0.ok, trial.0.error.as_str()), (false, NO_DEPOSIT));
}

/// What a call can take as a deposit has a limit that its sender signs: ten times the fee, because writing costs gas.
#[test]
fn a_deposit_is_at_most_ten_fees() {
    let r = rules(5);
    for key in [1, vm::MAX_KEY_BYTES] {
        for value in [0, 1, 1000, vm::MAX_VALUE_BYTES] {
            let gas = vm::GAS_STORAGE_WRITE + (key + value) as u64 * vm::GAS_STORAGE_BYTE;
            assert!(vm::deposit(r, key, value) <= 10 * gas / r.gas_per_unit);
        }
    }
}

/// Coins taken out of stake come back after seven days by the blocks' time, however many blocks that is; as long can be punished what their
/// validator signed. Jail and a raised commission count time, too.
#[test]
fn waits_count_time() {
    let day = crate::rules::DAY;
    let mut n = Four::new(5, [100_000; 4]);
    let val = n.vals[0].address();
    let t = n.tx(
        &n.user,
        TxKind::Delegate {
            validator: val,
            amount: 5_000 * COIN,
        },
        COIN,
    );
    n.block(&[t], NOW);
    let t = [
        n.tx(
            &n.user,
            TxKind::Undelegate {
                validator: val,
                amount: 3_000 * COIN,
            },
            COIN,
        ),
        n.tx(&n.vals[0], TxKind::SetCommission { bps: 2_000 }, COIN),
    ];
    n.block(&t, NOW + 1_000);
    let (out, user) = (NOW + 1_000, n.user.address());
    let had = n.c.state.acct(&user).balance;
    for i in 0..30 {
        n.block(&[], out + i); // blocks alone do nothing
    }
    let bps = |n: &Four| n.c.state.validators[&val].commission_bps;
    n.block(&[], out + day - 1);
    assert_eq!(bps(&n), DEFAULT_COMMISSION_BPS);
    n.block(&[], out + day);
    assert_eq!(bps(&n), 2_000);
    n.block(&[], out + 7 * day - 1);
    assert_eq!(n.c.state.unbonding.len(), 1);
    assert!(n.c.state.acct(&user).balance < had + 3_000 * COIN);
    n.block(&[], out + 7 * day);
    assert!(n.c.state.unbonding.is_empty());
    assert!(n.c.state.acct(&user).balance >= had + 3_000 * COIN);
}

/// The queue of coins on their way back is hashed with every block: nobody can fill it with little.
#[test]
fn nothing_small_is_taken_out() {
    let mut n = Four::new(5, [100_000; 4]);
    let val = n.vals[0].address();
    let t = n.tx(
        &n.user,
        TxKind::Delegate {
            validator: val,
            amount: 3_500 * COIN,
        },
        COIN,
    );
    n.block(&[t], NOW);
    let out = |n: &Four, amount| {
        n.tx(
            &n.user,
            TxKind::Undelegate {
                validator: val,
                amount,
            },
            COIN,
        )
    };
    let small = |n: &Four, amount| {
        let (_, d) = n.made(&[out(n, amount)], NOW);
        d.first()
            .is_some_and(|d| matches!(d.1, Reject::DelegationTooSmall))
    };
    // too little out, too little left
    for amount in [1, 1_000 * COIN - 1, 2_500 * COIN + 1, 3_500 * COIN - 1] {
        assert!(small(&n, amount), "{amount}");
    }
    let t = out(&n, 2_500 * COIN);
    n.block(&[t], NOW);
    assert!(small(&n, 500 * COIN));
    let t = out(&n, 1_000 * COIN); // all of it
    n.block(&[t], NOW);
    assert_eq!(n.c.state.unbonding.len(), 2);
    // a validator's own stake
    n.fund(1, NOW);
    let t = n.tx(&n.vals[1], TxKind::Unstake { amount: 1 }, COIN);
    assert!(matches!(
        n.made(&[t], NOW).1[0].1,
        Reject::DelegationTooSmall
    ));
    let t = n.tx(
        &n.vals[1],
        TxKind::Unstake {
            amount: 100_000 * COIN,
        },
        COIN,
    );
    n.block(&[t], NOW);
    // all of it can be less than the least, after a penalty or a small stake
    let t = n.tx(&n.user, TxKind::Stake { amount: 7 }, COIN);
    n.block(&[t], NOW);
    let t = n.tx(&n.user, TxKind::Unstake { amount: 7 }, COIN);
    n.block(&[t], NOW);
    // up to protocol 3 any amount goes
    let mut n = Four::new(3, [100_000; 4]);
    for kind in [TxKind::Stake { amount: 10 }, TxKind::Unstake { amount: 3 }] {
        let t = n.tx(&n.user, kind, 1);
        n.block(&[t], NOW);
    }
}

/// Two votes of validator 2 at this height, sent in by validator 1.
fn caught(n: &Four, height: u64) -> Tx {
    let kind = crate::consensus::VoteKind::Prevote;
    let sig = |h: u8| SignedVote::sign(&n.vals[2], CID, kind, height, 0, Some([h; 32])).sig;
    let e = Evidence {
        offender: n.vals[2].address(),
        kind,
        height,
        round: 0,
        hash_a: Some([1; 32]),
        sig_a: sig(1),
        hash_b: Some([2; 32]),
        sig_b: sig(2),
    };
    n.tx(&n.vals[1], TxKind::Evidence(Box::new(e)), 0)
}

/// What can still be punished finds the coins: a validator signs twice and takes out its stake in the same block.
#[test]
fn nobody_gets_away_with_the_stake() {
    let hour = 3_600_000;
    let mut n = Four::new(5, [100_000; 4]);
    n.fund(2, NOW);
    n.block(&[], NOW + hour / 2);
    let t = n.tx(
        &n.vals[2],
        TxKind::Unstake {
            amount: 100_000 * COIN,
        },
        COIN,
    );
    n.block(&[t], NOW + hour / 2 + 5); // height 3, between two marks
    let bad = n.vals[2].address();
    // the first mark up to it is block 1's: punishable until seven days after that one
    let last = NOW + 7 * crate::rules::DAY - 1;
    for time in [NOW + hour, NOW + 3 * hour + 7, last - 5] {
        n.block(&[], time);
    }
    let late = n.made(&[caught(&n, 3)], last + 1).1;
    assert!(matches!(
        late[0].1,
        Reject::BadEvidence("outside evidence window")
    ));
    let future = n.made(&[caught(&n, 9)], last).1;
    assert!(matches!(
        future[0].1,
        Reject::BadEvidence("outside evidence window")
    ));
    let burned = n.c.state.burned;
    let t = caught(&n, 3);
    n.block(&[t], last);
    assert!(n.c.state.validators[&bad].tombstoned);
    assert!(n.c.state.unbonding.is_empty());
    assert_eq!(n.c.state.burned - burned, 90_000 * COIN); // a tenth is the reporter's
}

/// The same for any times: as long as something signed at a height can be punished, coins taken out in that block's transactions, or later, are held;
/// and it can be punished for at least seven days less an hour. The marks stay few.
#[test]
fn evidence_and_coins_agree() {
    let (day, mut seed) = (crate::rules::DAY, 5u64);
    let mut rnd = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut s = Four::new(5, [100_000; 4]).c.state;
    let who = *s.validators.keys().next().unwrap();
    let (mut time, mut times) = (NOW, vec![0]);
    for h in 1..3000u64 {
        time += match rnd(20) {
            0 => rnd(2 * day),
            1..4 => 0,
            _ => rnd(day / 30),
        };
        begin_block(&mut s, h, &[], &[], &who, time).unwrap();
        times.push(time);
        assert!(s.v5.marks.len() <= 7 * 24 + 2, "{}", s.v5.marks.len());
        assert!(!s.punishable(h + 1, h) && s.punishable(h, h));
        for _ in 0..20 {
            let signed = h - rnd(h.min(400));
            let ago = time - times[signed as usize];
            if s.punishable(signed, h) {
                assert!(ago < 7 * day);
            } else {
                assert!(ago >= 7 * day - 3_600_000 - 2 * day, "{ago}");
            }
        }
    }
}

/// Jail is ten minutes, not fifteen blocks.
#[test]
fn jail_counts_time() {
    let mut n = Four::new(5, [100_000; 4]);
    n.block(&[], NOW);
    let bad = n.vals[3].address();
    let mut time = NOW;
    while !n.c.state.validators[&bad].jailed {
        time += 1000;
        let (b, _) =
            n.c.propose(n.leader(), 0, &[], n.c.tip().votes.clone(), time);
        n.commit(finalize(&n.vals, b, &[0, 1, 2]));
    }
    let back = |n: &Four, time| n.made(&[n.tx(&n.vals[3], TxKind::Unjail, 0)], time).1;
    for i in 1..=20 {
        let (b, _) = (n.c).propose(n.leader(), 0, &[], n.c.tip().votes.clone(), time + i);
        n.commit(finalize(&n.vals, b, &[0, 1, 2]));
    }
    assert!(matches!(
        back(&n, time + 599_999)[0].1,
        Reject::StillJailed { .. }
    ));
    assert!(back(&n, time + 600_000).is_empty());
}

/// A chain of the first draft is not opened, and its rules are not mistaken for these.
#[test]
fn the_first_draft_is_refused() {
    let g = Genesis {
        chain_id: CID,
        validators: vec![],
        alloc: vec![],
    };
    for (protocol, ok) in [(2, true), (3, true), (4, false), (5, true), (6, false)] {
        let read = genesis_from_bytes(&genesis_to_bytes(&g, protocol));
        assert_eq!(read.map(|r| r.1), ok.then_some(protocol));
    }
}

/// The marks: the first block of every hour, an hour after the last one to the millisecond.
#[test]
fn a_mark_every_hour() {
    let mut n = Four::new(5, [100_000; 4]);
    for t in [
        0,
        1,
        MARK_MS - 1,
        MARK_MS,
        2 * MARK_MS - 1,
        2 * MARK_MS + 5,
        3 * MARK_MS + 4,
    ] {
        n.block(&[], NOW + t);
    }
    let marks: Vec<_> = (n.c.state.v5.marks.iter())
        .map(|m| (m.0, m.1 - NOW))
        .collect();
    assert_eq!(marks, [(1, 0), (4, MARK_MS), (6, 2 * MARK_MS + 5)]);
}

/// A contract that calls another twice, which writes the same entry each time: one entry, one deposit. And who signs leaves it, not who calls.
#[test]
fn one_entry_has_one_deposit() {
    let twice = wat(
        r#"(module (import "env" "call" (func $c (param i32 i32 i32 i32 i32 i64 i64) (result i32)))
        (import "env" "input_read" (func $i (param i32)))
        (memory (export "memory") 1) (data (i32.const 100) "put") (data (i32.const 200) "\07\32\00\00\00") (data (i32.const 210) "\07\50\00\00\00")
        (func $put (param i32) (if (call $c (i32.const 0) (i32.const 100) (i32.const 3) (local.get 0) (i32.const 5) (i64.const 0) (i64.const 0)) (then unreachable)))
        (func (export "go") (call $i (i32.const 0)) (call $put (i32.const 200)) (call $put (i32.const 210))))"#,
    );
    let mut n = Net::new(5);
    let (shelf, _) = n.deploy(0, &shelf(), b"");
    let (twice, r) = n.deploy(0, &twice, b"");
    assert!(r.ok, "{}", r.error);
    for (before, len) in [(0, 80), (80, 80)] {
        // the second time the entry is there with 80 bytes, gets 50, and 80 again: nothing changes but whose it is
        let u = 1 + (before > 0) as usize;
        let r = n.call(u, &twice, "go", &shelf, 0);
        assert!(r.ok, "{}", r.error);
        let kept = crate::demo::deposits(&n.c.state);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[&n.addr(u)], (64 + 1 + len) * COIN / 1000);
        assert_eq!(n.c.state.v5.deposits, kept[&n.addr(u)]);
        assert_eq!(n.balance(&n.addr(u)), start() - FEE);
        assert_eq!(n.balance(&n.addr(1)), start() - FEE);
    }
}
