# What a contract says about itself

A contract's `.wasm` file has the names of its methods, but not what they need, what they answer, or what they are for. With a description
in the file, the wallet and the explorer show a form for each method and read answers, inputs and transactions by name. It is a part of the
code that goes on the chain, so everybody sees the same text, and nobody can change it without changing the code.

It changes nothing for the chain: no rule needs it, and no rule checks it.

## Writing one

A text file beside the contract's `Cargo.toml`, and one line in `lib.rs`:

```rust
qchain_sdk::about!("../about.txt");
```

```
qchain-about 1
A pool of two sides where anybody can change one into the other.
read quote(side u64, amount u64) -> out u64: What a swap pays for it now
write swap(side u64, amount u64, least u64, last_block block) +coins -> out u64: Give one side, get the other
read items_of(who address, first u64) -> count u64, ids u64*
write set_owner(new address?): Without an address nobody can ever make more
```

- The first line is always the same. The lines up to the first method say what the contract is.
- One line for each method: `read` if it only answers, `write` if it changes something and needs a transaction. Then its name, its arguments, `+coins` if
  coins can be sent along, `->` and what it answers, and after the colon a sentence for people. Everything after the arguments can be left out.
- Names are a to z, 0 to 9 and `_`. Pages show `last_block` as "Last block".

| Type | Bytes | Shown as |
|---|---|---|
| `u8`, `u64` | 1, 8 (little-endian) | a number |
| `coins` | 8 | a number of the chain's coins |
| `block` | 8 | the height of a block, with a link |
| `address` | 32 | an address with its mark; all zeros is "nobody" |
| `hash` | 32 | 64 characters |
| `text` | all that are left | text |
| `bytes` | all that are left | hex |

The last one can have `?` (it may be missing) or `*` (any number of them, up to the end of the bytes).

Limits: 8 KB, 64 methods, 16 fields each, no characters that cannot be seen. A text that breaks a rule is not shown at all.

    qchain about --wasm contracts/build/exchange.wasm

shows it as a page would, and says what is wrong: a line that breaks the format, a method that is missing, one that is not described. It ends with code 1 then.
The text costs 100 gas for each byte when the contract is put on the chain, and 16 for each byte in every call, like the rest of the code: about 25,000 gas a call for the exchange.

## What it does not prove

**It is the contract's own claim.** A dishonest contract can call a method "Get a present" and keep the coins you send along. Pages say so beside it. What
counts is the code, who can replace it (its admin), and who tells you the address.

## Where it is

A custom section of the WebAssembly file with the name `qchain.about`. `GET /api/contract/<address>` has it as `about`: `text` and `methods`, each with
`name`, `writes`, `coins`, `args`, `returns` and `text`; `null` if there is none. Methods that the code does not have are left out.

Code: `src/about.rs`, `src/web/about.js`. Tests: those in `src/about.rs`; `contracts_describe_themselves_correctly` in `src/market_contract_tests.rs` asks every reading method of five
examples and compares the answers with the description; `tests/about_ui.py` in a browser, with a contract whose words try to be HTML.
