//! Protocol 3 (smart contracts): end-to-end through blocks, failure semantics, limits, hostile
//! WebAssembly, and pinned gas costs.

use crate::chain::*;
use crate::crypto::*;
use crate::demo::{invariants, next};
use crate::vm::{self, Receipt};
use std::sync::Arc;

use super::P;
use crate::demo::CID;

#[path = "market_contract_tests.rs"]
mod market_contract_tests;
#[path = "token_tests.rs"]
mod token_tests;
#[path = "wallet_contract_tests.rs"]
mod wallet_contract_tests;

const COUNTER: &[u8] = include_bytes!("../contracts/build/counter.wasm");
const TOKEN: &[u8] = include_bytes!("../contracts/build/token.wasm");
const PIGGY: &[u8] = include_bytes!("../contracts/build/piggybank.wasm");
/// What the calls here buy. Under protocol 5 reading and calling cost more, and two calls into tokens do not fit into 2 million.
pub(super) const GAS: u64 = if P >= 5 { 4_000_000 } else { 2_000_000 };
/// What that costs.
pub(super) const FEE: u64 = if P >= 5 { GAS } else { 2 };
/// The least a transaction without gas costs.
pub(super) const LEAST: u64 = if P >= 5 { 100_000 } else { 1 };
/// The users' coins at the start.
pub(super) fn start() -> u64 {
    1_000_000 * crate::rules::rules(P).coin
}
fn gas_fee(gas: u64) -> u64 {
    crate::rules::rules(P).gas_fee(gas)
}

pub(super) struct Net {
    pub(super) c: Chain,
    pub(super) vals: Vec<Keypair>,
    pub(super) users: Vec<Keypair>,
    supply: u64,
    low: Option<Low>,
}

/// The same chain again with accounts, contract storage and code read from disk (`--low-memory`). It executes
/// every block of every test here itself, so any difference in what a contract sees or does gives another
/// state root and the block is refused.
struct Low {
    c: Chain,
    mirror: crate::mirror::Mirror,
    dir: std::path::PathBuf,
}
impl Low {
    fn new(g: &Genesis, protocol: u32) -> Low {
        let dir = crate::testdir::fresh("low");
        let mut c = Chain::from_genesis_protocol(g, protocol);
        let file = Arc::new(crate::statefile::StateFile::open(&dir).unwrap());
        let (mirror, _) = crate::mirror::Mirror::open(&file, None, &c.state, 0).unwrap();
        mirror.put_on_disk(&mut c.state).unwrap();
        Low { c, mirror, dir }
    }
    fn block(&mut self, b: Block) {
        let (before, h, root) = (self.c.state.clone(), b.header.height, b.header.state_root);
        self.c
            .commit(b)
            .expect("the block commits with the state on disk too");
        self.mirror.step(&before, &self.c.state, h, &root).unwrap();
        self.mirror.put_on_disk(&mut self.c.state).unwrap();
        assert!(self.c.state.v3.storage.is_on_disk());
    }
}
impl Drop for Low {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Net {
    pub(super) fn new(protocol: u32) -> Net {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let users: Vec<Keypair> = (0..3).map(|_| Keypair::generate()).collect();
        let coin = crate::rules::rules(protocol).coin;
        let g = Genesis {
            chain_id: CID,
            validators: (vals.iter())
                .map(|v| (v.pk.clone(), 100_000 * coin))
                .collect(),
            alloc: (users.iter())
                .map(|u| (u.address(), 1_000_000 * coin))
                .collect(),
        };
        Net {
            c: Chain::from_genesis_protocol(&g, protocol),
            vals,
            users,
            supply: (4 * 100_000 + 3 * 1_000_000) * coin,
            low: (protocol >= 3).then(|| Low::new(&g, protocol)),
        }
    }
    pub(super) fn addr(&self, u: usize) -> Address {
        self.users[u].address()
    }
    pub(super) fn tx(&self, u: usize, kind: TxKind, fee: u64) -> Tx {
        let k = &self.users[u];
        Tx::build(k, kind, fee, self.c.state.acct(&k.address()).nonce, CID)
    }
    /// Commit the next block with these transactions; returns what the leader dropped.
    pub(super) fn block(&mut self, txs: &[Tx]) -> Vec<(Hash, Reject)> {
        let (b, d) = next(&self.c, &self.vals, txs, &[0, 1, 2, 3]);
        self.c.commit(b.clone()).expect("block commits");
        invariants(&self.c, self.supply);
        if let Some(l) = &mut self.low {
            l.block(b);
            assert_eq!(l.c.state.v3.receipts, self.c.state.v3.receipts);
            assert_eq!(l.c.state.supply(), self.c.state.supply());
        }
        d
    }
    pub(super) fn receipt(&self, tx: &Tx) -> Receipt {
        self.c
            .state
            .v3
            .receipts
            .iter()
            .find(|r| r.tx == tx.id())
            .cloned()
            .expect("receipt in the newest block")
    }
    pub(super) fn run(&mut self, tx: Tx) -> Receipt {
        let d = self.block(std::slice::from_ref(&tx));
        assert!(d.is_empty(), "dropped: {d:?}");
        self.receipt(&tx)
    }
    pub(super) fn deploy(&mut self, u: usize, code: &[u8], input: &[u8]) -> (Address, Receipt) {
        self.deploy_with(u, code, input, GAS)
    }
    pub(super) fn deploy_with(
        &mut self,
        u: usize,
        code: &[u8],
        input: &[u8],
        gas: u64,
    ) -> (Address, Receipt) {
        let nonce = self.c.state.acct(&self.addr(u)).nonce;
        let tx = self.tx(
            u,
            TxKind::Deploy {
                code: code.to_vec(),
                input: input.to_vec(),
                gas,
                admin: None,
            },
            self.c.state.rules().gas_fee(gas),
        );
        let r = self.run(tx);
        (vm::contract_address(&self.addr(u), nonce), r)
    }
    pub(super) fn call(
        &mut self,
        u: usize,
        c: &Address,
        method: &str,
        input: &[u8],
        amount: u64,
    ) -> Receipt {
        let tx = self.tx(
            u,
            TxKind::Call {
                contract: *c,
                method: method.into(),
                input: input.to_vec(),
                amount,
                gas: GAS,
            },
            self.c.state.rules().gas_fee(GAS),
        );
        self.run(tx)
    }
    pub(super) fn view(&self, c: &Address, method: &str, input: &[u8]) -> vm::Frame {
        let on =
            |s: &State| view_call(s, c, method, input.to_vec(), [0; 32], self.c.height()).unwrap();
        let f = on(&self.c.state);
        if let Some(l) = &self.low {
            let g = on(&l.c.state);
            let all = |f: &vm::Frame| (f.ok, f.gas_used, f.ret.clone(), f.error.clone());
            assert_eq!(all(&g), all(&f), "a view with the state on disk");
        }
        f
    }
    pub(super) fn view_u64(&self, c: &Address, method: &str, input: &[u8]) -> u64 {
        let o = self.view(c, method, input);
        assert!(o.ok, "{}", o.error);
        u64::from_le_bytes(o.ret.try_into().unwrap())
    }
    /// The coins that are `a`'s: the ones it can spend and its deposits for what contracts keep (protocol 5). So a test need not say who
    /// stored something first; that the deposits themselves are right is for `protocol5_tests`.
    pub(super) fn balance(&self, a: &Address) -> u64 {
        let kept = crate::demo::deposits(&self.c.state);
        self.c.state.acct(a).balance + kept.get(a).copied().unwrap_or(0)
    }
}

pub(super) fn u64le(n: u64) -> Vec<u8> {
    n.to_le_bytes().to_vec()
}

pub(super) fn wat(src: &str) -> Vec<u8> {
    wat::parse_str(src).unwrap()
}

#[test]
fn counter_deploy_call_and_view() {
    let mut n = Net::new(P);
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
    assert_eq!(n.balance(&n.addr(1)), start() - 3 * FEE);
    // a view cannot change state
    let o = n.view(&c, "increment", b"");
    assert!(!o.ok && o.error.contains("read-only"), "{}", o.error);
    assert_eq!(n.view_u64(&c, "count", b""), 3);
}

#[test]
fn token_transfers_and_failed_call_changes_nothing_but_fee() {
    let mut n = Net::new(P);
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
    assert_eq!(n.balance(&b), before_bal - gas_fee(GAS));
    assert_eq!(n.c.state.acct(&b).nonce, before_nonce + 1);
    // malformed input is refused by the contract, too
    let r = n.call(1, &t, "transfer", &[1, 2, 3], 0);
    assert_eq!(r.error, "abort: input too short");
}

#[test]
fn contract_holds_coins_and_failed_calls_refund_them() {
    let mut n = Net::new(P);
    let (p, r) = n.deploy(0, PIGGY, b"");
    assert!(r.ok, "{}", r.error);
    let u = n.addr(1);
    let fee = gas_fee(GAS);
    let r = n.call(1, &p, "deposit", b"", 5_000);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.balance(&p), 5_000);
    assert_eq!(n.balance(&u), start() - 5_000 - fee);
    let r = n.call(1, &p, "withdraw", &u64le(2_000), 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.balance(&p), 3_000);
    assert_eq!(n.balance(&u), start() - 3_000 - 2 * fee);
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
    let tx = n.tx(2, TxKind::Transfer { to: p, amount: 10 }, LEAST);
    n.block(&[tx]);
    assert_eq!(n.balance(&p), 3_010);
}

#[test]
fn deploy_failures_create_no_contract() {
    let mut n = Net::new(P);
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
            admin: None,
        },
        LEAST,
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
    assert_eq!(n.balance(&n.addr(2)), start() - FEE);
}

#[test]
fn invalid_contract_transactions_are_refused() {
    let n = Net::new(P);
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
        try_tx(n.tx(0, kind(GAS, "x"), gas_fee(GAS) - 1)),
        Err(Reject::FeeTooLow)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(vm::MAX_TX_GAS + 1, "x"), 50 * FEE)),
        Err(Reject::GasLimit)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, "init"), FEE)),
        Err(Reject::BadMethod)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, ""), FEE)),
        Err(Reject::BadMethod)
    ));
    assert!(matches!(
        try_tx(n.tx(0, kind(GAS, &"m".repeat(65)), FEE)),
        Err(Reject::TooLarge)
    ));
    let big = TxKind::Deploy {
        code: vec![0; vm::MAX_CODE_BYTES + 1],
        input: vec![],
        gas: GAS,
        admin: None,
    };
    assert!(matches!(try_tx(n.tx(0, big, FEE)), Err(Reject::TooLarge)));
    // protocol 2 chains have no contracts
    let p2 = Net::new(2);
    let mut s = p2.c.state.clone();
    let t = p2.tx(0, kind(GAS, "x"), 9);
    assert!(matches!(
        apply_tx(&mut s, &t, CID, &[0; 32], 1),
        Err(Reject::NotSupported)
    ));
}

#[test]
fn block_gas_and_byte_budgets() {
    let n = Net::new(P);
    // MAX_BLOCK_GAS / MAX_TX_GAS + 1 transactions of MAX_TX_GAS each: all but the last fit in a
    // block, the last waits (it is not dropped)
    let fit = (vm::MAX_BLOCK_GAS / vm::MAX_TX_GAS) as usize;
    let txs: Vec<Tx> = (0..fit as u64 + 1)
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
                gas_fee(vm::MAX_TX_GAS),
                i,
                CID,
            )
        })
        .collect();
    let (b, dropped) = next(&n.c, &n.vals, &txs, &[0, 1, 2, 3]);
    assert_eq!(b.txs.len(), fit);
    assert!(dropped.is_empty());
    assert!(n.c.validate(&b).is_ok());
    // a block over the gas budget is invalid
    let mut heavy = b.clone();
    heavy.txs.push(txs[fit].clone());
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
                    admin: None,
                },
                LEAST,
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
    let mut n = Net::new(P);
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
    let mut n = Net::new(P);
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
/// The second and third read the counter's 8 bytes: 1 gas for each under protocol 3, 2 under protocol 5.
const PINNED_COUNTER_GAS: (u64, u64, u64) = if P >= 5 {
    (89_165, 89_181, 62_426)
} else {
    (64_652, 64_660, 37_911)
};

/// Receipts are part of the state root: a node that recorded a different result for the same
/// transaction would compute a different root.
#[test]
fn receipts_and_contract_state_are_committed() {
    let mut n = Net::new(P);
    let (c, _) = n.deploy(0, COUNTER, b"");
    n.call(0, &c, "increment", b"", 0);
    let s = n.c.state.clone();
    let root = state_root(&s);
    let mut t = s.clone();
    t.v3.receipts[0].gas_used += 1;
    assert_ne!(state_root(&t), root);
    let mut t = s.clone();
    let mut st = t.v3.storage.take(&c);
    Arc::make_mut(&mut st).insert(b"x".to_vec(), vec![]);
    t.v3.storage.put_back(c, st, [&b"x".to_vec()]);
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
        validators: n
            .vals
            .iter()
            .map(|v| (v.pk.clone(), start() / 10))
            .collect(),
        alloc: n.users.iter().map(|u| (u.address(), start())).collect(),
    };
    n.c.replay_verify(&g).expect("replay");
}

/// The mempool check (contract code not run) accepts exactly the transactions a block accepts.
#[test]
fn envelope_check_agrees_with_full_execution() {
    let mut n = Net::new(P);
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
            gas_fee(GAS),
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
            gas_fee(GAS),
        ),
        (
            2,
            TxKind::Call {
                contract: c,
                method: "increment".into(),
                input: vec![],
                amount: 2 * start(),
                gas: GAS,
            },
            gas_fee(GAS),
        ),
    ] {
        let t = n.tx(u, kind, fee);
        let (mut a, mut b) = (n.c.state.clone(), n.c.state.clone());
        let full = apply_tx(&mut a, &t, CID, &[0; 32], 9).is_ok();
        let env = apply_tx_envelope(&mut b, &t, CID, &[0; 32], 9).is_ok();
        assert_eq!(full, env);
        // and the envelope never leaves the sender with more than full execution does
        if full {
            let left = |s: &State| {
                crate::demo::deposits(s)
                    .get(&n.addr(u))
                    .copied()
                    .unwrap_or(0)
                    + s.acct(&n.addr(u)).balance
            };
            assert!(left(&b) <= left(&a)); // a deposit the envelope does not know: then the next one may fail in the block
        }
    }
}

/// Run method "run" of `code` as a lone contract (benchmarks).
fn run_code(code: &[u8], storage: Arc<vm::Storage>, input: Vec<u8>, gas: u64) -> vm::Frame {
    run_code_in(P, code, storage, input, gas)
}
fn run_code_in(
    protocol: u32,
    code: &[u8],
    storage: Arc<vm::Storage>,
    input: Vec<u8>,
    gas: u64,
) -> vm::Frame {
    let state = State {
        protocol,
        ..Default::default()
    };
    let mut w = vm::World::new(
        Default::default(),
        Default::default(),
        Default::default(),
        Default::default(),
        vm::At::new(&state, 1),
        [1; 32],
        false,
    );
    let h = sha3(code);
    w.code.insert(h, Arc::new(code.to_vec()));
    w.contracts.insert(
        [2; 32],
        vm::ContractInfo {
            code_hash: h,
            deployer: [1; 32],
            height: 0,
            admin: None,
            upgraded_at: 0,
        },
    );
    w.storage.put_back([2; 32], storage, std::iter::empty());
    vm::run(w, [2; 32], [1; 32], 0, None, input, gas, Some("run")).1
}

/// Worst-case speed of gas: how long one unit of gas takes for the slowest things a contract can
/// do. Run: cargo test --release --lib gas_benchmark -- --ignored --nocapture
/// The dearest thing a block can do with the state on disk: read as many different stored values as its gas buys, each where it has not looked
/// before. Run: cargo test --release --lib full_block_of_reads -- --ignored --nocapture --test-threads 1
#[test]
#[ignore]
fn full_block_of_reads() {
    use std::time::Instant;
    // read keys (8 bytes, at random) until the gas is used up, asking for one byte of each value
    let code = wat(
        r#"(module (import "env" "storage_read" (func $s (param i32 i32 i32 i32) (result i32)))
        (import "env" "input_read" (func $i (param i32)))
        (memory (export "memory") 1)
        (func (export "run") (local $x i64) (call $i (i32.const 0)) (local.set $x (i64.load (i32.const 0)))
          (loop $l
            (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
            (i64.store (i32.const 16) (i64.rem_u (i64.shr_u (local.get $x) (i64.const 20)) (i64.load (i32.const 8))))
            (drop (call $s (i32.const 16) (i32.const 8) (i32.const 64) (i32.const 1)))
            (br $l))))"#,
    );
    for (entries, bytes) in [(1_000_000u64, 32usize), (20_000, 16_384)] {
        let mut n = Net::new(P);
        n.low = None;
        let (c, r) = n.deploy(0, &code, b"");
        assert!(r.ok, "{}", r.error);
        let mut s = n.c.state.clone();
        let (k, v) = (&n.users[1], vec![7u8; bytes]);
        let all = (0..entries).map(|i| (i.to_le_bytes().to_vec(), v.clone()));
        s.v3.storage.take(&c);
        let keys: Vec<Vec<u8>> = (0..entries).map(|i| i.to_le_bytes().to_vec()).collect();
        s.v3.storage.put_back(c, Arc::new(all.collect()), &keys);
        let block = |mut s: State| {
            let mut used = 0;
            for i in 0..vm::MAX_BLOCK_GAS / vm::MAX_TX_GAS {
                let kind = TxKind::Call {
                    contract: c,
                    method: "run".into(),
                    input: [u64le(i * 977 + 5), u64le(entries)].concat(),
                    amount: 0,
                    gas: vm::MAX_TX_GAS,
                };
                let nonce = s.acct(&k.address()).nonce;
                let t = Tx::build(k, kind, gas_fee(vm::MAX_TX_GAS), nonce, CID);
                apply_tx_sig_checked(&mut s, &t, CID, &[9; 32], 2).unwrap();
                let r = s.v3.receipts.last().unwrap();
                assert_eq!(r.error, "out of gas");
                used += r.gas_used;
            }
            used
        };
        let t = Instant::now();
        block(s.clone());
        println!(
            "protocol {P}, {entries} values of {bytes} bytes: in memory {:?}",
            t.elapsed()
        );
        let dir = crate::testdir::fresh("reads");
        let file = Arc::new(crate::statefile::StateFile::open(&dir).unwrap());
        let (mirror, _) = crate::mirror::Mirror::open(&file, None, &s, 2).unwrap();
        mirror.put_on_disk(&mut s).unwrap();
        for what in ["first", "second"] {
            let t = Instant::now();
            block(s.clone());
            println!(
                "protocol {P}, {entries} values of {bytes} bytes: from disk, {what} {:?}",
                t.elapsed()
            );
        }
        drop((s, mirror, file));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
#[ignore] // prints what it costs to start a contract, for docs/AUDIT_PREP.md: cargo test --release start_cost -- --ignored --nocapture
fn start_cost() {
    use std::time::Instant;
    // the largest a contract may ask for before its first instruction: memory, tables, globals
    let table = "(table 10000 funcref)";
    let shapes: Vec<(&str, String)> = vec![
        ("nothing", String::new()),
        ("16 pages", r#"(memory (export "memory") 16)"#.into()),
        (
            "16 pages, 4 tables of 10,000",
            format!(r#"(memory (export "memory") 16){}"#, table.repeat(4)),
        ),
        (
            "the same and 60 KB of data",
            format!(
                r#"(memory (export "memory") 16){} (data (i32.const 0) "{}")"#,
                table.repeat(4),
                "x".repeat(60_000)
            ),
        ),
    ];
    println!("{:<34} {:>10} {:>10} {:>9}", "shape", "gas", "us", "ns/gas");
    for (name, parts) in &shapes {
        let code = wat(&format!(r#"(module {parts} (func (export "run")))"#));
        let (mut gas, mut ns) = (0u64, 0u128);
        for i in 0..550 {
            let at = Instant::now();
            let f = run_code(&code, Default::default(), vec![], 5_000_000);
            assert!(f.ok, "{name}: {}", f.error);
            if i >= 50 {
                ns += at.elapsed().as_nanos();
                gas += f.gas_used;
            }
        }
        println!(
            "{name:<34} {:>10} {:>10.1} {:>9.2}",
            gas / 500,
            ns as f64 / 500e3,
            ns as f64 / gas as f64
        );
    }
}

#[test]
#[ignore]
fn gas_benchmark() {
    use std::time::Instant;
    let host = r#"
      (import "env" "storage_write" (func $sw (param i32 i32 i32 i32)))
      (import "env" "storage_read" (func $sr (param i32 i32 i32 i32) (result i32)))
      (import "env" "sha3" (func $sha (param i32 i32 i32)))
      (import "env" "input_len" (func $il (result i32)))
      (import "env" "height" (func $h (result i64)))
      (memory (export "memory") 16)"#;
    let loop_body = |b: &str| {
        format!(
            r#"(module {host}
              (type $t (func (param i32) (result i32)))
              (table 2 funcref) (elem (i32.const 0) $g $g)
              (func $g (param i32) (result i32) (i32.add (local.get 0) (i32.const 1)))
              (func (export "run") (local $x i64) (local $p i32) (local $i i32)
                (loop $l {b} (br $l))))"#
        )
    };
    let cases: Vec<(&str, String)> = vec![
        (
            "alu i64.div",
            loop_body(
                "(local.set $x (i64.div_u (i64.add (local.get $x) (i64.const 7)) (i64.const 3)))",
            ),
        ),
        (
            "alu i32.add",
            loop_body("(local.set $i (i32.add (local.get $i) (i32.const 1)))"),
        ),
        (
            "load/store",
            loop_body(
                "(local.set $p (i32.and (i32.add (local.get $p) (i32.const 4099)) (i32.const 0xFFF8))) (i64.store (local.get $p) (i64.add (i64.load (local.get $p)) (i64.const 1)))",
            ),
        ),
        ("call", loop_body("(local.set $i (call $g (local.get $i)))")),
        (
            "call_indirect",
            loop_body(
                "(local.set $i (call_indirect (type $t) (local.get $i) (i32.and (local.get $i) (i32.const 1))))",
            ),
        ),
        (
            "br_table",
            loop_body(
                "(block $a (block $b (block $c (br_table $a $b $c (i32.and (local.get $i) (i32.const 3))))) ) (local.set $i (i32.add (local.get $i) (i32.const 1)))",
            ),
        ),
        (
            "memory.fill 64K",
            loop_body(
                "(memory.fill (i32.const 0) (local.get $i) (i32.const 65536)) (local.set $i (i32.add (local.get $i) (i32.const 1)))",
            ),
        ),
        (
            "memory.copy 64K",
            loop_body("(memory.copy (i32.const 0) (i32.const 65536) (i32.const 65536))"),
        ),
        ("host input_len", loop_body("(drop (call $il))")),
        ("host height", loop_body("(drop (call $h))")),
        (
            "storage_write 128B+16K new keys",
            loop_body(
                "(i32.store (i32.const 0) (local.get $i)) (local.set $i (i32.add (local.get $i) (i32.const 1))) (call $sw (i32.const 0) (i32.const 128) (i32.const 4096) (i32.const 16384))",
            ),
        ),
        (
            "storage_write 1B+0 new keys",
            loop_body(
                "(i32.store (i32.const 0) (local.get $i)) (local.set $i (i32.add (local.get $i) (i32.const 1))) (call $sw (i32.const 0) (i32.const 4) (i32.const 4096) (i32.const 0))",
            ),
        ),
        (
            "storage_write same key 16K",
            loop_body("(call $sw (i32.const 0) (i32.const 1) (i32.const 4096) (i32.const 16384))"),
        ),
        (
            "storage_read 16K hit",
            loop_body(
                "(drop (call $sr (i32.const 60000) (i32.const 1) (i32.const 4096) (i32.const 16384)))",
            ),
        ),
        (
            "storage_read 128B miss",
            loop_body(
                "(drop (call $sr (i32.const 0) (i32.const 128) (i32.const 4096) (i32.const 16384)))",
            ),
        ),
        (
            "sha3 16K",
            loop_body("(call $sha (i32.const 0) (i32.const 16384) (i32.const 32768))"),
        ),
        (
            "sha3 0B",
            loop_body("(call $sha (i32.const 0) (i32.const 0) (i32.const 32768))"),
        ),
    ];
    let gas = 20_000_000;
    let mut big = vm::Storage::default();
    big.insert(vec![0], vec![7; 16384]);
    // 1,000 keys so lookups walk a real tree
    for i in 0..1000u32 {
        big.insert(i.to_le_bytes().to_vec(), vec![1; 64]);
    }
    let big = Arc::new(big);
    println!(
        "{:<34} {:>12} {:>10} {:>9}",
        "case", "gas used", "ms", "ns/gas"
    );
    let mut worst = 0f64;
    for (name, src) in &cases {
        let code = wat(src);
        assert!(vm::validate_code(&code), "{name}");
        let _ = &code;
        let mut best = f64::MAX;
        let mut used = 0;
        for _ in 0..3 {
            let t = Instant::now();
            let o = run_code(&code, big.clone(), vec![], gas);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            assert!(!o.ok, "{name}: {}", o.error);
            used = o.gas_used;
            best = best.min(ms);
        }
        let ns = best * 1e6 / used as f64;
        worst = worst.max(ns);
        println!("{name:<34} {used:>12} {best:>10.2} {ns:>9.2}");
    }
    // per-call fixed cost: instantiate a module with 1 MiB memory and a 64 KiB data segment, run nothing
    let data = "x".repeat(60_000);
    let inst = wat(&format!(
        r#"(module (memory (export "memory") 16) (data (i32.const 0) "{data}") (func (export "run")))"#
    ));
    let _ = &inst;
    run_code(&inst, Default::default(), vec![], gas);
    let t = Instant::now();
    let n = 200;
    let mut used = 0;
    for _ in 0..n {
        used = run_code(&inst, Default::default(), vec![0; 16384], gas).gas_used;
    }
    let us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
    println!(
        "{:<34} {used:>12} {:>10.3} {:>9.2}   (per call, 1 MiB memory, 60 KB data, 16 KB input)",
        "instantiate + empty call",
        us / 1e3,
        us * 1e3 / used as f64
    );
    // compile cost: a 64 KiB module never seen before (cache miss on every call)
    let mut funcs = String::new();
    let mut k = 0;
    while funcs.len() < 400_000 {
        funcs += &format!(
            "(func (export \"f{k}\") (local $a i32) {})",
            "(local.set $a (i32.add (local.get $a) (i32.const 1)))".repeat(40)
        );
        k += 1;
    }
    let mut sizes = vec![];
    for salt in 0..20 {
        let src = format!(
            r#"(module (memory (export "memory") 1) (global i32 (i32.const {salt})) {funcs} (func (export "run")))"#
        );
        let code = wat(&src);
        if code.len() > vm::MAX_CODE_BYTES {
            funcs.truncate(funcs.len() * 9 / 10);
            continue;
        }
        sizes.push(code);
    }
    let t = Instant::now();
    let mut used = 0;
    for code in &sizes {
        used = run_code(code, Default::default(), vec![], gas).gas_used;
    }
    let us = t.elapsed().as_secs_f64() * 1e6 / sizes.len() as f64;
    println!(
        "{:<34} {used:>12} {:>10.3} {:>9.2}   (per call, {} byte module, not cached)",
        "compile + call",
        us / 1e3,
        us * 1e3 / used as f64,
        sizes.last().map(|c| c.len()).unwrap_or(0)
    );
    println!(
        "worst loop case: {worst:.2} ns/gas -> a full block ({} gas) about {:.2} s",
        vm::MAX_BLOCK_GAS,
        worst * vm::MAX_BLOCK_GAS as f64 / 1e9
    );
}

/// Cost of the state root per block as the state grows: protocol 2 hashes everything, protocol 3
/// only what changed. Run: cargo test --release --lib state_root_cost -- --ignored --nocapture
#[test]
#[ignore]
fn state_root_cost() {
    use std::time::Instant;
    for n in [10_000usize, 100_000, 1_000_000] {
        for protocol in [2u32, 3] {
            let mut s = State {
                protocol,
                ..State::default()
            };
            for i in 0..n as u64 {
                s.accounts.insert(
                    sha3(&i.to_le_bytes()),
                    Account {
                        balance: i,
                        nonce: 0,
                        pk: None,
                    },
                );
            }
            state_root(&s); // builds the trees once (a node does this as the state grows)
            let t = Instant::now();
            let blocks = 5;
            for b in 0..blocks {
                for j in 0..300u64 {
                    let a = sha3(&((b * 1000 + j) * 7919 % n as u64).to_le_bytes());
                    s.accounts.get_mut(&a).unwrap().balance += 1;
                }
                state_root(&s);
            }
            println!(
                "{n:>9} accounts, protocol {protocol}: {:>9.3} ms per block (300 changed accounts)",
                t.elapsed().as_secs_f64() * 1e3 / blocks as f64
            );
        }
    }
}

// ---- calls between contracts ----

const DRIPPER: &[u8] = include_bytes!("../contracts/build/dripper.wasm");

/// WebAssembly helpers for the call tests: imports, and `$do` = call the contract whose address is
/// at the start of the input, method at 3000 (length `ml`), rest of the input as its input,
/// sending `amt` coins with `gas` gas.
fn caller_wat(ml: usize, method: &str, amt: &str, gas: u64, extra: &str) -> String {
    format!(
        r#"(module
  (import "env" "call" (func $call (param i32 i32 i32 i32 i32 i64 i64) (result i32)))
  (import "env" "input_read" (func $ir (param i32)))
  (import "env" "input_len" (func $il (result i32)))
  (import "env" "set_return" (func $sr (param i32 i32)))
  (import "env" "return_read" (func $rr (param i32)))
  (import "env" "value" (func $value (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 3000) "{method}")
  (func $do (result i32)
    (call $ir (i32.const 0))
    (call $call (i32.const 0) (i32.const 3000) (i32.const {ml}) (i32.const 32)
      (i32.sub (call $il) (i32.const 32)) {amt} (i64.const {gas})))
  (func $status (param i32) (i32.store (i32.const 4000) (local.get 0)) (call $sr (i32.const 4000) (i32.const 4)))
  {extra})"#
    )
}

fn status(r: &Receipt) -> i32 {
    i32::from_le_bytes(r.ret.clone().try_into().unwrap())
}

#[test]
fn contracts_call_contracts() {
    let mut n = Net::new(P);
    let mut init = u64le(1_000);
    init.extend_from_slice(b"QTK");
    let (tok, _) = n.deploy(0, TOKEN, &init);
    let (drip, r) = n.deploy(0, DRIPPER, &tok);
    assert!(r.ok, "{}", r.error);
    // fund the dripper with 250 tokens
    let mut arg = drip.to_vec();
    arg.extend(u64le(250));
    assert!(n.call(0, &tok, "transfer", &arg, 0).ok);
    // bob drips: the dripper calls the token, which sees the dripper as the sender
    let r = n.call(1, &drip, "drip", b"", 0);
    assert!(r.ok, "{}", r.error);
    assert_eq!(n.view_u64(&tok, "balance_of", &n.addr(1)), 100);
    assert_eq!(n.view_u64(&tok, "balance_of", &drip), 150);
    let who: Vec<(Address, &[u8])> = r
        .events
        .iter()
        .map(|e| (e.contract, &e.topic[..]))
        .collect();
    assert_eq!(who, vec![(tok, &b"Transfer"[..]), (drip, &b"Drip"[..])]);
    // twice is refused, and nothing moves
    let r = n.call(1, &drip, "drip", b"", 0);
    assert_eq!(r.error, "abort: already dripped to this address");
    assert_eq!(n.view_u64(&tok, "balance_of", &n.addr(1)), 100);
    // a read-only call can call another contract too
    assert_eq!(n.view_u64(&drip, "left", b""), 150);
    // an unfunded dripper: the token refuses, the dripper aborts, nothing is recorded
    let (dry, _) = n.deploy(0, DRIPPER, &tok);
    let r = n.call(2, &dry, "drip", b"", 0);
    assert_eq!(
        r.error,
        "abort: token transfer failed (is the dripper funded?)"
    );
    assert!(r.events.is_empty());
    let r = n.call(2, &dry, "drip", b"", 0);
    assert_eq!(
        r.error, "abort: token transfer failed (is the dripper funded?)",
        "no 'got' mark was kept"
    );
}

#[test]
fn a_failing_caller_undoes_what_it_called() {
    let mut n = Net::new(P);
    let (counter, _) = n.deploy(0, COUNTER, b"");
    let src = caller_wat(
        9,
        "increment",
        "(i64.const 0)",
        0,
        r#"(func (export "ok") (call $status (call $do)))
           (func (export "boom") (drop (call $do)) unreachable)"#,
    );
    let (c, r) = n.deploy(0, &wat(&src), b"");
    assert!(r.ok, "{}", r.error);
    let r = n.call(1, &c, "ok", &counter, 0);
    assert_eq!((r.ok, status(&r)), (true, vm::CALL_OK));
    assert_eq!(n.view_u64(&counter, "count", b""), 1);
    // read-only: the callee's write fails, so the call reports failure and nothing changes
    let o = n.view(&c, "ok", &counter);
    assert_eq!(o.ret, vm::CALL_FAILED.to_le_bytes());
    let r = n.call(1, &c, "boom", &counter, 0);
    assert_eq!(r.error, "trap: unreachable");
    assert_eq!(
        n.view_u64(&counter, "count", b""),
        1,
        "the callee's increment was undone"
    );
    // calling itself is refused (no re-entrancy); so is an address without a contract
    let r = n.call(1, &c, "ok", &c, 0);
    assert_eq!(status(&r), vm::CALL_REENTRANT);
    let r = n.call(1, &c, "ok", &[7; 32], 0);
    assert_eq!(status(&r), vm::CALL_NO_CONTRACT);
    // `init` cannot be reached through a call
    let src = caller_wat(
        4,
        "init",
        "(i64.const 0)",
        0,
        r#"(func (export "ok") (call $status (call $do)))"#,
    );
    let (c2, _) = n.deploy(0, &wat(&src), b"");
    let r = n.call(1, &c2, "ok", &counter, 0);
    assert_eq!(status(&r), vm::CALL_FAILED);
}

#[test]
fn call_depth_is_limited() {
    let mut n = Net::new(P);
    let src = caller_wat(
        3,
        "hop",
        "(i64.const 0)",
        0,
        r#"(func (export "hop") (local $s i32)
             (if (i32.lt_u (call $il) (i32.const 32)) (then (call $status (i32.const 99)) (return)))
             (local.set $s (call $do))
             (if (i32.eqz (local.get $s)) (then (call $rr (i32.const 4000)) (call $sr (i32.const 4000) (i32.const 4)))
               (else (call $status (local.get $s)))))"#,
    );
    let code = wat(&src);
    let hops: Vec<Address> = (0..10).map(|_| n.deploy(0, &code, b"").0).collect();
    let path = |k: usize| hops[1..k].concat();
    // 7 contracts on the stack: the last one has no address left and returns 99
    let r = n.call(1, &hops[0], "hop", &path(7), 0);
    assert_eq!(status(&r), 99, "{}", r.error);
    // 8 is the limit: the 8th cannot call a 9th
    let r = n.call(1, &hops[0], "hop", &path(8), 0);
    assert_eq!(status(&r), 99);
    let r = n.call(1, &hops[0], "hop", &path(10), 0);
    assert_eq!(status(&r), vm::CALL_TOO_DEEP);
}

#[test]
fn coins_and_gas_through_calls() {
    let mut n = Net::new(P);
    let (piggy, _) = n.deploy(0, PIGGY, b"");
    // forwards the coins it is sent to the piggy bank, as a deposit in its own name
    let src = caller_wat(
        7,
        "deposit",
        "(call $value)",
        0,
        r#"(func (export "fwd") (call $status (call $do)))"#,
    );
    let (fwd, _) = n.deploy(0, &wat(&src), b"");
    let r = n.call(1, &fwd, "fwd", &piggy, 4_000);
    assert_eq!((r.ok, status(&r)), (true, vm::CALL_OK), "{}", r.error);
    assert_eq!(n.balance(&piggy), 4_000);
    assert_eq!(n.balance(&fwd), 0);
    assert_eq!(n.view_u64(&piggy, "deposit_of", &fwd), 4_000);
    // sending more than it has: refused before anything runs
    let src = caller_wat(
        7,
        "deposit",
        "(i64.const 1000000)",
        0,
        r#"(func (export "fwd") (call $status (call $do)))"#,
    );
    let (poor, _) = n.deploy(0, &wat(&src), b"");
    let r = n.call(1, &poor, "fwd", &piggy, 0);
    assert_eq!(status(&r), vm::CALL_NO_COINS);
    // a callee that never stops only burns the gas it was given; the caller carries on
    let spin = wat(r#"(module (memory (export "memory") 1) (func (export "spin") (loop (br 0))))"#);
    let (spinner, _) = n.deploy(0, &spin, b"");
    let src = caller_wat(
        4,
        "spin",
        "(i64.const 0)",
        100_000,
        r#"(func (export "try") (call $status (call $do)))"#,
    );
    let (tryer, _) = n.deploy(0, &wat(&src), b"");
    let r = n.call(1, &tryer, "try", &spinner, 0);
    assert_eq!((r.ok, status(&r)), (true, vm::CALL_FAILED));
    assert!(
        r.gas_used > 100_000 && r.gas_used < 400_000,
        "gas used {}",
        r.gas_used
    );
}

/// Copying the state (every block and every pending-transaction check does) and updating it:
/// persistent maps against a plain BTreeMap. Run:
/// cargo test --release --lib state_copy_cost -- --ignored --nocapture
#[test]
#[ignore]
fn state_copy_cost() {
    use std::collections::BTreeMap;
    use std::time::Instant;
    for n in [100_000u64, 1_000_000] {
        let acct = |i: u64| Account {
            balance: i,
            nonce: 1,
            pk: None,
        };
        let plain: BTreeMap<Address, Account> =
            (0..n).map(|i| (sha3(&i.to_le_bytes()), acct(i))).collect();
        let mut s = State {
            protocol: 3,
            ..State::default()
        };
        for (k, v) in &plain {
            s.accounts.insert(*k, v.clone());
        }
        state_root(&s);
        let reps = 20;
        let t = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(plain.clone());
        }
        let plain_copy = t.elapsed() / reps;
        let t = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(s.clone());
        }
        let copy = t.elapsed() / reps;
        // a block: copy, change 300 accounts, root
        let t = Instant::now();
        for b in 0..reps as u64 {
            let mut c = s.clone();
            for j in 0..300u64 {
                let a = sha3(&((b * 977 + j * 7919) % n).to_le_bytes());
                c.accounts.get_mut(&a).unwrap().balance += 1;
            }
            std::hint::black_box(state_root(&c));
        }
        let block = t.elapsed() / reps;
        let mut p2 = plain.clone();
        let t = Instant::now();
        for j in 0..100_000u64 {
            p2.get_mut(&sha3(&(j % n).to_le_bytes())).unwrap().balance += 1;
        }
        let plain_upd = t.elapsed() / 100_000;
        let mut s2 = s.clone();
        let t = Instant::now();
        for j in 0..100_000u64 {
            s2.accounts
                .get_mut(&sha3(&(j % n).to_le_bytes()))
                .unwrap()
                .balance += 1;
        }
        let upd = t.elapsed() / 100_000;
        println!(
            "{n:>8} accounts: copy {copy:?} (BTreeMap {plain_copy:?}); block of 300 changes incl. copy and root {block:?}; one update {upd:?} (BTreeMap {plain_upd:?}, both incl. a SHA3)"
        );
    }
}

// ---- upgrades ----

const COUNTER_V2: &[u8] = include_bytes!("../contracts/build/counter_v2.wasm");

impl Net {
    fn deploy_admin(&mut self, u: usize, code: &[u8], admin: Option<Address>) -> Address {
        let nonce = self.c.state.acct(&self.addr(u)).nonce;
        let tx = self.tx(
            u,
            TxKind::Deploy {
                code: code.to_vec(),
                input: vec![],
                gas: GAS,
                admin,
            },
            gas_fee(GAS),
        );
        assert!(self.run(tx).ok);
        vm::contract_address(&self.addr(u), nonce)
    }
    fn upgrade_tx(&self, u: usize, c: &Address, code: &[u8]) -> Tx {
        self.tx(
            u,
            TxKind::Upgrade {
                contract: *c,
                code: code.to_vec(),
                input: vec![],
                gas: GAS,
            },
            gas_fee(GAS),
        )
    }
    fn refused(&self, t: &Tx) -> Option<Reject> {
        let mut s = self.c.state.clone();
        apply_tx(&mut s, t, CID, &[0; 32], 1).err()
    }
}

#[test]
fn contracts_are_immutable_unless_deployed_with_an_admin() {
    let mut n = Net::new(P);
    let fixed = n.deploy_admin(0, COUNTER, None);
    assert_eq!(n.c.state.v3.contracts[&fixed].admin, None);
    assert!(matches!(
        n.refused(&n.upgrade_tx(0, &fixed, COUNTER_V2)),
        Some(Reject::NotAdmin)
    ));
    // nor can anyone take the admin role of a contract that has none
    let t = n.tx(
        0,
        TxKind::SetAdmin {
            contract: fixed,
            admin: Some(n.addr(0)),
        },
        LEAST,
    );
    assert!(matches!(n.refused(&t), Some(Reject::NotAdmin)));
    // an upgrade of an address without a contract is refused the same way
    assert!(matches!(
        n.refused(&n.upgrade_tx(0, &[3; 32], COUNTER_V2)),
        Some(Reject::NotAdmin)
    ));
}

#[test]
fn admin_upgrades_keep_storage_and_coins() {
    let mut n = Net::new(P);
    let alice = n.addr(0);
    let c = n.deploy_admin(0, COUNTER, Some(alice));
    for _ in 0..3 {
        assert!(n.call(1, &c, "increment", b"", 0).ok);
    }
    let tx = n.tx(2, TxKind::Transfer { to: c, amount: 77 }, LEAST);
    n.block(&[tx]);
    // the old code has no `add`
    assert_eq!(n.call(1, &c, "add", &u64le(10), 0).error, "no such method");
    // bob is not the admin
    assert!(matches!(
        n.refused(&n.upgrade_tx(1, &c, COUNTER_V2)),
        Some(Reject::NotAdmin)
    ));
    let old_hash = n.c.state.v3.contracts[&c].code_hash;
    let r = n.run(n.upgrade_tx(0, &c, COUNTER_V2));
    assert!(r.ok, "{}", r.error);
    assert_eq!(r.contract, Some(c));
    assert_eq!(r.events[0].topic, b"Migrated");
    assert_eq!(r.events[0].data, u64le(3), "migrate saw the old storage");
    let info = n.c.state.v3.contracts[&c].clone();
    assert_eq!(info.code_hash, sha3(COUNTER_V2));
    assert_eq!(info.upgraded_at, n.c.height());
    assert!(
        n.c.state.v3.code.contains_key(&old_hash),
        "old code stays stored"
    );
    // same storage, same coins, new method
    assert_eq!(n.view_u64(&c, "count", b""), 3);
    assert_eq!(n.balance(&c), 77);
    let r = n.call(1, &c, "add", &u64le(10), 0);
    assert_eq!((r.ok, r.ret.clone()), (true, u64le(13)));
    // `migrate` cannot be called afterwards, by a transaction, a view or another contract
    let call = |m: &str| TxKind::Call {
        contract: c,
        method: m.into(),
        input: vec![],
        amount: 0,
        gas: GAS,
    };
    assert!(matches!(
        n.refused(&n.tx(1, call("migrate"), FEE)),
        Some(Reject::BadMethod)
    ));
    assert!(view_call(&n.c.state, &c, "migrate", vec![], [0; 32], 1).is_err());
    let src = caller_wat(
        7,
        "migrate",
        "(i64.const 0)",
        0,
        r#"(func (export "ok") (call $status (call $do)))"#,
    );
    let (callr, _) = n.deploy(0, &wat(&src), b"");
    let r = n.call(1, &callr, "ok", &c, 0);
    assert_eq!(status(&r), vm::CALL_FAILED);
}

#[test]
fn failed_upgrades_change_nothing() {
    let mut n = Net::new(P);
    let alice = n.addr(0);
    let c = n.deploy_admin(0, COUNTER, Some(alice));
    assert!(n.call(1, &c, "increment", b"", 0).ok);
    let before = n.c.state.v3.contracts[&c].clone();
    let codes = n.c.state.v3.code.len();
    // code that does not compile
    let r = n.run(n.upgrade_tx(0, &c, b"junk"));
    assert_eq!((r.ok, r.error.as_str()), (false, "invalid code"));
    // a migrate that aborts (and writes before it does)
    let bad = wat(
        r#"(module (import "env" "storage_write" (func $w (param i32 i32 i32 i32)))
             (import "env" "abort" (func $a (param i32 i32)))
             (memory (export "memory") 1) (data (i32.const 0) "count")
             (func (export "migrate") (call $w (i32.const 0) (i32.const 5) (i32.const 0) (i32.const 8))
               (call $a (i32.const 0) (i32.const 5))))"#,
    );
    let r = n.run(n.upgrade_tx(0, &c, &bad));
    assert_eq!(r.error, "abort: count");
    assert_eq!(n.c.state.v3.contracts[&c], before);
    assert_eq!(n.c.state.v3.code.len(), codes, "new code removed again");
    assert_eq!(n.view_u64(&c, "count", b""), 1, "storage untouched");
    assert_eq!(
        n.call(1, &c, "increment", b"", 0).ret,
        u64le(2),
        "old code still runs"
    );
}

#[test]
fn admin_role_can_move_or_be_given_up() {
    let mut n = Net::new(P);
    let (alice, bob) = (n.addr(0), n.addr(1));
    let c = n.deploy_admin(0, COUNTER, Some(alice));
    let set = |n: &Net, u: usize, a: Option<Address>| {
        n.tx(
            u,
            TxKind::SetAdmin {
                contract: c,
                admin: a,
            },
            LEAST,
        )
    };
    let t = set(&n, 0, Some(bob));
    n.block(&[t]);
    assert_eq!(n.c.state.v3.contracts[&c].admin, Some(bob));
    assert!(matches!(
        n.refused(&n.upgrade_tx(0, &c, COUNTER_V2)),
        Some(Reject::NotAdmin)
    ));
    assert!(n.run(n.upgrade_tx(1, &c, COUNTER_V2)).ok);
    // bob gives it up: nobody can change the code again, bob included
    let t = set(&n, 1, None);
    n.block(&[t]);
    assert_eq!(n.c.state.v3.contracts[&c].admin, None);
    assert!(matches!(
        n.refused(&n.upgrade_tx(1, &c, COUNTER)),
        Some(Reject::NotAdmin)
    ));
    assert!(matches!(
        n.refused(&set(&n, 1, Some(bob))),
        Some(Reject::NotAdmin)
    ));
    // the mempool check sees an admin change too (it decides who may upgrade next)
    let mut n2 = Net::new(P);
    let c2 = n2.deploy_admin(0, COUNTER, Some(n2.addr(0)));
    let mut s = n2.c.state.clone();
    let give = n2.tx(
        0,
        TxKind::SetAdmin {
            contract: c2,
            admin: Some(n2.addr(1)),
        },
        LEAST,
    );
    apply_tx_envelope(&mut s, &give, CID, &[0; 32], 1).unwrap();
    assert_eq!(s.v3.contracts[&c2].admin, Some(n2.addr(1)));
}
