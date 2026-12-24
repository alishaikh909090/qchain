//! Contracts (protocol 3) under hostile input: arbitrary WebAssembly deployed and called, and
//! random call sequences against the example contracts (counter, token, piggy bank, and a dripper
//! that calls the token). Signatures are
//! skipped (`apply_tx_sig_checked`): the target is the VM and the accounting around it.
//! After every transaction:
//!   - nothing panics (a crash here would stop every validator);
//!   - a refused transaction leaves the state byte-for-byte unchanged;
//!   - supply == genesis supply + minted - burned (contracts cannot create or destroy coins);
//!   - a failed contract changes nothing but the sender's fee and nonce (and the receipt list);
//!   - running the same transaction twice from the same state gives the same state root
//!     (catches non-determinism, including any effect of the compiled-module cache).
//!
//! 220 to 229: a multisig of two people that a third one wants to rob, who must never change anything in it. 230 to 239: a time lock, which
//! always holds exactly the coins its locks still owe. 240 or more: three people use a token of the standard (QTS-1); the balances always add up to the supply.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::chain::{
    Chain, Genesis, State, Tx, TxBody, TxKind, apply_tx_sig_checked, state_root,
};
use qchain::crypto::{Address, Keypair, SCHEME_MLDSA65};
use qchain::vm;
use std::sync::OnceLock;

const CID: u32 = 78;
const COUNTER: &[u8] = include_bytes!("../../contracts/build/counter.wasm");
const TOKEN: &[u8] = include_bytes!("../../contracts/build/token.wasm");
const PIGGY: &[u8] = include_bytes!("../../contracts/build/piggybank.wasm");
const DRIPPER: &[u8] = include_bytes!("../../contracts/build/dripper.wasm");
const MULTISIG: &[u8] = include_bytes!("../../contracts/build/multisig.wasm");
const TIMELOCK: &[u8] = include_bytes!("../../contracts/build/timelock.wasm");
const STANDARD: &[u8] = include_bytes!("../../contracts/build/standard_token.wasm");
const TOKEN_METHODS: &[&str] = &[
    "transfer", "approve", "transfer_from", "mint", "burn", "set_owner", "allowance", "name", "init",
];
const METHODS: &[&str] = &[
    "increment", "count", "transfer", "balance_of", "name", "total_supply", "deposit", "withdraw",
    "deposit_of", "drip", "left", "f", "g", "run", "memory", "init", "",
];

struct Fixture {
    keys: Vec<Keypair>,
    state: State,
    /// the same with the token of the standard
    with: State,
    supply: u64,
    contracts: Vec<Address>,
    /// the token of the standard, its supply with the third user
    standard: Address,
    /// owned by the fourth and the fifth user, who must both agree; it has 5,000 coins
    multisig: Address,
    timelock: Address,
}

fn tx(k: &Keypair, nonce: u64, kind: TxKind, fee: u64) -> Tx {
    Tx {
        body: TxBody {
            scheme: SCHEME_MLDSA65,
            from: k.address(),
            kind,
            fee,
            nonce,
            chain_id: CID,
        },
        sig: vec![],
        pk: Some(k.pk.clone()),
    }
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let keys: Vec<Keypair> = (0..6u8).map(|i| Keypair::from_seed(&[i + 1; 32])).collect();
        let g = Genesis {
            chain_id: CID,
            validators: keys[..4].iter().map(|k| (k.pk.clone(), 100_000)).collect(),
            alloc: keys.iter().map(|k| (k.address(), 1_000_000)).collect(),
        };
        let mut state = Chain::from_genesis_protocol(&g, 3).state;
        let supply = state.supply();
        let deployer = &keys[4];
        let mut contracts = vec![];
        let mut token_init = 1_000u64.to_le_bytes().to_vec();
        token_init.extend_from_slice(b"FZ");
        for (n, (code, input)) in [(COUNTER, vec![]), (TOKEN, token_init), (PIGGY, vec![])]
            .into_iter()
            .enumerate()
        {
            let t = tx(
                deployer,
                n as u64,
                TxKind::Deploy {
                    code: code.to_vec(),
                    input,
                    gas: 2_000_000,
                admin: None,
                },
                2,
            );
            apply_tx_sig_checked(&mut state, &t, CID, &keys[0].address(), 1).unwrap();
            assert!(state.v3.receipts.last().unwrap().ok);
            contracts.push(vm::contract_address(&deployer.address(), n as u64));
        }
        // a dripper on the token, funded with 500 tokens: calls between contracts
        let token = contracts[1];
        let t = tx(
            deployer,
            3,
            TxKind::Deploy { code: DRIPPER.to_vec(), input: token.to_vec(), gas: 2_000_000, admin: None },
            2,
        );
        apply_tx_sig_checked(&mut state, &t, CID, &keys[0].address(), 1).unwrap();
        assert!(state.v3.receipts.last().unwrap().ok);
        let dripper = vm::contract_address(&deployer.address(), 3);
        let mut arg = dripper.to_vec();
        arg.extend(500u64.to_le_bytes());
        let t = tx(
            deployer,
            4,
            TxKind::Call { contract: token, method: "transfer".into(), input: arg, amount: 0, gas: 2_000_000 },
            2,
        );
        apply_tx_sig_checked(&mut state, &t, CID, &keys[0].address(), 1).unwrap();
        assert!(state.v3.receipts.last().unwrap().ok);
        contracts.push(dripper);
        let mut input = [1_000u64, 2, 1].map(u64::to_le_bytes).concat();
        input.extend_from_slice(b"FZS Fuzz");
        let t = tx(
            &keys[5],
            0,
            TxKind::Deploy { code: STANDARD.to_vec(), input, gas: 2_000_000, admin: None },
            2,
        );
        let mut with = state.clone();
        apply_tx_sig_checked(&mut with, &t, CID, &keys[0].address(), 1).unwrap();
        assert!(with.v3.receipts.last().unwrap().ok);
        let standard = vm::contract_address(&keys[5].address(), 0);
        let own = [&2u64.to_le_bytes()[..], &keys[3].address(), &keys[4].address()].concat();
        for (n, code, input) in [(1, MULTISIG, own), (2, TIMELOCK, vec![])] {
            let kind = TxKind::Deploy { code: code.to_vec(), input, gas: 2_000_000, admin: None };
            apply_tx_sig_checked(&mut with, &tx(&keys[5], n, kind, 2), CID, &keys[0].address(), 1).unwrap();
            assert!(with.v3.receipts.last().unwrap().ok);
        }
        let multisig = vm::contract_address(&keys[5].address(), 1);
        let timelock = vm::contract_address(&keys[5].address(), 2);
        let t = tx(&keys[5], 3, TxKind::Transfer { to: multisig, amount: 5_000 }, 1);
        apply_tx_sig_checked(&mut with, &t, CID, &keys[0].address(), 1).unwrap();
        Fixture {
            keys,
            state,
            with,
            supply,
            contracts,
            standard,
            multisig,
            timelock,
        }
    })
}

struct R<'a>(&'a [u8]);
impl R<'_> {
    fn u8(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }
    fn take(&mut self, n: usize) -> &[u8] {
        let n = n.min(self.0.len());
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
}

fn check(f: &Fixture, s: &mut State, t: &Tx) {
    check_at(f, s, t, 2)
}
fn check_at(f: &Fixture, s: &mut State, t: &Tx, height: u64) {
    let before = s.clone();
    let receipts_before = s.v3.receipts.len();
    let mut twin = s.clone();
    let r = apply_tx_sig_checked(s, t, CID, &f.keys[0].address(), height);
    let r2 = apply_tx_sig_checked(&mut twin, t, CID, &f.keys[0].address(), height);
    assert_eq!(r.is_ok(), r2.is_ok());
    assert_eq!(state_root(s), state_root(&twin), "same transaction, different result");
    match r {
        Err(_) => assert_eq!(*s, before, "refused transaction changed the state"),
        Ok(()) if s.v3.receipts.len() == receipts_before => {
            // only SetAdmin runs no code and leaves no receipt
            assert!(matches!(t.body.kind, TxKind::SetAdmin { .. }), "no receipt");
        }
        Ok(()) => {
            let rc = s.v3.receipts.last().expect("a contract tx leaves a receipt");
            if !rc.ok {
                // only the fee and nonce moved, and the receipt was added
                let mut expect = before.clone();
                let a = expect.accounts.get_mut(&t.body.from).unwrap();
                a.balance -= t.body.fee;
                a.nonce += 1;
                if a.pk.is_none() {
                    a.pk = t.pk.clone();
                }
                expect.accounts.entry(f.keys[0].address()).or_default().balance += t.body.fee;
                expect.v3.receipts = s.v3.receipts.clone();
                // a failed call puts back the storage map it took out (possibly as a new entry)
                for (c, st) in s.v3.storage.iter() {
                    let old = before.v3.storage.get(c).unwrap_or_default();
                    assert_eq!(**st, *old, "failed contract changed storage");
                }
                expect.v3.storage = s.v3.storage.clone();
                assert_eq!(*s, expect, "failed contract changed more than fee and nonce");
            }
        }
    }
    assert_eq!(f.supply + s.minted - s.burned, s.supply(), "supply conservation");
    let fresh: State = qchain::codec::from_slice(&qchain::codec::to_vec(&*s).unwrap()).unwrap();
    assert_eq!(state_root(&fresh), state_root(s), "incremental state root");
}

fn view(s: &State, c: &Address, method: &str, input: Vec<u8>) -> Vec<u8> {
    qchain::chain::view_call(s, c, method, input, [0; 32], 2).map(|f| f.ret).unwrap_or_default()
}

fn multisig(f: &Fixture, mut r: R) {
    let mut s = f.with.clone();
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let who = 3 + p as usize % 3; // 5 is the thief
        let user = &f.keys[who];
        let to = f.keys[(p >> 2) as usize % 6].address();
        let id = (n as u64 % 8).to_le_bytes();
        let count = |what: &[&[u8]]| what.concat();
        let (method, mut input) = match m & 0x7f {
            0..20 => ("propose_pay", count(&[&to, &(n as u64 * 30).to_le_bytes()])),
            20..30 => ("propose_owners", count(&[&(1 + n as u64 % 3).to_le_bytes(), &user.address(), &to])),
            30..45 => {
                let call = [&f.standard[..], &(n as u64).to_le_bytes(), &8u64.to_le_bytes(), b"transfer"].concat();
                ("propose_call", count(&[&call, &to, &1u64.to_le_bytes()]))
            }
            45..80 => {
                let mut seen = view(&s, &f.multisig, "proposal", id.to_vec());
                seen.resize(32, 0);
                ("approve", count(&[&id, &seen]))
            }
            80..85 => ("revoke", id.to_vec()),
            _ => ("execute", id.to_vec()),
        };
        if m & 0x80 != 0 {
            input = r.take(n as usize % 90).to_vec();
        }
        let owners = view(&s, &f.multisig, "owners_of", vec![]);
        let is_owner = owners[8..].chunks(32).any(|a| a == user.address());
        let (coins, store) = (s.acct(&f.multisig).balance, s.v3.storage.get(&f.multisig));
        let kind = TxKind::Call { contract: f.multisig, method: method.into(), input, amount: 0, gas: 1_000_000 };
        let nonce = s.acct(&user.address()).nonce;
        check(f, &mut s, &tx(user, nonce, kind, 1));
        if !is_owner {
            assert!(!s.v3.receipts.last().unwrap().ok, "a stranger was served");
            assert_eq!(s.v3.storage.get(&f.multisig), store);
        }
        if !is_owner || method != "execute" {
            assert_eq!(s.acct(&f.multisig).balance, coins, "coins moved without `execute`");
        }
    }
}

fn timelock(f: &Fixture, mut r: R) {
    let mut s = f.with.clone();
    let mut height = 2u64;
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let user = &f.keys[3 + p as usize % 3];
        let to = f.keys[3 + (p >> 2) as usize % 3].address();
        height += (p >> 6) as u64;
        let id = (n as u64 % 16).to_le_bytes().to_vec();
        let (method, mut input, amount) = match m & 0x7f {
            0..50 => {
                let (a, b, c) = (n as u64 & 7, n as u64 >> 3 & 7, n as u64 >> 6);
                let start = (height + a).saturating_sub(4);
                let mut v = to.to_vec();
                for x in [start, start + b, start + b + c * 5, m as u64 & 1] {
                    v.extend(x.to_le_bytes());
                }
                ("lock_coins", v, 1 + n as u64 * 7)
            }
            50..100 => ("claim", id, 0),
            _ => ("cancel", id, 0),
        };
        if m & 0x80 != 0 {
            input = r.take(n as usize % 90).to_vec();
        }
        let kind = TxKind::Call { contract: f.timelock, method: method.into(), input, amount, gas: 1_000_000 };
        let nonce = s.acct(&user.address()).nonce;
        check_at(f, &mut s, &tx(user, nonce, kind, 1), height);
        let st = s.v3.storage.get(&f.timelock).unwrap_or_default();
        let num = |v: &[u8]| u64::from_le_bytes(v.try_into().unwrap());
        let owed: u64 = (st.iter().filter(|(k, _)| k.starts_with(b"l:")))
            .map(|(_, v)| num(&v[96..104]) - num(&v[104..112]))
            .sum();
        assert_eq!(s.acct(&f.timelock).balance, owed, "holds something else than it owes");
    }
}

fn standard(f: &Fixture, mut r: R) {
    let mut s = f.with.clone();
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let user = &f.keys[3 + p as usize % 3];
        let who = |i: u8| match i % 8 {
            6 => [0; 32],
            7 => f.standard,
            i => f.keys[i as usize % 6].address(),
        };
        let small = |n: u8| match n {
            250.. => u64::MAX - (n as u64 - 250),
            n => n as u64 * 5,
        };
        let method = TOKEN_METHODS[(m & 0x7f) as usize % TOKEN_METHODS.len()];
        let (a, b, x) = (who(p >> 2), who(n), small(n));
        let mut input = match method {
            _ if m & 0x80 != 0 => r.take(n as usize % 90).to_vec(),
            "transfer" | "mint" => a.to_vec(),
            "transfer_from" => [a, b].concat(),
            "allowance" => [a, b].concat(),
            "approve" => {
                let key = [b"a:", &user.address()[..], &a].concat();
                let now = s.v3.storage.get(&f.standard).unwrap_or_default();
                let now = now.get(&key).map_or(vec![0; 8], |v| v.to_vec());
                [&a[..], &now].concat()
            }
            "set_owner" => if n & 1 == 0 { a.to_vec() } else { vec![] },
            _ => vec![],
        };
        if m & 0x80 == 0 && matches!(method, "transfer" | "mint" | "transfer_from" | "approve" | "burn") {
            input.extend(x.to_le_bytes());
        }
        let gas = if n == 249 { 150_000 } else { 1_000_000 }; // also: gas that ends in the middle
        let nonce = s.acct(&user.address()).nonce;
        let kind = TxKind::Call { contract: f.standard, method: method.into(), input, amount: 0, gas };
        check(f, &mut s, &tx(user, nonce, kind, vm::gas_fee(gas)));
        let st = s.v3.storage.get(&f.standard).unwrap_or_default();
        let num = |v: &[u8]| u64::from_le_bytes(v.try_into().unwrap()) as u128;
        let sum: u128 = st.iter().filter(|(k, _)| k.starts_with(b"b:")).map(|(_, v)| num(v)).sum();
        let supply = st.get(&b"supply".to_vec()).map_or(0, |v| num(&v));
        assert_eq!(sum, supply, "balances do not add up to the supply");
    }
}

fuzz_target!(|data: &[u8]| {
    let f = fixture();
    let mut s = f.state.clone();
    let mut r = R(data);
    let Some(mode) = r.u8() else { return };
    match mode {
        220..230 => return multisig(f, r),
        230..240 => return timelock(f, r),
        240.. => return standard(f, r),
        _ => {}
    }
    let user = &f.keys[5];
    let mut nonce = 0;
    if mode % 2 == 0 {
        // arbitrary code: deploy it, then call one method a few times
        let (Some(m), Some(g)) = (r.u8(), r.u8()) else { return };
        let gas = (g as u64 + 1) * 40_000;
        let code = r.0.to_vec();
        let t = tx(
            user,
            0,
            TxKind::Deploy {
                code,
                input: vec![m],
                gas,
                admin: (m & 1 == 1).then(|| user.address()),
            },
            vm::gas_fee(gas),
        );
        check(f, &mut s, &t);
        let addr = vm::contract_address(&user.address(), 0);
        nonce = s.acct(&user.address()).nonce;
        if s.v3.contracts.contains_key(&addr) {
            for i in 0..2u8 {
                let t = tx(
                    user,
                    nonce,
                    TxKind::Call {
                        contract: addr,
                        method: METHODS[(m as usize + i as usize) % METHODS.len()].into(),
                        input: vec![i; (m % 40) as usize],
                        amount: (g % 3) as u64,
                        gas,
                    },
                    vm::gas_fee(gas),
                );
                check(f, &mut s, &t);
                nonce = s.acct(&user.address()).nonce;
                // a read-only call must not crash either (it cannot change `s`: it only borrows it)
                let _ = qchain::chain::view_call(
                    &s,
                    &addr,
                    METHODS[m as usize % METHODS.len()],
                    vec![i],
                    user.address(),
                    2,
                );
            }
            // upgrade it (to an example, or to itself), maybe after giving up the admin role:
            // refused without the role, and a failed upgrade must change nothing but fee and nonce
            if g & 1 == 1 {
                let t = tx(user, nonce, TxKind::SetAdmin { contract: addr, admin: None }, 1);
                check(f, &mut s, &t);
                nonce = s.acct(&user.address()).nonce;
            }
            let code = match g % 4 {
                0 => COUNTER.to_vec(),
                1 => TOKEN.to_vec(),
                2 => data[3..].to_vec(),
                _ => b"not wasm".to_vec(),
            };
            let t = tx(
                user,
                nonce,
                TxKind::Upgrade { contract: addr, code, input: vec![m], gas },
                vm::gas_fee(gas),
            );
            check(f, &mut s, &t);
        }
        return;
    }
    // call sequences against the example contracts
    while let (Some(c), Some(m), Some(a), Some(g), Some(n)) = (r.u8(), r.u8(), r.u8(), r.u8(), r.u8()) {
        let contract = if c == 255 {
            [c; 32] // no contract there
        } else {
            f.contracts[c as usize % f.contracts.len()]
        };
        let mut input = r.take(n as usize % 80).to_vec();
        if m & 0x80 != 0 {
            // a real address (one of ours) in front, so transfers and balance lookups hit
            let mut v = f.keys[(m as usize) % f.keys.len()].address().to_vec();
            v.append(&mut input);
            input = v;
        }
        let gas = (g as u64 + 1) * 20_000;
        let fee = vm::gas_fee(gas) + (a as u64 >> 7);
        let t = tx(
            user,
            nonce,
            TxKind::Call {
                contract,
                method: METHODS[(m & 0x7f) as usize % METHODS.len()].into(),
                input,
                amount: [0, 1, 7, 1_000, 999_999, 2_000_000][a as usize % 6],
                gas,
            },
            fee,
        );
        check(f, &mut s, &t);
        nonce = s.acct(&user.address()).nonce;
    }
});
