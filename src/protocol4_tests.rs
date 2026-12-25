//! What only protocol 4 has (docs/PROTOCOL_SPEC.md §17), each time beside what protocol 3 does.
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
        (finalize(&self.vals, b, &[0, 1, 2, 3]), d)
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
    fn tx(&self, k: &Keypair, kind: TxKind, fee: u64) -> Tx {
        Tx::build(k, kind, fee, self.c.state.acct(&k.address()).nonce, CID)
    }
}

/// F62. Up to protocol 3 the hash of a block chooses the next leader, and the leader chooses the hash: with another time in the header, of which it has
/// thousands. Here a validator with a tenth of the stake leads every block from the first one that is its turn. Under protocol 4 it gets its tenth.
#[test]
fn a_leader_cannot_choose_the_next_one() {
    let mut led = [0, 0];
    for (i, protocol) in [3, 4].into_iter().enumerate() {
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
                        4,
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
        "protocol 4: a tenth, but {}",
        led[1]
    );
}

/// The new coins are for the time that went by, whoever leads and however many blocks there are.
#[test]
fn the_reward_is_for_time() {
    let minted = |every: u64| {
        let mut n = Four::new(4, [100_000; 4]);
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
    let mut n = Four::new(4, [100_000; 4]);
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
    let mut n = Four::new(4, [100_000; 4]);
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
    for (protocol, fee, ok) in [(3, 0, true), (4, 99_999, false), (4, 100_000, true)] {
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
    let mut n = Four::new(4, [100_000; 4]);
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
    let mut n = Four::new(4, [100_000; 4]);
    let user = n.user.address();
    for (amount, active) in [(10_000 * COIN - 1, false), (1, true)] {
        let t = n.tx(&n.user, TxKind::Stake { amount }, COIN);
        n.block(&[t], NOW);
        assert_eq!(n.c.state.is_active(&user), active);
    }
    assert_eq!(
        n.c.state.v4.turns.len(),
        4,
        "its first turn is counted from the next block on"
    );
    n.block(&[], NOW);
    assert_eq!(n.c.state.v4.turns.len(), 5);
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
    let mut n = Four::new(4, [100_000; 4]);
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
    assert_eq!(costs(4), [20_000; 4]);
    // too little gas for the bytes: the read fails, and all of the gas is used
    let mut n = Net::new(4);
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
        assert_eq!(used(4, body), used(3, body) + 1000 * more, "{body}");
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
    for protocol in [3, 4] {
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
            assert_eq!(hears(&b, method), if protocol == 4 { why } else { "" });
        }
        let cut = hears(&b, "long");
        if protocol == 4 {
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

/// The older protocols' states are encoded as `derive` did it before protocol 4 came; every state survives the way to a file and back.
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
    for protocol in 1..=4 {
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
        if protocol < 4 {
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
        assert_eq!(bytes.len() > old.len(), protocol == 4);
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
        assert_eq!((r.minted, r.protocol, &r.v4), (s.minted, protocol, &s.v4));
        assert_eq!(rest_v3(&r), rest);
        for cut in [0, rest.len() / 2, rest.len() - 1] {
            assert!(rest_from_bytes(&rest[..cut]).is_none());
        }
        assert!(rest_from_bytes(&[&rest[..], &[0]].concat()).is_none());
        // the time and whose turn it is are committed to
        if protocol == 4 {
            let root = state_root(s);
            for change in [
                |s: &mut State| s.v4.time += 1,
                |s: &mut State| s.v4.gap += 1,
                |s: &mut State| s.v4.turns[0].1 += 1,
            ] {
                let mut t = s.clone();
                change(&mut t);
                assert_ne!(state_root(&t), root);
            }
        }
    }
}
