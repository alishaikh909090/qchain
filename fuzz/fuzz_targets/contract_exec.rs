//! Contracts (protocol 3, and 5 for inputs of odd length) under hostile input: arbitrary WebAssembly deployed and called, and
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
//! The first byte of the input chooses. 200 to 205: an escrow, which always holds exactly what its open deals are worth. 206 to 211: a
//! collection, in which every item is in exactly one list. 212 to 219: an exchange of coins and a token, whose product no trade makes smaller.
//! 220 to 229: a multisig of two people that a third one wants to rob, who must never change anything in it. 230 to 239: a time lock, which
//! always holds exactly the coins its locks still owe. 240 or more: three people use a token of the standard (QTS-1); the balances always add up to the supply.
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::chain::{
    Chain, Genesis, State, Tx, TxBody, TxKind, apply_tx_sig_checked, state_root,
};
use qchain::crypto::{Address, Keypair, SCHEME_MLDSA65};
use qchain::vm;
use qchain::rules::rules;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

const CID: u32 = 78;
const COUNTER: &[u8] = include_bytes!("../../contracts/build/counter.wasm");
const TOKEN: &[u8] = include_bytes!("../../contracts/build/token.wasm");
const PIGGY: &[u8] = include_bytes!("../../contracts/build/piggybank.wasm");
const DRIPPER: &[u8] = include_bytes!("../../contracts/build/dripper.wasm");
const MULTISIG: &[u8] = include_bytes!("../../contracts/build/multisig.wasm");
const TIMELOCK: &[u8] = include_bytes!("../../contracts/build/timelock.wasm");
const STANDARD: &[u8] = include_bytes!("../../contracts/build/standard_token.wasm");
const ESCROW: &[u8] = include_bytes!("../../contracts/build/escrow.wasm");
const COLLECTION: &[u8] = include_bytes!("../../contracts/build/collection.wasm");
const EXCHANGE: &[u8] = include_bytes!("../../contracts/build/exchange.wasm");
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
    /// `with`, a second token that the users 4 to 6 have a million of each, and the three contracts below, which may take all of it
    market: State,
    coin: Address,
    escrow: Address,
    collection: Address,
    exchange: Address,
}

/// The protocol of this run: 3, or 5 for inputs of odd length.
static PROTOCOL: AtomicU32 = AtomicU32::new(3);

/// `fee` as under protocol 3. Under protocol 5 calls get twice the gas, since much costs up to twice as much, and pay for it.
fn tx(k: &Keypair, nonce: u64, mut kind: TxKind, mut fee: u64) -> Tx {
    if PROTOCOL.load(Relaxed) == 5 {
        let mut bought = 0;
        if let TxKind::Call { gas, .. } | TxKind::Deploy { gas, .. } | TxKind::Upgrade { gas, .. } = &mut kind {
            fee -= vm::gas_fee(*gas).min(fee);
            *gas = (*gas * 2).min(vm::MAX_TX_GAS);
            bought = *gas;
        }
        fee += rules(5).gas_fee(bought);
    }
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
    static F: [OnceLock<Fixture>; 2] = [const { OnceLock::new() }; 2];
    let protocol = PROTOCOL.load(Relaxed);
    F[(protocol == 5) as usize].get_or_init(|| {
        let coin = rules(protocol).coin;
        let keys: Vec<Keypair> = (0..6u8).map(|i| Keypair::from_seed(&[i + 1; 32])).collect();
        let g = Genesis {
            chain_id: CID,
            validators: keys[..4].iter().map(|k| (k.pk.clone(), 100_000 * coin)).collect(),
            alloc: keys.iter().map(|k| (k.address(), 1_000_000 * coin)).collect(),
        };
        let mut state = Chain::from_genesis_protocol(&g, protocol).state;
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
        let mut market = with.clone();
        let mut run = |user: usize, kind: TxKind| {
            let nonce = market.acct(&keys[user].address()).nonce;
            apply_tx_sig_checked(&mut market, &tx(&keys[user], nonce, kind, 3), CID, &keys[0].address(), 1).unwrap();
            let r = market.v3.receipts.last().unwrap();
            assert!(r.ok, "{}", r.error);
            vm::contract_address(&keys[user].address(), nonce)
        };
        let deploy = |code: &[u8], input: Vec<u8>| TxKind::Deploy { code: code.to_vec(), input, gas: 3_000_000, admin: None };
        let call = |to: Address, method: &str, input: Vec<u8>, amount| TxKind::Call {
            contract: to, method: method.into(), input, amount, gas: 3_000_000,
        };
        let nums = |n: &[u64]| n.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let coin = run(5, deploy(STANDARD, [nums(&[3_000_000, 0, 0]), b"MKT Market".to_vec()].concat()));
        let escrow = run(5, deploy(ESCROW, vec![]));
        let collection = run(5, deploy(COLLECTION, [nums(&[12]), b"ONE Things".to_vec()].concat()));
        let exchange = run(5, deploy(EXCHANGE, [&[0; 32], &coin[..], b"LP Pool"].concat()));
        for u in 3..5 {
            run(5, call(coin, "transfer", [&keys[u].address()[..], &nums(&[1_000_000])].concat(), 0));
        }
        for u in 3..6 {
            for c in [escrow, exchange] {
                run(u, call(coin, "approve", [&c[..], &nums(&[0, u64::MAX])].concat(), 0));
            }
        }
        run(5, call(exchange, "add", nums(&[3_000, 9_000, 0, u64::MAX]), 3_000));
        Fixture {
            market,
            coin,
            escrow,
            collection,
            exchange,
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
    let entries = s.v3.storage.iter().flat_map(|(_, st)| st.iter().map(|(k, v)| (k.len(), v.len())).collect::<Vec<_>>());
    let deposits: u64 = entries.map(|(k, v)| (k + v + 32) as u64 * s.rules().deposit_per_byte).sum();
    assert_eq!(s.v5.deposits, deposits, "deposits are not what the entries take");
    let fresh: State = qchain::codec::from_slice(&qchain::codec::to_vec(&*s).unwrap()).unwrap();
    assert_eq!(state_root(&fresh), state_root(s), "incremental state root");
}

/// What a contract keeps, without whose deposit is kept for it (protocol 5).
fn stored(s: &State, c: &Address) -> std::collections::BTreeMap<Vec<u8>, Vec<u8>> {
    let st = s.v3.storage.get(c).unwrap_or_default();
    st.iter().map(|(k, v)| (k.clone(), vm::kept(s.rules(), v).1.to_vec())).collect()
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
        let st = stored(&s, &f.timelock);
        let num = |v: &[u8]| u64::from_le_bytes(v.try_into().unwrap());
        let owed: u64 = (st.iter().filter(|(k, _)| k.starts_with(b"l:")))
            .map(|(_, v)| num(&v[96..104]) - num(&v[104..112]))
            .sum();
        assert_eq!(s.acct(&f.timelock).balance, owed, "holds something else than it owes");
    }
}

fn number(v: &[u8]) -> u64 {
    u64::from_le_bytes(v.try_into().unwrap())
}
/// Calls one of the contracts of `market` as one of three users; `m & 0x80` replaces the input by anything.
#[allow(clippy::too_many_arguments)]
fn deal(f: &Fixture, s: &mut State, r: &mut R, m: u8, n: u8, user: usize, to: Address, method: &str, mut input: Vec<u8>, amount: u64, height: u64) {
    if m & 0x80 != 0 {
        input = r.take(n as usize % 200).to_vec();
    }
    let amount = amount + (n == 7) as u64; // coins by mistake, or one too many
    let kind = TxKind::Call { contract: to, method: method.into(), input, amount, gas: 2_000_000 };
    let user = &f.keys[user];
    let nonce = s.acct(&user.address()).nonce;
    check_at(f, s, &tx(user, nonce, kind, 2), height);
}
fn held(f: &Fixture, s: &State, who: &Address) -> u64 {
    number(&view(s, &f.coin, "balance_of", who.to_vec()))
}

fn escrow(f: &Fixture, mut r: R) {
    let mut s = f.market.clone();
    let mut height = 2u64;
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let who = 3 + p as usize % 3;
        height += (p >> 6) as u64;
        let id = (n as u64 % 8).to_le_bytes().to_vec();
        let mut amount = 0;
        let (method, input) = match m & 0x7f {
            0..30 => {
                let (what, x) = if m & 1 == 0 { ([0; 32], 1 + n as u64 * 9) } else { (f.coin, 1 + n as u64 * 70) };
                amount = if m & 1 == 0 { x } else { 0 };
                let (b, c) = if p & 0x20 == 0 { (1, 2) } else { (2, 1) };
                let other = |i: usize| f.keys[3 + (who - 3 + i) % 3].address();
                let end = (height + n as u64 % 9).to_le_bytes();
                let judge = (p as u64 >> 2 & 7).to_le_bytes();
                ("open", [&what[..], &x.to_le_bytes(), &other(b), &other(c), &[7; 32], &end, &judge].concat())
            }
            30..60 => {
                let mut seen = view(&s, &f.escrow, "deal", id.clone());
                seen.resize(32, 0);
                ("accept", [id, seen].concat())
            }
            60..64 => ("cancel", id),
            64..70 => ("release", id),
            70..76 => ("refund", id),
            76..100 => ("dispute", id),
            100..115 => ("decide", [id, (n as u64 * 5).to_le_bytes().to_vec()].concat()),
            _ => ("claim", id),
        };
        let before = stored(&s, &f.escrow);
        deal(f, &mut s, &mut r, m, n, who, f.escrow, method, input, amount, height);
        let after = stored(&s, &f.escrow);
        let me = f.keys[who].address();
        let mut worth = [0u64; 2];
        for (_, v) in after.iter().filter(|(k, _)| k.starts_with(b"d:")) {
            worth[(v[..32] != [0; 32]) as usize] += number(&v[160..168]);
        }
        assert_eq!([s.acct(&f.escrow).balance, held(f, &s, &f.escrow)], worth, "holds something else than its deals");
        for (k, v) in before.iter().filter(|(k, _)| k.starts_with(b"d:")) {
            // a deal changes only by the people in it
            assert!(after.get(k) == Some(v) || v[32..128].chunks(32).any(|a| a == me), "a stranger was served");
        }
    }
}

fn collection(f: &Fixture, mut r: R) {
    let mut s = f.market.clone();
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let who = |i: u8| f.keys[3 + i as usize % 3].address();
        let (a, b, id) = (who(p >> 2), who(p >> 4), (n as u64 % 16).to_le_bytes());
        let (method, input) = match m & 0x7f {
            0..30 => ("mint", [&a[..], &[n; 32], &b"xxxxxxxxxxxxxxx"[..n as usize % 16]].concat()),
            30..60 => ("transfer", [&a[..], &id].concat()),
            60..85 => ("approve", [&a[..], &id].concat()),
            85..115 => ("transfer_from", [&a[..], &b, &id].concat()),
            115..126 => ("burn", id.to_vec()),
            _ => ("set_owner", a.to_vec()),
        };
        deal(f, &mut s, &mut r, m, n, 3 + p as usize % 3, f.collection, method, input, 0, 2);
        let st = stored(&s, &f.collection);
        let one = |k: Vec<u8>| st.get(&k).map(|v| v.to_vec());
        let mut items = 0;
        for (k, v) in st.iter().filter(|(k, _)| k.starts_with(b"i:")) {
            let place = [b"l:", &v[..32], &number(&v[32..]).to_be_bytes()].concat();
            assert_eq!(number(&one(place).unwrap()).to_be_bytes(), k[2..], "an item is not where it says");
            assert!(one([b"c:", &k[2..]].concat()).is_some());
            items += 1;
        }
        let sum = |p: &[u8]| st.iter().filter(|(k, _)| k.starts_with(p)).count() as u64;
        let counts: u64 = st.iter().filter(|(k, _)| k.starts_with(b"n:")).map(|(_, v)| number(&v)).sum();
        assert_eq!([sum(b"l:"), sum(b"c:"), counts], [items; 3], "lists and items differ");
        assert_eq!(number(&view(&s, &f.collection, "total_supply", vec![])), items);
        assert!(number(&view(&s, &f.collection, "made", vec![])) <= 12);
        assert_eq!(s.acct(&f.collection).balance, 0, "coins are lost in it");
    }
}

fn exchange(f: &Fixture, mut r: R) {
    let mut s = f.market.clone();
    let pool = |s: &State| {
        let v = view(s, &f.exchange, "pool", vec![]);
        [64, 72, 80].map(|i| number(&v[i..i + 8]) as u128)
    };
    while let (Some(m), Some(p), Some(n)) = (r.u8(), r.u8(), r.u8()) {
        let size = |n: u8| (n as u64 & 31) << (n >> 5); // up to 3,968
        let nums = |n: &[u64]| n.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let user = 3 + p as usize % 3;
        let me = f.keys[user].address();
        let least = if p & 0x40 == 0 { 0 } else { p as u64 };
        let until = if p & 0x20 == 0 { u64::MAX } else { p as u64 & 3 };
        let (method, input, amount) = match m & 0x7f {
            0..35 => ("add", nums(&[size(n), size(p.wrapping_mul(m)), least, until]), size(n)),
            35..60 => {
                let mine = number(&view(&s, &f.exchange, "balance_of", me.to_vec()));
                let x = if n > 200 { mine } else { mine / 200 * n as u64 };
                ("take_out", nums(&[x, least, 0, until]), 0)
            }
            60..95 => ("swap", nums(&[0, size(n), least, until]), size(n)),
            95..124 => ("swap", nums(&[1, size(n) * 3, least, until]), 0),
            _ => ("transfer", [&f.keys[3 + n as usize % 3].address()[..], &nums(&[n as u64])].concat(), 0),
        };
        let was = pool(&s);
        deal(f, &mut s, &mut r, m, n, user, f.exchange, method, input, amount, 2);
        let is = pool(&s);
        assert_eq!([s.acct(&f.exchange).balance, held(f, &s, &f.exchange)].map(u128::from), [is[0], is[1]], "holds something else than the pool");
        if method == "swap" {
            assert!(is[2] == was[2] && is[0] * is[1] >= was[0] * was[1], "a trade took from the pool");
        }
        for i in 0..2 {
            assert!(is[i] * was[2] >= was[i] * is[2] || method == "swap", "a share is worth less than before");
        }
        assert!(is[2] >= 1_000 && is[0] > 0 && is[1] > 0);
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
                let now = stored(&s, &f.standard);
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
        let st = stored(&s, &f.standard);
        let num = |v: &[u8]| u64::from_le_bytes(v.try_into().unwrap()) as u128;
        let sum: u128 = st.iter().filter(|(k, _)| k.starts_with(b"b:")).map(|(_, v)| num(v)).sum();
        let supply = st.get(&b"supply".to_vec()).map_or(0, |v| num(&v));
        assert_eq!(sum, supply, "balances do not add up to the supply");
    }
}

fuzz_target!(|data: &[u8]| {
    PROTOCOL.store(3 + (data.len() & 1) as u32, Relaxed);
    let f = fixture();
    let mut s = f.state.clone();
    let mut r = R(data);
    let Some(mode) = r.u8() else { return };
    match mode {
        200..206 => return escrow(f, r),
        206..212 => return collection(f, r),
        212..220 => return exchange(f, r),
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
