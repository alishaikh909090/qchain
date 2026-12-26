# qchain smart contracts

Since v0.18 (protocol 3) a qchain network can run contracts: small WebAssembly programs that hold
their own storage and coins. They are written in Rust with the `qchain-sdk` crate here, compiled to
WebAssembly, deployed with one transaction and called with others. Testnet software, not audited.

## What a contract can do

- keep key-value storage (keys up to 128 bytes, values up to 16 KiB);
- see who called it, the coins sent with the call, its own balance and the block height (on a chain of protocol 5 also the time);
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

**What a call would cost** can be asked for free: `POST /api/try` with `{"contract", "method", "input": "<hex>", "caller", "amount"}` runs the call on a copy of the state and answers whether it
works, why not, and how much gas it used. Nothing is kept, and it promises nothing about later. The wallet does it before every call.

## The draft of protocol 5

`qchain init --protocol 5` makes a chain with the rules that are planned for the public testnet (docs/PROTOCOL_SPEC.md §17). They can still change. The contracts here run on both, from the same
files. What is different for a contract:

| | Protocol 3 | Protocol 5 (draft) |
|---|---|---|
| Coins in `value()`, `balance()`, `transfer`, arguments | whole coins | millionths of a coin (`--arg coins:2.5` on the command line writes them) |
| `qchain_sdk::time()` | no; a contract that uses it cannot be deployed | seconds since 1970, chosen by the block's maker within about 15 s |
| After a failed `call` | only that it failed | `qchain_sdk::call_error()` says why, in the other contract's words |
| Reading storage | 2,000, and 1 for each byte copied | 12,000, and 2 for each byte stored |
| Storing | paid once | paid once, and a deposit: a coin for 1,000 bytes of key, value and 64 more for each entry. It is taken from whoever signed the transaction, and goes back to them when the entry is removed or gets another size, whoever does that. A contract sees none of it |
| Calling a contract | 16 for each byte of its code | 32 |
| `call` / `call_indirect` inside a contract | 3 / 6 | 6 / 12 |
| A token transfer | about 200,000 gas for 1 coin | about 410,000 gas; the wallet pays about 0.5 coins, since parts of a million cost parts of a coin |

`qchain::local::Local::with_protocol(5)` is the same for tests without a network; `wait(seconds)` lets time go by.

## Writing one

Copy the folder `template/`: a whole small contract, a tip jar, with its description and tests that run on your computer without a network.

    cp -r contracts/template ~/jar && cd ~/jar
    ./build.sh && (cd test && cargo test --release)
    qchain about --wasm jar.wasm                    # what the wallet and the explorer will show ([ABOUT.md](ABOUT.md))
    qchain deploy --dir net --node 127.0.0.1:9100 --from alice --wasm jar.wasm --name jar

The tests use `qchain::local::Local`: a chain in memory with three people, the same interpreter, gas and fees as a network, and blocks that go by when you say so.

Before other people's money goes in: [SECURITY_GUIDE.md](SECURITY_GUIDE.md). So that others can see what you put on the chain: [SOURCE_CHECK.md](SOURCE_CHECK.md).

What a method looks like:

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
**counter_v2** (an upgrade of counter), **standard_token** (a token of the standard), **multisig** (a wallet several people own together),
**timelock** (coins or tokens somebody gets later), **escrow** (buying from a stranger), **collection** (things that exist once) and **exchange** (one
token for another).

**To make a token, start from `standard_token`**, not from `token`: it follows QTS-1 ([TOKEN_STANDARD.md](TOKEN_STANDARD.md)), so the
wallet and the explorer show and send it like coins. The crate `token/` has the bookkeeping for tokens with rules of their own.

## Multisig: a wallet of several people

`multisig` pays only when enough of its owners agree, for example 2 of 3: one stolen or lost key is then not the end.
The wallet's **Shared** tab does all of this without commands: make one, send the link to the other owners, ask, agree, pay.

    qchain deploy --dir net --node 127.0.0.1:9100 --from alice --wasm build/multisig.wasm --name safe \
                  --arg u64:2 --arg addr:alice --arg addr:bob --arg addr:carol
    qchain send   ... --from alice --to <its address> --amount 900              # it gets coins like any address
    qchain call   ... --from alice --contract safe --method propose_pay --arg addr:dave --arg u64:700      # returns the id
    qchain view   ... --contract safe --method proposal --arg u64:0             # look at it; the first 32 bytes are its digest
    qchain call   ... --from bob --contract safe --method approve --arg u64:0 --arg hex:<digest>
    qchain call   ... --from bob --contract safe --method execute --arg u64:0

- `propose_call` calls any contract as the multisig: address, coins to send along, length of the method's name, name, input. A token payment is
  `--arg addr:<token> --arg u64:0 --arg u64:8 --arg str:transfer --arg addr:<to> --arg u64:<amount>`.
- `propose_owners` replaces the owners and the number that must agree. After it, every other open proposal is void.
- `approve` names the digest, a hash of exactly what will be done. The wallet computes it from what it shows you, so a node that shows something else gets no
  approval: with a wrong digest the chain refuses. How it is made stands at `proposal` in the source. `revoke` takes an approval back. A proposal that cannot be carried out stays open and unchanged. Proposals do not expire. `open` lists them.
- The wallet takes in a contract only if its code is the one it knows and it has no admin. For that it believes the node it asks, as for balances: when you join
  one with a lot of money in it, look it up on a second node.
- **Deploy it without `--admin`.** An admin could replace the code and take everything; `GET /api/contract/<address>` shows whether there is one.
- If so many owners lose their keys that too few are left, the money is gone. 2 of 3 survives one loss, 2 of 2 none.

## Time lock: coins or tokens for later

One `timelock` contract serves everybody. `lock_coins` (send the coins with the call) and `lock_tokens` (`approve` it at the token first) take the
receiver, three block heights and whether the lock can be cancelled:

    qchain call ... --from alice --contract lock --method lock_coins --amount 1000 \
                --arg addr:bob --arg u64:<start> --arg u64:<cliff> --arg u64:<end> --arg u64:0
    qchain call ... --from bob --contract lock --method claim --arg u64:<id>

- From `start` to `end` it grows evenly, but nothing can be taken before `cliff`. All three the same: everything at that block.
- A cancellable lock (last value 1): who made it can take back what has not grown yet; what has grown stays for the receiver.
- `lock` shows one, `locks_of` the ids of an address (address, number of the first one).
- **Heights are not dates.** A contract cannot ask for the time yet (docs/ROADMAP.md, part B). A quiet chain makes a block every 30 s and a busy one every second,
  so 100,000 blocks are something between one day and five weeks. Do not use it for a promise with a date.
- **Never send coins to it with an ordinary payment:** nobody could take them out again.

Gas with these builds: multisig propose, approve and execute 230,000 to 260,000 each; time lock `lock_coins` 326,000, `claim` 276,000, `lock_tokens` 961,000,
claim of tokens 498,000. Tests: `src/wallet_contract_tests.rs` (every refusal, 1,000 and 500 random calls against models).

A contract of your own that takes in and pays out other people's coins or tokens: `qchain_token::keep` has the few functions for it that these use.

## Escrow: buying from a stranger

The buyer pays into the contract, the seller delivers, and an arbiter both of them trust decides if they do not agree. One `escrow` contract serves everybody.

    qchain call ... --from alice --contract escrow --method open --amount 500 --arg hex:<64 zeros> --arg u64:500 \
                --arg addr:bob --arg addr:carol --arg hex:<sha3-256 of the agreement> --arg u64:<deadline> --arg u64:<judge>
    qchain view ... --contract escrow --method deal --arg u64:0            # the first 32 bytes are its digest
    qchain call ... --from bob --contract escrow --method accept --arg u64:0 --arg hex:<digest>
    qchain call ... --from alice --contract escrow --method release --arg u64:0

The first value is what is paid: zeros for coins, or a token's address (`approve` the escrow at the token first, no `--amount`).

| What happens | Who | Method |
|---|---|---|
| nobody has agreed yet | buyer | `cancel`: everything back |
| the seller agrees, to exactly this deal | seller | `accept` |
| delivered, all is well | buyer | `release`: all to the seller |
| the seller cannot deliver | seller | `refund`: all back, at any time |
| the buyer says nothing until block `deadline` | seller | `claim`: all to the seller |
| the buyer objects before `deadline` | buyer | `dispute` |
| … the arbiter decides within `judge` blocks | arbiter | `decide`: so much to the seller, the rest to the buyer |
| … the arbiter says nothing | buyer | `claim`: all back |

- So no deal can be stuck: whoever does nothing loses the right to object.
- **The seller must look at the arbiter before accepting.** Nothing stops a buyer from naming a friend, or an address of their own.
- **The buyer must object in time.** Heights are not dates (see the time lock), and anybody can make a quiet chain fast by using it. Count a block as one second
  when choosing `deadline` and `judge`.
- `deals_of` lists the ids of an address. Never send coins to it with an ordinary payment.

## Exchange: one token for another

An `exchange` is a pool of two tokens, or of coins and a token. Anybody can change one into the other at any time; the price is what lies in the pool. 0.3 % of what
is paid in stays there, for those who filled it. Their shares are tokens of the standard, so the wallet shows them. There is no owner and no switch.

    qchain deploy ... --wasm build/exchange.wasm --arg hex:<64 zeros> --arg hex:<token> --arg "str:LP Rupi Pool" --name pool
    qchain call   ... --from alice --contract pool --method add  --amount 10000 --arg u64:10000 --arg u64:50000 --arg u64:0 --arg u64:<last block>
    qchain view   ... --contract pool --method quote --arg u64:0 --arg u64:1000
    qchain call   ... --from bob   --contract pool --method swap --amount 1000 --arg u64:0 --arg u64:1000 --arg u64:<least> --arg u64:<last block>
    qchain call   ... --from alice --contract pool --method take_out --arg u64:<shares> --arg u64:0 --arg u64:0 --arg u64:<last block>

- **Always name the least you accept.** Between asking and buying somebody else can buy, and who proposes the block chooses the order in it. With `least` 0 you accept any price.
- The first `add` sets the price. If it is wrong, others take the difference. 1,000 shares of it belong to nobody for ever, so that nobody can make a single share so expensive that later ones
  lose by rounding.
- A trade moves the price: the larger it is compared with the pool, the worse. `quote` includes that and the 0.3 %.
- **Filling a pool is not a savings account.** Its owner ends up with more of what got cheaper; if prices move far that costs more than the fees bring in.
- **A pool is as good as its worse token.** One that lies, or whose admin changes it, can empty its own pool (not others). Look at the token's page first.
- The wallet's tab Swap does all of this for pools with exactly this code and no admin.
- Never send coins or tokens to it with an ordinary payment: they do not move the price and nobody can take them out.

Gas with these builds: escrow `open` 465,000 (tokens: 1,100,000), `accept`, `dispute`, `decide` 280,000 to 300,000, `release` of tokens 497,000; exchange deploy 2.03 million, `add`
1,110,000, `swap` 591,000 with coins and 1,010,000 with tokens, `take_out` 670,000. Tests: `src/market_contract_tests.rs` (every refusal; 900 and 600 random calls against models).

## Things that exist once

`collection` keeps pictures, tickets or certificates: [NFT_STANDARD.md](NFT_STANDARD.md). The wallet's tab Collections makes one, makes things from files, compares a file with its hash and gives things away. The crate `nft/` has the bookkeeping for collections with rules of their own.

## Building

    rustup target add wasm32-unknown-unknown
    ./build.sh            # writes build/counter.wasm, counter_v2.wasm, token.wasm, piggybank.wasm, dripper.wasm, standard_token.wasm,
                          # multisig.wasm, timelock.wasm, escrow.wasm, collection.wasm, exchange.wasm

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
print the receipt: success or the error, gas used, returned bytes and events. `deploy` buys enough gas for the size of the file unless you say `--gas`.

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
