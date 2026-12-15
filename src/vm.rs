//! Protocol 3: smart contracts.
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
//! A contract only sees its own storage and its own balance. There are no calls between contracts in
//! this version. A failed call keeps the fee (gas is paid) and undoes everything else: storage
//! writes, coin transfers, events, and the coins sent with the call.

use crate::crypto::{Address, Hash, sha3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use wasmi::{
    Caller, CompilationMode, Config, EnforcedLimits, Engine, Error, Extern, Linker, Memory, Module,
    Store, StoreLimits, StoreLimitsBuilder, TrapCode,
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
/// limits, so it is known before anything runs).
pub const MAX_BLOCK_GAS: u64 = 200_000_000;
/// Most bytes of contract code and input in one block (keeps blocks far below the 16 MiB P2P frame).
pub const MAX_BLOCK_CONTRACT_BYTES: usize = 1 << 20;
/// Gas price: a transaction's fee must be at least ceil(gas / GAS_PER_COIN) coins. The whole fee
/// goes to the block proposer whether the contract succeeds or not; unused gas is not refunded.
pub const GAS_PER_COIN: u64 = 1_000_000;
/// Gas a call costs before any contract code runs.
pub const GAS_CALL_BASE: u64 = 20_000;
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

pub const MAX_KEY_BYTES: usize = 128;
pub const MAX_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_RETURN_BYTES: usize = 16 * 1024;
pub const MAX_EVENTS: usize = 32;
pub const MAX_TOPIC_BYTES: usize = 64;
pub const MAX_EVENT_DATA_BYTES: usize = 1024;
pub const MAX_TRANSFERS: usize = 64;
pub const MAX_ABORT_BYTES: usize = 256;
/// Linear memory a contract may have (16 pages of 64 KiB).
pub const MAX_MEMORY_BYTES: usize = 1 << 20;
pub const MAX_RECURSION_DEPTH: usize = 256;

/// A contract's key-value storage.
pub type Storage = BTreeMap<Vec<u8>, Vec<u8>>;

/// Smallest fee that buys `gas`.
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
}

/// What a contract can see about the call it is running in.
pub struct Env {
    pub caller: Address,
    pub contract: Address,
    /// Coins sent with this call (already counted in `balance`).
    pub value: u64,
    /// The contract's balance when the call starts.
    pub balance: u64,
    pub height: u64,
    pub input: Vec<u8>,
    /// View call: any attempt to change state fails.
    pub read_only: bool,
}

pub enum Entry<'a> {
    /// Deploy: run the export `init` if the module has one.
    Init,
    /// Call: run this export; it must exist and take and return nothing.
    Method(&'a str),
}

pub struct Outcome {
    pub ok: bool,
    pub gas_used: u64,
    pub ret: Vec<u8>,
    pub events: Vec<Event>,
    pub error: String,
    /// Coins the contract paid out (successful calls only).
    pub transfers: Vec<(Address, u64)>,
    /// The contract's storage, with this call's writes (or without them if it failed).
    pub storage: Arc<Storage>,
    /// Undo list for the writes in `storage`: (key, value before), oldest first. Lets the caller
    /// take back a call that succeeded inside the VM but cannot be applied.
    pub undo: Vec<(Vec<u8>, Option<Vec<u8>>)>,
}

impl Outcome {
    /// Turn a success into a failure: put storage back and drop every effect.
    pub fn revert(&mut self, error: &str) {
        rollback(&mut self.storage, std::mem::take(&mut self.undo));
        self.ok = false;
        self.ret.clear();
        self.events.clear();
        self.transfers.clear();
        self.error = error.to_string();
    }
}

fn rollback(storage: &mut Arc<Storage>, undo: Vec<(Vec<u8>, Option<Vec<u8>>)>) {
    if undo.is_empty() {
        return;
    }
    let s = Arc::make_mut(storage);
    for (k, old) in undo.into_iter().rev() {
        match old {
            Some(v) => s.insert(k, v),
            None => s.remove(&k),
        };
    }
}

struct Host {
    env: Env,
    storage: Arc<Storage>,
    undo: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    written: BTreeSet<Vec<u8>>,
    spent: u64,
    transfers: Vec<(Address, u64)>,
    events: Vec<Event>,
    ret: Vec<u8>,
    /// Why a host function stopped the call (our own message, recorded in the receipt).
    fault: Option<String>,
    limits: StoreLimits,
}

fn engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| {
        let mut c = Config::default();
        c.consume_fuel(true)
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
fn module(code_hash: &Hash, code: &[u8]) -> Option<Module> {
    static CACHE: OnceLock<Mutex<HashMap<Hash, Module>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(m) = cache.lock().unwrap().get(code_hash) {
        return Some(m.clone());
    }
    let m = Module::new(engine(), code).ok()?;
    let mut c = cache.lock().unwrap();
    if c.len() >= 256 {
        c.clear();
    }
    c.insert(*code_hash, m.clone());
    Some(m)
}

/// Does this code compile under the contract rules? (Deploys of code that does not still pay.)
pub fn validate_code(code: &[u8]) -> bool {
    code.len() <= MAX_CODE_BYTES && module(&sha3(code), code).is_some()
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
    if c.data().env.read_only {
        return Err(fault(c, "state change in a read-only call"));
    }
    Ok(())
}

fn store_value(c: &mut Caller<'_, Host>, key: Vec<u8>, val: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let h = c.data_mut();
    let s = Arc::make_mut(&mut h.storage);
    let old = match val {
        Some(v) => s.insert(key.clone(), v),
        None => s.remove(&key),
    };
    if h.written.insert(key.clone()) {
        h.undo.push((key, old.clone()));
    }
    old
}

/// The host functions a contract may import (all from module "env"). Pointers and lengths are
/// i32 read as unsigned; amounts and heights are i64 read as unsigned.
fn linker() -> &'static Linker<Host> {
    static L: OnceLock<Linker<Host>> = OnceLock::new();
    L.get_or_init(|| {
        let mut l = Linker::<Host>::new(engine());
        l.func_wrap(
            "env",
            "input_len",
            |mut c: Caller<'_, Host>| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().env.input.len() as i32)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "input_read",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let input = c.data().env.input.clone();
                write(&mut c, ptr, &input)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "caller",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let a = c.data().env.caller;
                write(&mut c, ptr, &a)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "self_address",
            |mut c: Caller<'_, Host>, ptr: i32| -> Result<(), Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let a = c.data().env.contract;
                write(&mut c, ptr, &a)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "value",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().env.value as i64)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "balance",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                let h = c.data();
                Ok((h.env.balance - h.spent) as i64)
            },
        )
        .unwrap();
        l.func_wrap(
            "env",
            "height",
            |mut c: Caller<'_, Host>| -> Result<i64, Error> {
                charge(&mut c, GAS_HOST_CALL)?;
                Ok(c.data().env.height as i64)
            },
        )
        .unwrap();
        // Returns the value's length, or -1 if the key is not set. Copies at most `cap` bytes.
        l.func_wrap(
            "env",
            "storage_read",
            |mut c: Caller<'_, Host>, kp: i32, kl: i32, vp: i32, cap: i32| -> Result<i32, Error> {
                charge(&mut c, GAS_HOST_CALL + GAS_STORAGE_READ)?;
                let key = read(&mut c, kp, kl, MAX_KEY_BYTES)?;
                let Some(v) = c.data().storage.get(&key).cloned() else {
                    return Ok(-1);
                };
                let n = v.len().min(cap as u32 as usize);
                write(&mut c, vp, &v[..n])?;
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
                if c.data().transfers.len() >= MAX_TRANSFERS {
                    return Err(fault(&mut c, "too many transfers"));
                }
                let h = c.data_mut();
                if h.env.balance - h.spent < amount {
                    return Ok(1);
                }
                h.spent += amount;
                h.transfers.push((to, amount));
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
                if c.data().events.len() >= MAX_EVENTS {
                    return Err(fault(&mut c, "too many events"));
                }
                let topic = read(&mut c, tp, tl, MAX_TOPIC_BYTES)?;
                let data = read(&mut c, dp, dl, MAX_EVENT_DATA_BYTES)?;
                charge(&mut c, (topic.len() + data.len()) as u64 * GAS_EVENT_BYTE)?;
                c.data_mut().events.push(Event { topic, data });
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

/// Run a contract. `upfront` is gas charged before any code runs (base cost; deploys add their
/// code bytes); if `gas` does not cover it, nothing runs and all of `gas` is used.
pub fn execute(
    code: &[u8],
    code_hash: &Hash,
    storage: Arc<Storage>,
    env: Env,
    gas: u64,
    upfront: u64,
    entry: Entry,
) -> Outcome {
    let fail = |storage: Arc<Storage>, gas_used: u64, error: &str| Outcome {
        ok: false,
        gas_used,
        ret: vec![],
        events: vec![],
        error: error.to_string(),
        transfers: vec![],
        storage,
        undo: vec![],
    };
    if gas < upfront {
        return fail(storage, gas, "out of gas");
    }
    let Some(module) = module(code_hash, code) else {
        return fail(storage, upfront, "invalid code");
    };
    let host = Host {
        env,
        storage,
        undo: vec![],
        written: BTreeSet::new(),
        spent: 0,
        transfers: vec![],
        events: vec![],
        ret: vec![],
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
    let mut store = Store::new(engine(), host);
    store.limiter(|h| &mut h.limits);
    store.set_fuel(gas - upfront).expect("fuel metering is on");
    let result = (|| -> Result<(), (Option<Error>, &'static str)> {
        let inst = linker()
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
            Entry::Method(m) => m,
        };
        let f = match inst.get_typed_func::<(), ()>(&store, name) {
            Ok(f) => f,
            Err(_) if matches!(entry, Entry::Init) && inst.get_export(&store, "init").is_none() => {
                return Ok(()); // no constructor
            }
            Err(_) => return Err((None, "no such method")),
        };
        f.call(&mut store, ()).map_err(|e| (Some(e), ""))
    })();
    let left = store.get_fuel().unwrap_or(0);
    let mut h = store.into_data();
    let used = gas - left;
    match result {
        Ok(()) => Outcome {
            ok: true,
            gas_used: used,
            ret: h.ret,
            events: h.events,
            error: String::new(),
            transfers: h.transfers,
            storage: h.storage,
            undo: h.undo,
        },
        Err((e, why)) => {
            rollback(&mut h.storage, std::mem::take(&mut h.undo));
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
            fail(h.storage, if out_of_gas { gas } else { used }, &error)
        }
    }
}
