# QTS-1: the qchain token standard

A token is a contract that keeps balances. If all tokens answer the same questions and take the same orders, a wallet can show and
send any of them, and other contracts can use them. This page says what those are. It needs nothing of the chain itself: any
network with contracts (protocol 3) can use it. Testnet software, not audited.

The bookkeeping is in the crate `contracts/token` (`qchain-token`); `contracts/examples/standard_token` is a whole token made with it.

## Values

- An **address** is 32 bytes. A **number** is a u64, 8 bytes, little-endian. Inputs are these one after the other and nothing else.
- Amounts are in the token's smallest unit. With `decimals` 2, the amount 1250 is shown as 12.5.
- All balances add up to `total_supply`, always. So no balance can overflow.

## Methods anyone can read for free

| Method | Input | Answer |
|---|---|---|
| `standard` | – | the text `QTS-1` |
| `name` | – | 1 to 32 bytes of UTF-8 text, no control characters and none that are invisible or turn the direction |
| `symbol` | – | 1 to 10 of `A`–`Z` and `0`–`9` |
| `decimals` | – | one byte, 0 to 9 |
| `total_supply` | – | number |
| `balance_of` | address | number, 0 for an address that has none |
| `allowance` | owner, spender | number: what the spender may still take from the owner |

`name`, `symbol` and `decimals` never change.

## Methods that change something

| Method | Input | What it does |
|---|---|---|
| `transfer` | to, amount | moves the caller's tokens |
| `approve` | spender, allowance now, new allowance | lets the spender take up to the new amount of the caller's tokens. Fails if the allowance is not what the caller thinks it is |
| `transfer_from` | from, to, amount | the caller takes tokens that `from` allowed it to take; the allowance goes down by the amount |

A call that cannot be done fails as a whole (`abort`) and changes nothing. These must fail: an amount of 0 in `transfer` and
`transfer_from`, more than the balance, more than the allowance, a receiver of all zeros, the token contract itself as a receiver,
input that is too short or too long, coins sent with the call (since v0.27.0; in tokens built before, such coins
stay in the contract for ever).

Why `approve` asks for the allowance now: elsewhere, someone who lowers an allowance from 100 to 50 can lose 150, if the spender takes
the 100 just before. Here the second `approve` then fails. There is no unlimited allowance.

## Events

| Topic | Data | When |
|---|---|---|
| `Transfer` | from, to, amount (72 bytes) | every movement. New tokens come from the address of all zeros, destroyed ones go to it |
| `Approval` | owner, spender, new allowance (72 bytes) | after `approve`; not when `transfer_from` uses the allowance |

The example `token` from before the standard has the same `transfer`, `balance_of` and `Transfer`, so wallets show it too.

## If somebody can make more tokens

A token whose supply can grow must say so: `owner` returns the address that may, or nothing if nobody can (any more).
`standard_token` has these; the standard leaves the rest to each token:

| Method | Input | What it does |
|---|---|---|
| `owner` | – | the address, or no bytes |
| `mint` | to, amount | owner only |
| `burn` | amount | destroys the caller's own tokens |
| `set_owner` | address, or nothing | owner only; nothing means that nobody can ever mint again. Event `OwnerChanged` |

## What a wallet must not believe

- **A name proves nothing.** Anyone can make a token with any name and symbol. Only the contract's address tells two apart.
- **An event proves nothing.** Any contract can say that you got or sent something. Ask the contract with `balance_of`.
- **The contract can lie as well.** `standard` says what it wants to be, not that it is honest. If it was deployed with an admin, the admin can replace
  its code: `GET /api/contract/<address>` shows the admin, and no one can hide it.
- **Tokens nobody asked for** are often bait. The qchain wallet keeps them apart until their owner takes them into the list, and never shows a
  movement "from you" that such a contract invented.

## Making one

    contracts/build.sh
    qchain deploy --dir net --node 127.0.0.1:9100 --from alice --wasm contracts/build/standard_token.wasm \
                  --arg u64:100000000 --arg u64:2 --arg u64:0 --arg "str:RUPI Digital Rupi" --name rupi

The four values: how many (in the smallest unit; here 1,000,000.00), decimals, 1 if you may make more later or else 0, and symbol, space, name.
All of them belong to who deploys. Without `--admin` nobody can change the code.

A token with rules of its own:

```rust
#![no_std]
qchain_sdk::setup!();
qchain_token::standard_token!();      // the methods above

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    qchain_token::create(b"TICK", b"Ticket", 0);
    qchain_token::mint(&qchain_sdk::caller(), 500);
}
```

`move_tokens`, `mint` and `burn` do not ask who is calling: a method that uses them must check that itself.

## What it costs

Measured with `standard_token` (9.5 KB, 1 KB of it its description): `transfer` 237,000 gas, `approve` 213,000, `transfer_from` 268,000, deploy 1.2 million. So one coin pays for
a transfer (1,000,000 gas). Every call also pays 16 gas per byte of the contract's code.

## What a node knows

A node with the role `rpc` keeps an index of all `Transfer` events, made from the receipts (docs/STORAGE.md). It only says where to look; amounts come from
the contracts:

- `GET /api/account/<address>/tokens`: up to 25 tokens with name, symbol, decimals and balance, those the address used itself first, then the
  newest; `total` says how many there are
- `GET /api/account/<address>/token-transfers`, `GET /api/token/<address>/transfers`: the latest 50 movements
- `GET /api/token/<address>?holder=<address>`: one token; any node answers this

Amounts are text in these answers, because JavaScript loses digits above 2^53. What a contract does not answer, or answers with
something of another kind, is `null`.

## Tests

`src/token_tests.rs`: every method and refusal, 300 random calls compared with a model after each step, the index, and what the
pages see. `fuzz/fuzz_targets/contract_exec.rs` calls the token with random input; the balances must add up to the supply.
`tests/token_ui.py` uses the wallet and the explorer in a browser. `tests/token_index.sh` updates a chain made by v0.24.1.
