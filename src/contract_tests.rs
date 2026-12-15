//! Protocol 3 (smart contracts): end-to-end through blocks, failure semantics, limits, hostile
//! WebAssembly, and pinned gas costs.

use crate::chain::*;
use crate::crypto::*;
use crate::demo::{invariants, next};
use crate::vm::{self, Receipt};
use std::sync::Arc;

use crate::demo::CID;
const COUNTER: &[u8] = include_bytes!("../contracts/build/counter.wasm");
const TOKEN: &[u8] = include_bytes!("../contracts/build/token.wasm");
const PIGGY: &[u8] = include_bytes!("../contracts/build/piggybank.wasm");
const GAS: u64 = 2_000_000;

struct Net {
    c: Chain,
    vals: Vec<Keypair>,
    users: Vec<Keypair>,
    supply: u64,
}

impl Net {
    fn new(protocol: u32) -> Net {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let users: Vec<Keypair> = (0..3).map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: users.iter().map(|u| (u.address(), 1_000_000)).collect(),
        };
        Net {
            c: Chain::from_genesis_protocol(&g, protocol),
            vals,
            users,
            supply: 4 * 100_000 + 3 * 1_000_000,
        }
    }
    fn addr(&self, u: usize) -> Address {
        self.users[u].address()
    }
    fn tx(&self, u: usize, kind: TxKind, fee: u64) -> Tx {
        let k = &self.users[u];
        Tx::build(k, kind, fee, self.c.state.acct(&k.address()).nonce, CID)
    }
    /// Commit the next block with these transactions; returns what the leader dropped.
    fn block(&mut self, txs: &[Tx]) -> Vec<(Hash, Reject)> {
        let (b, d) = next(&self.c, &self.vals, txs, &[0, 1, 2, 3]);
        self.c.commit(b).expect("block commits");
        invariants(&self.c, self.supply);
        d
    }
    fn receipt(&self, tx: &Tx) -> Receipt {
        self.c
            .state
            .v3
            .receipts
            .iter()
            .find(|r| r.tx == tx.id())
            .cloned()
            .expect("receipt in the newest block")
    }
    fn run(&mut self, tx: Tx) -> Receipt {
        let d = self.block(std::slice::from_ref(&tx));
        assert!(d.is_empty(), "dropped: {d:?}");
        self.receipt(&tx)
    }
    fn deploy(&mut self, u: usize, code: &[u8], input: &[u8]) -> (Address, Receipt) {
        let nonce = self.c.state.acct(&self.addr(u)).nonce;
        let tx = self.tx(
            u,
            TxKind::Deploy {
                code: code.to_vec(),
                input: input.to_vec(),
                gas: GAS,
            },
            vm::gas_fee(GAS),
        );
        let r = self.run(tx);
        (vm::contract_address(&self.addr(u), nonce), r)
    }
    fn call(&mut self, u: usize, c: &Address, method: &str, input: &[u8], amount: u64) -> Receipt {
        let tx = self.tx(
            u,
            TxKind::Call {
                contract: *c,
                method: method.into(),
                input: input.to_vec(),
                amount,
                gas: GAS,
            },
            vm::gas_fee(GAS),
        );
        self.run(tx)
    }
    fn view(&self, c: &Address, method: &str, input: &[u8]) -> vm::Outcome {
        view_call(
            &self.c.state,
            c,
            method,
            input.to_vec(),
            [0; 32],
            self.c.height(),
        )
        .unwrap()
    }
    fn view_u64(&self, c: &Address, method: &str, input: &[u8]) -> u64 {
        let o = self.view(c, method, input);
        assert!(o.ok, "{}", o.error);
        u64::from_le_bytes(o.ret.try_into().unwrap())
    }
    fn balance(&self, a: &Address) -> u64 {
        self.c.state.acct(a).balance
    }
}

fn u64le(n: u64) -> Vec<u8> {
    n.to_le_bytes().to_vec()
}

fn wat(src: &str) -> Vec<u8> {
    wat::parse_str(src).unwrap()
}

#[test]
fn counter_deploy_call_and_view() {
    let mut n = Net::new(3);
    let (c, r) = n.deploy(0, COUNTER, b"");
    assert!(r.ok, "{}", r.error);
    assert_eq!(r.contract, Some(c));
    assert_eq!(n.c.state.v3.contracts[&c].deployer, n.addr(0));
    assert_eq!(n.view_u64(&c, "count", b""), 0);
    for want in 1..=3u64 {
        let r = n.call(1, &c, "increment", b"", 0);
        assert!(r.ok, "{}", r.error);
        assert_eq!(r.ret, u64le(want));
        assert_eq!(r.events[0].topic, b"Incremented");
    }
    assert_eq!(n.view_u64(&c, "count", b""), 3);
    // every transaction paid its fee, whatever the contract did
    assert_eq!(n.balance(&n.addr(1)), 1_000_000 - 3 * vm::gas_fee(GAS));
    // a view cannot change state
    let o = n.view(&c, "increment", b"");
    assert!(!o.ok && o.error.contains("read-only"), "{}", o.error);
    assert_eq!(n.view_u64(&c, "count", b""), 3);
}

#[test]
fn token_transfers_and_failed_call_changes_nothing_but_fee() {
    let mut n = Net::new(3);
    let mut init = u64le(1_000);
    init.extend_from_slice(b"Quantum Token");
    let (t, r) = n.deploy(0, TOKEN, &init);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.view(&t, "name", b"").ret, b"Quantum Token");
    let (a, b) = (n.addr(0), n.addr(1));
    let mut arg = b.to_vec();
    arg.extend(u64le(300));
    let r = n.call(0, &t, "transfer", &arg, 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(r.events[0].topic, b"Transfer");
    assert_eq!(n.view_u64(&t, "balance_of", &a), 700);
    assert_eq!(n.view_u64(&t, "balance_of", &b), 300);

    // bob tries to send more than he has: the call fails, only the fee and nonce change
    let before_storage = n.c.state.v3.storage[&t].clone();
    let before_bal = n.balance(&b);
    let before_nonce = n.c.state.acct(&b).nonce;
    let mut arg = a.to_vec();
    arg.extend(u64le(301));
    let r = n.call(1, &t, "transfer", &arg, 0);
    assert!(!r.ok);
    assert_eq!(r.error, "abort: insufficient token balance");
    assert!(r.events.is_empty() && r.ret.is_empty());
    assert_eq!(n.c.state.v3.storage[&t], before_storage);
    assert_eq!(n.balance(&b), before_bal - vm::gas_fee(GAS));
    assert_eq!(n.c.state.acct(&b).nonce, before_nonce + 1);
    // malformed input is refused by the contract, too
    let r = n.call(1, &t, "transfer", &[1, 2, 3], 0);
    assert_eq!(r.error, "abort: input too short");
}

#[test]
fn contract_holds_coins_and_failed_calls_refund_them() {
    let mut n = Net::new(3);
    let (p, r) = n.deploy(0, PIGGY, b"");
    assert!(r.ok, "{}", r.error);
    let u = n.addr(1);
    let fee = vm::gas_fee(GAS);
    let r = n.call(1, &p, "deposit", b"", 5_000);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.balance(&p), 5_000);
    assert_eq!(n.balance(&u), 1_000_000 - 5_000 - fee);
    let r = n.call(1, &p, "withdraw", &u64le(2_000), 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.balance(&p), 3_000);
    assert_eq!(n.balance(&u), 1_000_000 - 3_000 - 2 * fee);
    // someone else cannot take bob's coins
    let r = n.call(2, &p, "withdraw", &u64le(1), 0);
    assert!(!r.ok);
    // coins sent with a failing call come back (only the fee is kept)
    let before = n.balance(&u);
    let r = n.call(1, &p, "withdraw", &u64le(1_000_000), 777);
    assert!(!r.ok);
    assert_eq!(n.balance(&u), before - fee);
    assert_eq!(n.balance(&p), 3_000);
    assert_eq!(n.view_u64(&p, "deposit_of", &u), 3_000);
    // a plain transfer to a contract just credits it
    let tx = n.tx(2, TxKind::Transfer { to: p, amount: 10 }, 1);
    n.block(&[tx]);
    assert_eq!(n.balance(&p), 3_010);
}

#[test]
fn deploy_failures_create_no_contract() {
    let mut n = Net::new(3);
    // not WebAssembly
    let (c, r) = n.deploy(0, b"not wasm", b"");
    assert_eq!(
        (r.ok, r.error.as_str(), r.contract),
        (false, "invalid code", None)
    );
    assert!(!n.c.state.v3.contracts.contains_key(&c));
    // init that aborts
    let (c, r) = n.deploy(0, TOKEN, &u64le(5)); // no name
    assert_eq!(r.error, "abort: name must be 1-32 bytes");
    assert!(!n.c.state.v3.contracts.contains_key(&c));
    assert!(!n.c.state.v3.storage.contains_key(&c));
    // gas below the deploy's upfront cost
    let tx = n.tx(
        0,
        TxKind::Deploy {
            code: COUNTER.to_vec(),
            input: vec![],
            gas: 1_000,
        },
        1,
    );
    let r = n.run(tx);
    assert_eq!(
        (r.ok, r.error.as_str(), r.gas_used),
        (false, "out of gas", 1_000)
    );
    // the same code twice is stored once
    let (c1, r1) = n.deploy(1, COUNTER, b"");
    let (c2, r2) = n.deploy(1, COUNTER, b"");
    assert!(r1.ok && r2.ok && c1 != c2);
    assert_eq!(n.c.state.v3.code.len(), 1);
    // calling an address with no contract fails but is included (the fee pays for the attempt)
    let r = n.call(2, &[9; 32], "x", b"", 50);
    assert_eq!(r.error, "no contract at this address");
    assert_eq!(n.balance(&n.addr(2)), 1_000_000 - vm::gas_fee(GAS));
}

#[test]
fn invalid_contract_transactions_are_refused() {
    let n = Net::new(3);
    let kind = |gas, method: &str| TxKind::Call {
        contract: [1; 32],
        method: method.into(),
        input: vec![],
        amount: 0,
        gas,
    };
    let try_tx = |t: Tx| {
        let mut s = n.c.state.clone();
        apply_tx(&mut s, &t, CID, &[0; 32], 1)
    };
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, "x"), vm::gas_fee(GAS) - 1)),
        Err(Reject::FeeTooLow)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(vm::MAX_TX_GAS + 1, "x"), 100)),
        Err(Reject::GasLimit)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, "init"), 2)),
        Err(Reject::BadMethod)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, ""), 2)),
        Err(Reject::BadMethod)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, &"m".repeat(65)), 2)),
        Err(Reject::TooLarge)
    ));
    let big = TxKind::Deploy {
        code: vec![0; vm::MAX_CODE_BYTES + 1],
        input: vec![],
        gas: GAS,
    };
    assert!(matches!(try_tx(n.tx(0, big, 2)), Err(Reject::TooLarge)));
    // protocol 2 chains have no contracts
    let p2 = Net::new(2);
    let mut s = p2.c.state.clone();
    let t = p2.tx(0, kind(GAS, "x"), 2);
    assert!(matches!(
        apply_tx(&mut s, &t, CID, &[0; 32], 1),
        Err(Reject::NotSupported)
    ));
}

#[test]
fn block_gas_and_byte_budgets() {
    let n = Net::new(3);
    // 11 transactions of MAX_TX_GAS each: 10 fit in a block, the 11th waits (it is not dropped)
    let txs: Vec<Tx> = (0..11)
        .map(|i| {
            let k = &n.users[0];
            Tx::build(
                k,
                TxKind::Call {
                    contract: [1; 32],
                    method: "x".into(),
                    input: vec![],
                    amount: 0,
                    gas: vm::MAX_TX_GAS,
                },
                vm::gas_fee(vm::MAX_TX_GAS),
                i,
                CID,
            )
        })
        .collect();
    let (b, dropped) = next(&n.c, &n.vals, &txs, &[0, 1, 2, 3]);
    assert_eq!(b.txs.len(), 10);
    assert!(dropped.is_empty());
    assert!(n.c.validate(&b).is_ok());
    // a block over the gas budget is invalid
    let mut heavy = b.clone();
    heavy.txs.push(txs[10].clone());
    assert!(matches!(
        n.c.validate_proposal(&heavy),
        Err(Reject::GasLimit)
    ));
    // ... and over the byte budget
    let mut fat = b;
    fat.txs = (0..17)
        .map(|i| {
            Tx::build(
                &n.users[1],
                TxKind::Deploy {
                    code: vec![0; vm::MAX_CODE_BYTES],
                    input: vec![],
                    gas: 1,
                },
                1,
                i,
                CID,
            )
        })
        .collect();
    assert!(matches!(n.c.validate_proposal(&fat), Err(Reject::TooLarge)));
}

/// Hostile or broken WebAssembly: every case ends in a failed receipt with our own error text,
/// never a crash, and the gas is paid.
#[test]
fn hostile_modules_fail_cleanly() {
    let mut n = Net::new(3);
    let cases: &[(&str, &str, &str)] = &[
        // (module, method to call, expected error)
        (
            r#"(module (memory (export "memory") 1) (func (export "spin") (loop (br 0))))"#,
            "spin",
            "out of gas",
        ),
        (
            r#"(module (func $r (export "r") (call $r)))"#,
            "r",
            "trap: call stack exhausted",
        ),
        (
            r#"(module (memory (export "memory") 1)
                 (func (export "g") (if (i32.ne (memory.grow (i32.const 100)) (i32.const -1)) (then unreachable)))
                 (func (export "u") unreachable))"#,
            "g",
            "", // growing past 1 MiB just returns -1: success
        ),
        (
            r#"(module (memory (export "memory") 1) (func (export "u") unreachable))"#,
            "u",
            "trap: unreachable",
        ),
        (
            r#"(module (import "env" "caller" (func $c (param i32))) (memory (export "memory") 1)
                 (func (export "f") (call $c (i32.const 65530))))"#,
            "f",
            "memory access out of bounds",
        ),
        (
            r#"(module (import "env" "caller" (func $c (param i32)))
                 (func (export "f") (call $c (i32.const 0))))"#,
            "f",
            "contract exports no memory",
        ),
        (
            r#"(module (import "env" "storage_write" (func $w (param i32 i32 i32 i32))) (memory (export "memory") 1)
                 (func (export "f") (call $w (i32.const 0) (i32.const 1) (i32.const 0) (i32.const 20000))))"#,
            "f",
            "argument too long",
        ),
        (
            r#"(module (memory (export "memory") 1) (func (export "p") (param i32)))"#,
            "p",
            "no such method",
        ),
        (
            r#"(module (import "env" "abort" (func $a (param i32 i32))) (memory (export "memory") 1)
                 (data (i32.const 0) "no\0a")
                 (func (export "f") (call $a (i32.const 0) (i32.const 3))))"#,
            "f",
            "abort: no ",
        ),
        (
            r#"(module (import "env" "transfer" (func $t (param i32 i64) (result i32))) (memory (export "memory") 1)
                 (func (export "f") (if (i32.ne (call $t (i32.const 0) (i64.const 5)) (i32.const 1)) (then unreachable))))"#,
            "f",
            "", // paying more than the contract has returns 1
        ),
    ];
    for (src, method, want) in cases {
        let (c, r) = n.deploy(0, &wat(src), b"");
        assert!(r.ok, "{src}: deploy failed: {}", r.error);
        let r = n.call(1, &c, method, b"", 0);
        assert_eq!(r.ok, want.is_empty(), "{src}: {}", r.error);
        assert_eq!(r.error, *want, "{src}");
        if *want == "out of gas" {
            assert_eq!(r.gas_used, GAS);
        }
    }
    // refused when deployed: floats, start functions, too much memory, unknown imports
    for (src, want) in [
        (
            r#"(module (func (export "f") (drop (f32.const 1))))"#,
            "invalid code",
        ),
        (r#"(module (func $s) (start $s))"#, "invalid code"),
        (
            r#"(module (memory (export "memory") 17))"#,
            "cannot instantiate (imports or memory)",
        ),
        (
            r#"(module (import "env" "nope" (func)))"#,
            "cannot instantiate (imports or memory)",
        ),
        (
            r#"(module (import "env" "caller" (func (param i64))))"#,
            "cannot instantiate (imports or memory)",
        ),
    ] {
        let (c, r) = n.deploy(0, &wat(src), b"");
        assert_eq!((r.ok, r.error.as_str()), (false, want), "{src}");
        assert!(!n.c.state.v3.contracts.contains_key(&c));
    }
    assert!(!vm::validate_code(&wat(
        r#"(module (func (export "f") (drop (f64.const 1))))"#
    )));
    assert!(vm::validate_code(COUNTER));
}

/// Gas used is a consensus value. If a dependency upgrade (wasmi) or an SDK change moves these
/// numbers, every node must upgrade together: this test makes such a change visible.
#[test]
fn gas_costs_are_pinned() {
    let mut n = Net::new(3);
    let (c, r) = n.deploy(0, COUNTER, b"");
    let deploy_gas = r.gas_used;
    let inc = n.call(1, &c, "increment", b"", 0).gas_used;
    let inc2 = n.call(1, &c, "increment", b"", 0).gas_used;
    let view = n.view(&c, "count", b"").gas_used;
    println!("deploy {deploy_gas}, increment {inc} then {inc2}, view {view}");
    assert_eq!(
        deploy_gas,
        vm::GAS_DEPLOY_BASE + COUNTER.len() as u64 * vm::GAS_DEPLOY_BYTE
    );
    assert_eq!((inc, inc2, view), PINNED_COUNTER_GAS);
}
const PINNED_COUNTER_GAS: (u64, u64, u64) = (50_150, 50_158, 23_413);

/// Receipts are part of the state root: a node that recorded a different result for the same
/// transaction would compute a different root.
#[test]
fn receipts_and_contract_state_are_committed() {
    let mut n = Net::new(3);
    let (c, _) = n.deploy(0, COUNTER, b"");
    n.call(0, &c, "increment", b"", 0);
    let s = n.c.state.clone();
    let root = state_root(&s);
    let mut t = s.clone();
    t.v3.receipts[0].gas_used += 1;
    assert_ne!(state_root(&t), root);
    let mut t = s.clone();
    Arc::make_mut(t.v3.storage.get_mut(&c).unwrap()).insert(b"x".to_vec(), vec![]);
    assert_ne!(state_root(&t), root);
    let mut t = s.clone();
    t.v3.contracts.get_mut(&c).unwrap().height += 1;
    assert_ne!(state_root(&t), root);
    let mut t = s.clone();
    t.v3.code.insert([7; 32], Arc::new(vec![]));
    assert_ne!(state_root(&t), root);
    // a node that rebuilds the chain from its blocks reaches the same state
    let g = Genesis {
        chain_id: CID,
        validators: n.vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: n.users.iter().map(|u| (u.address(), 1_000_000)).collect(),
    };
    n.c.replay_verify(&g).expect("replay");
}

/// The mempool check (contract code not run) accepts exactly the transactions a block accepts.
#[test]
fn envelope_check_agrees_with_full_execution() {
    let mut n = Net::new(3);
    let (c, _) = n.deploy(0, COUNTER, b"");
    for (u, kind, fee) in [
        (
            1,
            TxKind::Call {
                contract: c,
                method: "increment".into(),
                input: vec![],
                amount: 5,
                gas: GAS,
            },
            vm::gas_fee(GAS),
        ),
        (
            1,
            TxKind::Call {
                contract: c,
                method: "nope".into(),
                input: vec![],
                amount: 0,
                gas: GAS,
            },
            vm::gas_fee(GAS),
        ),
        (
            2,
            TxKind::Call {
                contract: c,
                method: "increment".into(),
                input: vec![],
                amount: 2_000_000,
                gas: GAS,
            },
            vm::gas_fee(GAS),
        ),
    ] {
        let t = n.tx(u, kind, fee);
        let (mut a, mut b) = (n.c.state.clone(), n.c.state.clone());
        let full = apply_tx(&mut a, &t, CID, &[0; 32], 9).is_ok();
        let env = apply_tx_envelope(&mut b, &t, CID, &[0; 32], 9).is_ok();
        assert_eq!(full, env);
        // and the envelope never leaves the sender with more than full execution does
        if full {
            assert!(b.acct(&n.addr(u)).balance <= a.acct(&n.addr(u)).balance);
        }
    }
}
