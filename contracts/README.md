# qchain smart contracts

Since v0.18 (protocol 3) a qchain network can run contracts: small WebAssembly programs that hold
their own storage and coins. They are written in Rust with the `qchain-sdk` crate here, compiled to
WebAssembly, deployed with one transaction and called with others. Testnet software, not audited.

## What a contract can do

- keep key-value storage (keys up to 128 bytes, values up to 16 KiB);
- see who called it, the coins sent with the call, its own balance and the block height;
- pay out its own coins (`transfer`);
- return bytes to the caller and record events in the transaction's receipt;
- stop with an error (`abort`), which undoes everything the call did.

It can also call other contracts (`call`), which see it as their caller. It cannot read other
accounts' or contracts' storage directly, use floating point, or run past its gas.

## Calling other contracts

```rust
match qchain_sdk::call(&token, "transfer", &arg, 0, 0) {   // amount 0, gas 0 = all that is left
    Ok(returned) => { /* the callee succeeded */ }
    Err(e) => qchain_sdk::abort("token transfer failed"),  // aborting also undoes what the callee did
}
```

- The callee runs with this contract as `caller()`, so a token sees the calling contract as the sender.
- A callee that fails is undone on its own and the caller keeps running; the caller decides what to do.
- No re-entrancy: a contract that is already running higher up the call stack cannot be called again
  (`CallError::Reentrant`), so a callee can never call back into a half-finished caller.
- At most 8 contracts on the call stack; a call costs 5,000 gas plus the callee's own costs.
- Events from every contract in the transaction go into the receipt, each with the contract that
  emitted it.

The **dripper** example is a token faucet built this way: `drip` pays 100 tokens by calling the token's
`transfer`.

## Gas and fees

Every contract transaction says how much gas it buys; the fee must be at least
`ceil(gas / 1,000,000)` coins, so 2,000,000 gas costs 2 coins. The whole fee goes to the block's
proposer whether the contract succeeds or not, and unused gas is not refunded. A transaction may buy
at most 20,000,000 gas and a block may hold contract transactions worth 100,000,000 gas in total.

Roughly: one WebAssembly instruction is one unit of gas (calls 3, indirect calls 6); a call costs
20,000 plus 16 per byte of the contract's code before any code runs (that pays for compiling it); a
deploy costs 100,000 plus 100 per byte of code; a storage write costs 20,000 plus 100 per byte of key
and value. All costs are in `src/vm.rs`. The example counter's `increment` uses about 65,000 gas, a token
transfer about 160,000. Small contracts are cheaper to call.

## Writing one

```rust
#![no_std]
qchain_sdk::setup!();                       // allocator and panic handler
use qchain_sdk::{get_u64, set_u64, ret, emit};

#[unsafe(no_mangle)]
pub extern "C" fn increment() {             // a method: takes and returns nothing
    let n = get_u64(b"count") + 1;
    set_u64(b"count", n);
    emit(b"Incremented", &n.to_le_bytes());
    ret(&n.to_le_bytes());                  // what the caller gets back
}
```

- Each method is an exported function with no parameters and no result. Arguments come as bytes
  (`input()`, or `Reader` for u64 / address / bytes in order).
- An optional `init` export runs once, at deploy, with the deploy's input. Nobody can call `init` later.
- `Cargo.toml`: `crate-type = ["cdylib"]`, `qchain-sdk` as a dependency. The workspace here sets a
  32 KiB stack and size-optimised release builds (a contract may use 1 MiB of memory in all).

Examples in `examples/`: **counter**, **token** (fixed-supply fungible token: `transfer`,
`balance_of`, `name`, `total_supply`), **piggybank** (holds real coins: `deposit` with coins
attached, `withdraw` your own), **dripper** (a token faucet that calls the token),
**counter_v2** (an upgrade of counter) and **standard_token** (a token of the standard).

**To make a token, start from `standard_token`**, not from `token`: it follows QTS-1 ([TOKEN_STANDARD.md](TOKEN_STANDARD.md)), so the
wallet and the explorer show and send it like coins. The crate `token/` has the bookkeeping for tokens with rules of their own.

## Building

    rustup target add wasm32-unknown-unknown
    ./build.sh            # writes build/counter.wasm, counter_v2.wasm, token.wasm, piggybank.wasm, dripper.wasm, standard_token.wasm

Without the wasm target, `build.sh` compiles Rust's core library from source instead (needs the
`rust-src` component). The `.wasm` files in `build/` are the ones the tests and `qchain selftest` use.

## Using one

    qchain deploy --dir net --node 127.0.0.1:9100 --from alice --wasm build/token.wasm \
                  --arg u64:1000000 --arg str:QTK --name qtk
    qchain call   --dir net --node 127.0.0.1:9100 --from alice --contract qtk --method transfer \
                  --arg addr:bob --arg u64:250
    qchain view   --dir net --node 127.0.0.1:9100 --contract qtk --method balance_of --arg addr:bob

`--arg` values are joined in order: `u64:N` (8 bytes little-endian), `addr:<hex or wallet name>`
(32 bytes), `str:TEXT` (UTF-8) or `hex:BYTES`. `view` is free and changes nothing. `call` and `deploy`
print the receipt: success or the error, gas used, returned bytes and events.

The browser wallet (`/wallet`, Contracts tab) does the same: read for free, call, or deploy a `.wasm`
file (optionally upgradeable by you); as a contract's admin it can also upgrade it, hand the role to
another address or give it up for good. The explorer shows each contract's code, storage and transactions, and can read it.

HTTP API: `GET /api/contract/<address>`, `GET /api/receipt/<tx id>`, and
`POST /api/view {"contract": "...", "method": "...", "input": "<hex>", "caller": "<optional>"}`.

## Upgrades

A contract is **immutable** unless it is deployed with an admin:

    qchain deploy  --dir net --node 127.0.0.1:9100 --from alice --wasm build/counter.wasm --admin alice --name ctr
    qchain upgrade --dir net --node 127.0.0.1:9100 --from alice --contract ctr --wasm build/counter_v2.wasm
    qchain set-admin --dir net --node 127.0.0.1:9100 --from alice --contract ctr --admin none

- Only the admin can upgrade. The new code takes over the same address, storage and coins.
- If the new code exports `migrate`, it runs once during the upgrade (with `--arg` input); if it fails,
  or the code does not compile, the old code stays. Nobody can call `migrate` (or `init`) otherwise.
- `set-admin` hands the role to another wallet, or `none` gives it up for good: after that the code
  can never change. The explorer shows for every contract whether it can be upgraded, and by whom.
- An upgradeable contract means trusting its admin, who can change what it does. Users should check.

The **counter_v2** example is an upgrade of counter that keeps the count and adds `add`.

## When a call fails

The fee and the sender's nonce are used; everything else is undone: storage writes (of every contract
it called, too), payouts, events, and the coins sent with the call go back to the sender. The receipt says why (for example
`abort: insufficient token balance`, `out of gas`, `trap: unreachable`, `no such method`).

## Rules that keep every node in agreement

Contract results are part of consensus, so they must be identical on every validator:

- wasmi (the interpreter) is pinned to one exact version; its fuel costs are qchain's gas costs. A
  test (`gas_costs_are_pinned`) fails if they move.
- Modules are compiled eagerly, so the cost of a call never depends on what ran before it.
- Floating point, SIMD, threads, 64-bit memory, several memories, tail calls and start functions are
  refused at deploy.
- Memory is capped at 1 MiB, call depth at 256 inside a contract and 8 contracts on the call stack.
- Receipts (success, gas used, return value, events, error) are part of the state root.
