//! Protocols 3 and 5: smart contracts. The numbers here are those of protocol 3; where protocol 5 has others they are in `rules`.
//!
//! A contract is a WebAssembly module run by the wasmi interpreter. Everything that decides the
//! outcome of a contract transaction is a consensus rule, so:
//!   - wasmi is pinned to one exact version (Cargo.toml `=2.0.6`): its fuel costs are our gas costs;
//!   - fuel is metered with eager compilation (lazy compilation would charge translation fuel to
//!     whichever call happens to run a function first, so cost would depend on history);
//!   - floating point, SIMD, threads, 64-bit memory, multiple memories, tail calls and `start`
//!     functions are refused when the module is compiled (floats can give different NaN bits on
//!     different CPUs);
//!   - memory is capped at MAX_MEMORY_BYTES and call depth at MAX_RECURSION_DEPTH;
//!   - errors recorded in receipts are our own short names, never free-form engine messages.
//!
//! A contract only sees its own storage and its own balance. It can call another contract (`call`):
//! the callee runs with the caller as its `caller`, with gas the caller forwards, and either
//! succeeds or is undone on its own (the caller is told and decides). A contract that is already on
//! the call stack cannot be called again (no re-entrancy), and at most MAX_CALL_DEPTH contracts can
//! be on the stack. A failed transaction keeps the fee (gas is paid) and undoes everything else:
//! storage writes, coin transfers, events, and the coins sent with it.

use crate::crypto::{Address, Hash, sha3};
use crate::rules::Rules;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use wasmi::{
    Caller, CompilationMode, Config, EnforcedLimits, Engine, Error, Extern, Linker, Memory, Module,
    OperatorCost, Store, StoreLimits, StoreLimitsBuilder, TrapCode,
};

/// Largest contract code (bytes of WebAssembly).
pub const MAX_CODE_BYTES: usize = 64 * 1024;
/// Largest input to a deploy or a call.
pub const MAX_INPUT_BYTES: usize = 16 * 1024;
/// Longest method name.
pub const MAX_METHOD_BYTES: usize = 64;
/// Most gas one transaction may buy.
pub const MAX_TX_GAS: u64 = 20_000_000;
/// Most gas all contract transactions of one block may buy together (counted from their gas
/// limits, so it is known before anything runs). Measured worst case (`gas_benchmark`): about
/// 1.5 ns per gas on a 2-core cloud machine, so a full block costs each validator about 0.15 s.
pub const MAX_BLOCK_GAS: u64 = 100_000_000;
/// Most bytes of contract code and input in one block (keeps blocks far below the 16 MiB P2P frame).
pub const MAX_BLOCK_CONTRACT_BYTES: usize = 1 << 20;
/// Gas price: a transaction's fee must be at least ceil(gas / GAS_PER_COIN) coins. The whole fee
/// goes to the block proposer whether the contract succeeds or not; unused gas is not refunded.
pub const GAS_PER_COIN: u64 = 1_000_000;
/// Gas a call costs before any contract code runs, plus GAS_CALL_CODE_BYTE per byte of the
/// contract's code. The per-byte part pays for compiling the module when it is not in a node's cache
/// (measured: about 1.3 ms for 56 KB of code); it is charged on every call so the cost does not
/// depend on what a node happens to have cached.
pub const GAS_CALL_BASE: u64 = 20_000;
pub const GAS_CALL_CODE_BYTE: u64 = 16;
/// Instruction costs that differ from wasmi's default of 1 per instruction: calls are slower than
/// other instructions (measured about 2x for `call`, 3x for `call_indirect`, before these costs).
pub const FUEL_CALL: u8 = 3;
pub const FUEL_CALL_INDIRECT: u8 = 6;
/// Gas a deploy costs before any contract code runs, plus GAS_DEPLOY_BYTE per byte of code.
pub const GAS_DEPLOY_BASE: u64 = 100_000;
pub const GAS_DEPLOY_BYTE: u64 = 100;
/// Every host function call.
pub const GAS_HOST_CALL: u64 = 100;
/// Every byte copied between the contract and the host.
pub const GAS_BYTE: u64 = 1;
pub const GAS_STORAGE_READ: u64 = 2_000;
/// A storage write, plus GAS_STORAGE_BYTE per byte of key and value.
pub const GAS_STORAGE_WRITE: u64 = 20_000;
pub const GAS_STORAGE_BYTE: u64 = 100;
pub const GAS_EVENT: u64 = 5_000;
pub const GAS_EVENT_BYTE: u64 = 10;
pub const GAS_TRANSFER: u64 = 20_000;
pub const GAS_SHA3: u64 = 1_000;
pub const GAS_SHA3_BYTE: u64 = 3;
/// Gas given to a read-only (view) call made through a node's API.
pub const VIEW_GAS: u64 = 5_000_000;
/// Bytes that count for an entry's deposit besides those of its key and value.
pub const DEPOSIT_ENTRY_BYTES: u64 = 64;
/// Gas given to a trial of a call that changes something (`ViewSnapshot::trial`).
pub const TRIAL_GAS: u64 = 10_000_000;

pub const MAX_KEY_BYTES: usize = 128;
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_RETURN_BYTES: usize = 16 * 1024;
/// Events per transaction (all contracts it runs together).
pub const MAX_EVENTS: usize = 32;
pub const MAX_TOPIC_BYTES: usize = 64;
pub const MAX_EVENT_DATA_BYTES: usize = 1024;
/// Coin payouts per transaction (all contracts it runs together).
pub const MAX_TRANSFERS: usize = 64;
/// Contracts on the call stack at once (the transaction's own contract is depth 1).
pub const MAX_CALL_DEPTH: usize = 8;
/// Gas a contract pays to call another, on top of the callee's own upfront cost.
pub const GAS_CALL_CONTRACT: u64 = 5_000;
pub const MAX_ABORT_BYTES: usize = 256;
/// Linear memory a contract may have (16 pages of 64 KiB).
pub const MAX_MEMORY_BYTES: usize = 1 << 20;
pub const MAX_RECURSION_DEPTH: usize = 256;

pub use crate::storage::{Storage, StorageMap};

/// Smallest fee that buys `gas` under protocol 3 (`Rules::gas_fee` for any protocol).
pub fn gas_fee(gas: u64) -> u64 {
    gas.div_ceil(GAS_PER_COIN)
}

/// Address of the contract `deployer` creates with its transaction number `nonce`. The prefix keeps
/// it apart from account addresses (SHA3 of scheme byte 1 and a public key), so no key can control
/// a contract's address.
pub fn contract_address(deployer: &Address, nonce: u64) -> Address {
    let mut m = b"qchain/contract/v1".to_vec();
    m.extend_from_slice(deployer);
    m.extend_from_slice(&nonce.to_le_bytes());
    sha3(&m)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Event {
    /// The contract that emitted it (a call can run several contracts).
    pub contract: Address,
    pub topic: Vec<u8>,
    pub data: Vec<u8>,
}

/// Result of a contract transaction. Part of the state root (protocol 3), so it is the same on
/// every node.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Receipt {
    pub tx: Hash,
    pub ok: bool,
    pub gas_used: u64,
    /// Bytes the contract returned with `set_return` (empty on failure).
    pub ret: Vec<u8>,
    pub events: Vec<Event>,
    /// Why it failed (empty on success).
    pub error: String,
    /// The new contract's address (successful deploys only).
    pub contract: Option<Address>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ContractInfo {
    /// SHA3-256 of the code.
    pub code_hash: Hash,
    pub deployer: Address,
    /// Height of the block that deployed it.
    pub height: u64,
    /// Who may replace its code (`Upgrade`); None = nobody, ever.
    pub admin: Option<Address>,
    /// Height of the block that last replaced its code (0 = never).
    pub upgraded_at: u64,
}

/// Can a transaction or another contract call this method? `init` runs only at deploy and
/// `migrate` only at upgrade.
pub fn callable(method: &str) -> bool {
    !method.is_empty() && method != "init" && method != "migrate"
}

impl crate::smt::Leaf for ContractInfo {
    fn leaf_bytes(&self) -> Vec<u8> {
        crate::codec::to_vec(self).unwrap()
    }
}
impl crate::smt::Leaf for Arc<Vec<u8>> {
    /// Code is committed by its key, which is its hash.
    fn leaf_bytes(&self) -> Vec<u8> {
        vec![]
    }
}

pub type Contracts = crate::smt::TMap<Address, ContractInfo, 7>;
pub use crate::code::Code;

/// Where and by which rules a contract runs.
#[derive(Clone, Copy)]
pub struct At {
    pub height: u64,
    /// The block's time in seconds (0 where the state does not know it: protocol 3).
    pub time: u64,
    pub rules: &'static Rules,
}
impl At {
    pub fn new(s: &crate::chain::State, height: u64) -> At {
        At {
            height,
            time: s.v5.time / 1000,
            rules: s.rules(),
        }
    }
}

/// Everything the contracts of one transaction can reach. The chain moves these maps out of its
/// state while the transaction runs and back afterwards, and applies the coin movements.
pub struct World {
    pub accounts: crate::chain::Accounts,
    pub contracts: Contracts,
    pub code: Code,
    pub storage: StorageMap,
    pub at: At,
    /// who signed the transaction, and leaves the deposits for what it stores
    pub sender: Address,
    pub read_only: bool,
    /// coin movements so far, in order (so they can be undone to a checkpoint)
    ledger: Vec<(Address, i128)>,
    /// net movement per address
    totals: BTreeMap<Address, i128>,
    events: Vec<Event>,
    /// storage writes of finished calls: (contract, key, value before)
    undo: Vec<(Address, Vec<u8>, Option<Vec<u8>>)>,
    stack: Vec<Address>,
    payouts: usize,
}

#[derive(Clone, Copy)]
struct Checkpoint {
    ledger: usize,
    events: usize,
    undo: usize,
    payouts: usize,
}

impl World {
    pub fn new(
        accounts: crate::chain::Accounts,
        contracts: Contracts,
        code: Code,
        storage: StorageMap,
        at: At,
        sender: Address,
        read_only: bool,
    ) -> Box<World> {
        Box::new(World {
            accounts,
            contracts,
            code,
            storage,
            at,
            sender,
            read_only,
            ledger: vec![],
            totals: BTreeMap::new(),
            events: vec![],
            undo: vec![],
            stack: vec![],
            payouts: 0,
        })
    }
    /// An address's coins as this transaction has left them so far.
    pub fn balance(&self, a: &Address) -> u64 {
        let base = self.accounts.get(a).map(|x| x.balance).unwrap_or(0) as i128;
        (base + self.totals.get(a).copied().unwrap_or(0)).max(0) as u64
    }
    fn mv(&mut self, a: Address, d: i128) {
        self.ledger.push((a, d));
        *self.totals.entry(a).or_default() += d;
    }
    /// Coins that contracts sent, in order: (from, to, amount). The coins a caller sends with the transaction are not in it (they are in the
    /// transaction). Every movement is written down as a pair, first who pays.
    pub fn sent(&self) -> Vec<(Address, Address, u64)> {
        let pairs = self.ledger.windows(2).filter(|w| w[0].1 < 0);
        pairs
            .filter(|w| w[0].0 != w[1].0)
            .map(|w| (w[0].0, w[1].0, w[1].1 as u64))
            .collect()
    }
    /// Net coin movement per address (to apply when the transaction succeeds).
    pub fn deltas(&self) -> &BTreeMap<Address, i128> {
        &self.totals
    }
    /// Protocol 5: what the entries that this transaction wrote or removed change in deposits. Whom it gives how much back (or, below zero, takes from),
    /// and by how much all deposits together grow.
    pub fn deposits(&self) -> (BTreeMap<Address, i128>, i128) {
        let (mut net, mut held) = (BTreeMap::<Address, i128>::new(), 0);
        let each = self.at.rules.deposit_per_byte;
        let mut seen = BTreeSet::new();
        for (c, k, before) in self.undo.iter().filter(|_| each > 0) {
            // the first time an entry is noted it is as it was before the transaction
            if !seen.insert((c, k)) {
                continue;
            }
            let now = self.storage.get(c).and_then(|s| s.get(k));
            for (v, sign) in [(before, 1), (&now, -1)] {
                let Some(v) = v else { continue };
                let (payer, value) = kept(self.at.rules, v);
                let coins = deposit(self.at.rules, k.len(), value.len()) as i128;
                *net.entry(payer.expect("each > 0")).or_default() += sign * coins;
                held -= sign * coins;
            }
        }
        net.retain(|_, d| *d != 0);
        (net, held)
    }
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }
    /// Every storage key the transaction wrote, by contract (for callers that track changes).
    pub fn written(&self) -> Vec<(Address, Vec<u8>)> {
        self.undo.iter().map(|(c, k, _)| (*c, k.clone())).collect()
    }
    fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            ledger: self.ledger.len(),
            events: self.events.len(),
            undo: self.undo.len(),
            payouts: self.payouts,
        }
    }
    fn rollback(&mut self, cp: Checkpoint) {
        for (a, d) in self.ledger.drain(cp.ledger..).collect::<Vec<_>>() {
            *self.totals.get_mut(&a).unwrap() -= d;
        }
        self.totals.retain(|_, d| *d != 0);
        self.events.truncate(cp.events);
        self.payouts = cp.payouts;
        let undo: Vec<_> = self.undo.drain(cp.undo..).collect();
        for (c, k, old) in undo.into_iter().rev() {
            let mut st = self.storage.take(&c);
            let m = Arc::make_mut(&mut st);
            match old {
                Some(v) => m.insert(k.clone(), v),
                None => m.remove(&k),
            };
            self.storage.put_back(c, st, [&k]);
        }
    }
    /// The maps, to move back into the state.
    pub fn into_parts(self) -> (crate::chain::Accounts, Contracts, Code, StorageMap) {
        (self.accounts, self.contracts, self.code, self.storage)
    }
    /// Undo the whole transaction (for a failure found after the contracts ran).
    pub fn rollback_all(&mut self) {
        self.rollback(Checkpoint {
            ledger: 0,
            events: 0,
            undo: 0,
            payouts: 0,
        });
    }
}

pub enum Entry<'a> {
    /// Deploy: run the export `init` if the module has one.
    Init,
    /// Upgrade: run the new code's export `migrate` if it has one.
    Migrate,
    /// Call: run this export; it must exist and take and return nothing.
    Method(&'a str),
}

/// Result of running one contract call (with everything it called).
pub struct Frame {
    pub ok: bool,
    pub gas_used: u64,
    pub ret: Vec<u8>,
    pub error: String,
}

struct Host {
    /// Taken out while a nested call runs, then put back.
    world: Option<Box<World>>,
    at: At,
    me: Address,
    caller: Address,
    value: u64,
    input: Vec<u8>,
    /// this contract's storage, taken out of the world while it runs
    storage: Arc<Storage>,
    undo: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    written: BTreeSet<Vec<u8>>,
    ret: Vec<u8>,
    /// return value of the last contract this one called; if that failed, why (protocol 5)
    last_return: Vec<u8>,
    /// Why a host function stopped the call (our own message, recorded in the receipt).
    fault: Option<String>,
    limits: StoreLimits,
}

impl Host {
    fn world(&mut self) -> &mut World {
        self.world
            .as_mut()
            .expect("world is present outside nested calls")
    }
}

/// What is kept for each set of instruction costs, protocol 3 and before in the first, from 4 on in the second.
fn which<T>(r: &Rules, x: &'static [T; 2]) -> &'static T {
    &x[(r.fuel_call != FUEL_CALL) as usize]
}

fn engine(r: &Rules) -> &'static Engine {
    static E: [OnceLock<Engine>; 2] = [const { OnceLock::new() }; 2];
    which(r, &E).get_or_init(|| {
        let mut c = Config::default();
        let ops = OperatorCost {
            call: r.fuel_call,
            call_indirect: r.fuel_call_indirect,
            ..Default::default()
        };
        c.consume_fuel(true)
            .operator_cost(ops)
            .compilation_mode(CompilationMode::Eager)
            .floats(false)
            .allow_start_fn(false)
            .wasm_multi_memory(false)
            .wasm_tail_call(false)
            .wasm_custom_page_sizes(false)
            .wasm_wide_arithmetic(false)
            .ignore_custom_sections(true)
            .set_max_recursion_depth(MAX_RECURSION_DEPTH)
            .enforced_limits(EnforcedLimits::strict());
        Engine::new(&c)
    })
}

/// Compiled modules by code hash. Only a cache: what a module does never depends on it.
fn module(r: &Rules, code_hash: &Hash, code: &[u8]) -> Option<Module> {
    static CACHE: [OnceLock<Mutex<HashMap<Hash, Module>>>; 2] = [const { OnceLock::new() }; 2];
    let cache = which(r, &CACHE).get_or_init(Default::default);
    if let Some(m) = cache.lock().unwrap().get(code_hash) {
        return Some(m.clone());
    }
    let m = Module::new(engine(r), code).ok()?;
    let mut c = cache.lock().unwrap();
    if c.len() >= 256 {
        c.clear();
    }
    c.insert(*code_hash, m.clone());
    Some(m)
}

/// Does this code compile under the contract rules? (Deploys of code that does not still pay.) The same in every protocol: they
/// differ in what instructions cost, not in which are allowed.
pub fn validate_code(code: &[u8]) -> bool {
    code.len() <= MAX_CODE_BYTES && module(crate::rules::rules(3), &sha3(code), code).is_some()
}

fn fault(c: &mut Caller<'_, Host>, msg: &str) -> Error {
    c.data_mut().fault = Some(msg.to_string());
    Error::new(msg.to_string())
}

fn charge(c: &mut Caller<'_, Host>, gas: u64) -> Result<(), Error> {
    let left = c.get_fuel()?;
    if left < gas {
        c.set_fuel(0)?;
        return Err(TrapCode::OutOfFuel.into());
    }
    c.set_fuel(left - gas)
}

fn memory(c: &mut Caller<'_, Host>) -> Result<Memory, Error> {
    match c.get_export("memory") {
        Some(Extern::Memory(m)) => Ok(m),
        _ => Err(fault(c, "contract exports no memory")),
    }
}

fn read(c: &mut Caller<'_, Host>, ptr: i32, len: i32, max: usize) -> Result<Vec<u8>, Error> {
    let (ptr, len) = (ptr as u32 as usize, len as u32 as usize);
    if len > max {
        return Err(fault(c, "argument too long"));
    }
    charge(c, len as u64 * GAS_BYTE)?;
    let m = memory(c)?;
    let out = m
        .data(&*c)
        .get(ptr..ptr.saturating_add(len))
        .map(|s| s.to_vec());
    out.ok_or_else(|| fault(c, "memory access out of bounds"))
}

fn write(c: &mut Caller<'_, Host>, ptr: i32, bytes: &[u8]) -> Result<(), Error> {
    charge(c, bytes.len() as u64 * GAS_BYTE)?;
    put(c, ptr, bytes)
}

/// `write` for bytes that are paid for already.
fn put(c: &mut Caller<'_, Host>, ptr: i32, bytes: &[u8]) -> Result<(), Error> {
    let m = memory(c)?;
    let ptr = ptr as u32 as usize;
    match m
        .data_mut(&mut *c)
        .get_mut(ptr..ptr.saturating_add(bytes.len()))
    {
        Some(dst) => {
            dst.copy_from_slice(bytes);
            Ok(())
        }
        None => Err(fault(c, "memory access out of bounds")),
    }
}

fn mutating(c: &mut Caller<'_, Host>) -> Result<(), Error> {
    if c.data_mut().world().read_only {
        return Err(fault(c, "state change in a read-only call"));
    }
    Ok(())
}

/// What a stored entry says: whose deposit is kept for it (from protocol 5 on the first 32 bytes), and the contract's value.
pub fn kept<'a>(r: &Rules, stored: &'a [u8]) -> (Option<Address>, &'a [u8]) {
    if r.deposit_per_byte == 0 {
        return (None, stored);
    }
    let (payer, value) = stored.split_at(32);
    (Some(payer.try_into().unwrap()), value)
}

/// Units kept while an entry is stored. Besides key and value it takes room for the payer and in the tree.
pub fn deposit(r: &Rules, key: usize, value: usize) -> u64 {
    (DEPOSIT_ENTRY_BYTES + key as u64 + value as u64) * r.deposit_per_byte
}

fn store_value(c: &mut Caller<'_, Host>, key: Vec<u8>, val: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let h = c.data_mut();
    let sender = h.world().sender;
    let r = h.at.rules;
    let s = Arc::make_mut(&mut h.storage);
    let val = val.map(|v| {
        if r.deposit_per_byte == 0 {
            return v;
        }
        // another value of the same size leaves the deposit as it is; else the old one goes back and the sender leaves the new one
        let payer = match s.get(&key) {
            Some(old) if old.len() == v.len() + 32 => old[..32].try_into().unwrap(),
            _ => sender,
        };
        [&payer[..], &v].concat()
    });
    let old = match val {
        Some(v) => s.insert(key.clone(), v),
        None => s.remove(&key),
    };
    if h.written.insert(key.clone()) {
        h.undo.push((key, old.clone()));
    }
    old
}

/// Status codes of the host function `call`.
pub const CALL_OK: i32 = 0;
pub const CALL_FAILED: i32 = 1;
pub const CALL_NO_COINS: i32 = 2;
pub const CALL_REENTRANT: i32 = 3;
pub const CALL_TOO_DEEP: i32 = 4;
pub const CALL_NO_CONTRACT: i32 = 5;

/// The host functions a contract may import (all from module "env"). Pointers and lengths are
/// i32 read as unsigned; amounts, heights and gas are i64 read as unsigned.
fn linker(r: &'static Rules) -> &'static Linker<Host> {
    static L: [OnceLock<Linker<Host>>; 2] = [const { OnceLock::new() }; 2];
    which(r, &L).get_or_init(|| {
        let mut l = Linker::<Host>::new(engine(r));
        if r.knows_time {
            l.func_wrap(
                "env",
                "time",
                |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                    charge(&mut c, GAS_HOST_CALL)?;
                    Ok(c.data().at.time as i64)
                },
            )
            .unwrap();
        }
        l.func_wrap(
            "env",
            "input_len",
            |mut c: Caller<'_, Host>| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().input.len() as i32)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "input_read",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let input = c.data().input.clone();
                write(&mut c, ptr, &input)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "caller",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let a = c.data().caller;
                write(&mut c, ptr, &a)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "self_address",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let a = c.data().me;
                write(&mut c, ptr, &a)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "value",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().value as i64)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "balance",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let h = c.data_mut();
                let me = h.me;
                Ok(h.world().balance(&me) as i64)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "height",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().at.height as i64)
            },
        )
        .unwrap();
        // Returns the value's length, or -1 if the key is not set. Copies at most `cap` bytes.
        l.func_wrap(
            "env",
            "storage_read",
            |mut c: Caller<'_, Host>, kp: i32, kl: i32, vp: i32, cap: i32| -> Result<i32, Error> {
                let r = c.data().at.rules;
                charge(&mut c, GAS_HOST_CALL + r.gas_storage_read)?;
                let key = read(&mut c, kp, kl, MAX_KEY_BYTES)?;
                let Some(v) = c.data().storage.get(&key) else {
                    return Ok(-1);
                };
                let v = kept(r, &v).1;
                let n = v.len().min(cap as u32 as usize);
                match r.gas_storage_read_byte {
                    // the node had to read and hash all of it, whatever the contract wants to see
                    Some(each) => {
                        charge(&mut c, v.len() as u64 * each)?;
                        put(&mut c, vp, &v[..n])?;
                    }
                    None => write(&mut c, vp, &v[..n])?,
                }
                Ok(v.len() as i32)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "storage_write",
            |mut c: Caller<'_, Host>, kp: i32, kl: i32, vp: i32, vl: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                mutating(&mut c)?;
                let key = read(&mut c, kp, kl, MAX_KEY_BYTES)?;
                let val = read(&mut c, vp, vl, MAX_VALUE_BYTES)?;
                charge(
                    &mut c,
                    GAS_STORAGE_WRITE + (key.len() + val.len()) as u64 * GAS_STORAGE_BYTE,
                )?;
                store_value(&mut c, key, Some(val));
                Ok(())
            },
        )
        .unwrap();
        // Returns 1 if the key was set, 0 if not.
        l.func_wrap(
            "env",
            "storage_remove",
            |mut c: Caller<'_, Host>, kp: i32, kl: i32| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_STORAGE_WRITE)?;
                mutating(&mut c)?;
                let key = read(&mut c, kp, kl, MAX_KEY_BYTES)?;
                Ok(store_value(&mut c, key, None).is_some() as i32)
            },
        )
        .unwrap();
        // Pay `amount` of the contract's own coins to `to`. Returns 0 on success, 1 if the
        // contract does not have that many coins (nothing is paid).
        l.func_wrap(
            "env",
            "transfer",
            |mut c: Caller<'_, Host>, tp: i32, amount: i64| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_TRANSFER)?;
                mutating(&mut c)?;
                let to: Address = read(&mut c, tp, 32, 32)?
                    .try_into()
                    .map_err(|_| fault(&mut c, "memory access out of bounds"))?;
                let amount = amount as u64;
                if amount == 0 {
                    return Err(fault(&mut c, "transfer of zero coins"));
                }
                if c.data_mut().world().payouts >= MAX_TRANSFERS {
                    return Err(fault(&mut c, "too many transfers"));
                }
                let h = c.data_mut();
                let me = h.me;
                let w = h.world();
                if w.balance(&me) < amount {
                    return Ok(1);
                }
                w.payouts += 1;
                w.mv(me, -(amount as i128));
                w.mv(to, amount as i128);
                Ok(0)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "emit",
            |mut c: Caller<'_, Host>, tp: i32, tl: i32, dp: i32, dl: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_EVENT)?;
                mutating(&mut c)?;
                if c.data_mut().world().events.len() >= MAX_EVENTS {
                    return Err(fault(&mut c, "too many events"));
                }
                let topic = read(&mut c, tp, tl, MAX_TOPIC_BYTES)?;
                let data = read(&mut c, dp, dl, MAX_EVENT_DATA_BYTES)?;
                charge(&mut c, (topic.len() + data.len()) as u64 * GAS_EVENT_BYTE)?;
                let h = c.data_mut();
                let contract = h.me;
                h.world().events.push(Event {
                    contract,
                    topic,
                    data,
                });
                Ok(())
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "set_return",
            |mut c: Caller<'_, Host>, p: i32, n: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let r = read(&mut c, p, n, MAX_RETURN_BYTES)?;
                c.data_mut().ret = r;
                Ok(())
            },
        )
        .unwrap();
        // Stop with an error message (UTF-8, cut to MAX_ABORT_BYTES). Everything is undone.
        l.func_wrap(
            "env",
            "abort",
            |mut c: Caller<'_, Host>, p: i32, n: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let n = (n as u32).min(MAX_ABORT_BYTES as u32) as i32;
                let msg = read(&mut c, p, n, MAX_ABORT_BYTES)?;
                let text: String = String::from_utf8_lossy(&msg)
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                Err(fault(&mut c, &format!("abort: {text}")))
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "sha3",
            |mut c: Caller<'_, Host>, p: i32, n: i32, out: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_SHA3)?;
                let data = read(&mut c, p, n, MAX_VALUE_BYTES)?;
                charge(&mut c, data.len() as u64 * GAS_SHA3_BYTE)?;
                write(&mut c, out, &sha3(&data))
            },
        )
        .unwrap();
        // Call `method` of the contract at `to` with `input`, sending it `amount` of this
        // contract's coins and at most `gas` gas (0 = all that is left). Returns a CALL_* status;
        // the callee's return value is then available through return_len / return_read. A failed
        // callee is undone on its own; this contract keeps running.
        l.func_wrap(
            "env",
            "call",
            |mut c: Caller<'_, Host>,
             tp: i32,
             mp: i32,
             ml: i32,
             ip: i32,
             il: i32,
             amount: i64,
             gas: i64|
             -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_CALL_CONTRACT)?;
                let to: Address = read(&mut c, tp, 32, 32)?
                    .try_into()
                    .map_err(|_| fault(&mut c, "memory access out of bounds"))?;
                let method = read(&mut c, mp, ml, MAX_METHOD_BYTES)?;
                let input = read(&mut c, ip, il, MAX_INPUT_BYTES)?;
                let amount = amount as u64;
                if amount > 0 {
                    mutating(&mut c)?;
                }
                let Ok(method) = String::from_utf8(method) else {
                    return Err(fault(&mut c, "method name is not UTF-8"));
                };
                c.data_mut().last_return.clear();
                let me = c.data().me;
                let status = {
                    let w = c.data_mut().world();
                    if w.stack.contains(&to) {
                        Some(CALL_REENTRANT)
                    } else if w.stack.len() >= MAX_CALL_DEPTH {
                        Some(CALL_TOO_DEEP)
                    } else if !w.contracts.contains_key(&to) {
                        Some(CALL_NO_CONTRACT)
                    } else if w.balance(&me) < amount {
                        Some(CALL_NO_COINS)
                    } else {
                        None
                    }
                };
                if let Some(s) = status {
                    return Ok(s);
                }
                let left = c.get_fuel()?;
                let give = if gas <= 0 || gas as u64 > left {
                    left
                } else {
                    gas as u64
                };
                let world = c.data_mut().world.take().unwrap();
                let entry = if callable(&method) {
                    Some(method.as_str())
                } else {
                    None // never runs `init` or `migrate`; fails like a missing method
                };
                let (world, f) = run(world, to, me, amount, Some(me), input, give, entry);
                c.data_mut().world = Some(world);
                c.set_fuel(left - f.gas_used.min(left))?;
                if f.ok {
                    c.data_mut().last_return = f.ret;
                    Ok(CALL_OK)
                } else {
                    if c.data().at.rules.tells_why {
                        let n = f.error.floor_char_boundary(MAX_ABORT_BYTES);
                        c.data_mut().last_return = f.error.as_bytes()[..n].to_vec();
                    }
                    Ok(CALL_FAILED)
                }
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "return_len",
            |mut c: Caller<'_, Host>| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().last_return.len() as i32)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "return_read",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let r = c.data().last_return.clone();
                write(&mut c, ptr, &r)
            },
        )
        .unwrap();
        l
    })
}

/// Name recorded in a receipt for an engine trap (our own words, fixed for this protocol).
fn trap_name(e: &Error) -> String {
    match e.as_trap_code() {
        Some(TrapCode::OutOfFuel) => "out of gas".into(),
        Some(TrapCode::UnreachableCodeReached) => "trap: unreachable".into(),
        Some(TrapCode::MemoryOutOfBounds) => "trap: memory out of bounds".into(),
        Some(TrapCode::TableOutOfBounds) => "trap: table out of bounds".into(),
        Some(TrapCode::IndirectCallToNull) => "trap: call to null".into(),
        Some(TrapCode::IntegerDivisionByZero) => "trap: division by zero".into(),
        Some(TrapCode::IntegerOverflow) => "trap: integer overflow".into(),
        Some(TrapCode::BadConversionToInteger) => "trap: bad conversion".into(),
        Some(TrapCode::StackOverflow) => "trap: call stack exhausted".into(),
        Some(TrapCode::BadSignature) => "trap: indirect call type mismatch".into(),
        Some(TrapCode::GrowthOperationLimited) => "trap: growth limited".into(),
        Some(_) => "trap: other".into(),
        None => "host error".into(),
    }
}

/// Gas a call to `code` costs before it runs.
pub fn call_upfront(r: &Rules, code: &[u8]) -> u64 {
    GAS_CALL_BASE + code.len() as u64 * r.gas_call_code_byte
}

/// Run contract `me`: `entry` None = a method that cannot be run (fails as "no such method"); for a
/// deploy pass `deploy_upfront` through `run_entry`. `value` coins go to `me`: taken from `from`
/// (a contract) or, when `from` is None, already taken from the transaction's sender. Upfront gas
/// is `call_upfront(code)`. On failure everything this call did, including what it called, is
/// undone; the world comes back either way.
#[allow(clippy::too_many_arguments)]
pub fn run(
    world: Box<World>,
    me: Address,
    caller: Address,
    value: u64,
    from: Option<Address>,
    input: Vec<u8>,
    gas: u64,
    entry: Option<&str>,
) -> (Box<World>, Frame) {
    let upfront = world
        .contracts
        .get(&me)
        .and_then(|c| world.code.get(&c.code_hash))
        .map(|c| call_upfront(world.at.rules, &c))
        .unwrap_or(GAS_CALL_BASE);
    match entry {
        Some(m) => run_entry(
            world,
            me,
            caller,
            value,
            from,
            input,
            gas,
            upfront,
            Entry::Method(m),
        ),
        None => run_entry(
            world,
            me,
            caller,
            value,
            from,
            input,
            gas,
            upfront,
            Entry::Method(""),
        ),
    }
}

/// `run` with an explicit entry and upfront gas (deploys: Entry::Init, GAS_DEPLOY_BASE + bytes).
#[allow(clippy::too_many_arguments)]
pub fn run_entry(
    mut world: Box<World>,
    me: Address,
    caller: Address,
    value: u64,
    from: Option<Address>,
    input: Vec<u8>,
    gas: u64,
    upfront: u64,
    entry: Entry,
) -> (Box<World>, Frame) {
    let fail = |gas_used: u64, error: &str| Frame {
        ok: false,
        gas_used,
        ret: vec![],
        error: error.to_string(),
    };
    let Some(code_hash) = world.contracts.get(&me).map(|c| c.code_hash) else {
        return (
            world,
            fail(GAS_CALL_BASE.min(gas), "no contract at this address"),
        );
    };
    if gas < upfront {
        return (world, fail(gas, "out of gas"));
    }
    let code = world
        .code
        .get(&code_hash)
        .expect("a contract's code is there");
    let at = world.at;
    let Some(module) = module(at.rules, &code_hash, &code) else {
        return (world, fail(upfront, "invalid code"));
    };
    let cp = world.checkpoint();
    if value > 0 {
        if let Some(f) = from {
            world.mv(f, -(value as i128));
        }
        world.mv(me, value as i128);
    }
    world.stack.push(me);
    let storage = world.storage.take(&me);
    let host = Host {
        world: Some(world),
        at,
        me,
        caller,
        value,
        input,
        storage,
        undo: vec![],
        written: BTreeSet::new(),
        ret: vec![],
        last_return: vec![],
        fault: None,
        limits: StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .tables(4)
            .table_elements(10_000)
            .instances(1)
            .trap_on_grow_failure(false)
            .build(),
    };
    let mut store = Store::new(engine(at.rules), host);
    store.limiter(|h| &mut h.limits);
    store.set_fuel(gas - upfront).expect("fuel metering is on");
    let result = (|| -> Result<(), (Option<Error>, &'static str)> {
        let inst = linker(at.rules)
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| {
                if e.as_trap_code().is_some() {
                    (Some(e), "")
                } else {
                    (None, "cannot instantiate (imports or memory)")
                }
            })?;
        let name = match entry {
            Entry::Init => "init",
            Entry::Migrate => "migrate",
            Entry::Method(m) => m,
        };
        let optional = matches!(entry, Entry::Init | Entry::Migrate);
        if name.is_empty() {
            return Err((None, "no such method"));
        }
        let f = match inst.get_typed_func::<(), ()>(&store, name) {
            Ok(f) => f,
            Err(_) if optional && inst.get_export(&store, name).is_none() => {
                return Ok(()); // no constructor / migration
            }
            Err(_) => return Err((None, "no such method")),
        };
        f.call(&mut store, ()).map_err(|e| (Some(e), ""))
    })();
    let left = store.get_fuel().unwrap_or(0);
    let mut h = store.into_data();
    let mut world = h.world.take().expect("world returned by nested calls");
    world.stack.pop();
    let used = gas - left;
    match result {
        Ok(()) => {
            let written: Vec<Vec<u8>> = h.undo.iter().map(|(k, _)| k.clone()).collect();
            world.storage.put_back(me, h.storage, &written);
            world
                .undo
                .extend(h.undo.into_iter().map(|(k, old)| (me, k, old)));
            (
                world,
                Frame {
                    ok: true,
                    gas_used: used,
                    ret: h.ret,
                    error: String::new(),
                },
            )
        }
        Err((e, why)) => {
            // own writes first (newest state), then everything the calls it made did
            let mut st = h.storage;
            if !h.undo.is_empty() {
                let m = Arc::make_mut(&mut st);
                for (k, old) in h.undo.into_iter().rev() {
                    match old {
                        Some(v) => m.insert(k, v),
                        None => m.remove(&k),
                    };
                }
            }
            world.storage.put_back(me, st, h.written.iter());
            world.rollback(cp);
            let out_of_gas = e
                .as_ref()
                .is_some_and(|e| e.as_trap_code() == Some(TrapCode::OutOfFuel));
            let error = if out_of_gas {
                "out of gas".to_string()
            } else if let Some(f) = h.fault.take() {
                f
            } else if let Some(e) = &e {
                trap_name(e)
            } else {
                why.to_string()
            };
            (world, fail(if out_of_gas { gas } else { used }, &error))
        }
    }
}
