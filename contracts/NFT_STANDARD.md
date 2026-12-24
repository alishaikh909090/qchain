# QNS-1: things that exist once

Pictures, tickets, certificates, places on a map: each one exists once and belongs to somebody. A contract that keeps such things is called a
collection here (elsewhere: NFTs). If all collections answer the same questions and take the same orders, wallets and other contracts can use
any of them. It needs nothing of the chain itself: any network with contracts (protocol 3) can use it. Testnet software, not audited.

The bookkeeping is in the crate `contracts/nft` (`qchain-nft`); `contracts/examples/collection` is a whole collection made with it.

## What an item is

A number (its id), a **hash** and a **link**. The hash is the SHA3-256 of what it stands for, a picture or a text. The link says where that can
be found. Neither can be changed after the item was made. **The hash is what counts:** a file from anywhere is the right one if its hash is
right, also when the link has stopped working, and a link that suddenly shows something else gives itself away.

What it does not prove: that who made the item had any right to the picture, or that there is only one collection with it. Anyone can make a collection with
any name. Only the contract's address tells two apart.

## Values

An address is 32 bytes. A number is a u64, 8 bytes, little-endian. Inputs are these one after the other and nothing else.

## Methods anyone can read for free

| Method | Input | Answer |
|---|---|---|
| `standard` | – | the text `QNS-1` |
| `name`, `symbol` | – | text, with the same limits as in QTS-1 ([TOKEN_STANDARD.md](TOKEN_STANDARD.md)); they never change |
| `total_supply` | – | number: how many exist |
| `made` | – | number: how many were ever made. Ids are given in order from 0 and are never used again |
| `owner_of` | id | address. Fails if there is no such item |
| `item` | id | owner, who else may move it (zeros: nobody), hash (32 bytes each), then the link, 0 to 200 ASCII characters without spaces |
| `items_of` | address, place of the first one | how many it has (number), then up to 32 ids. The order changes when items go away |

## Methods that change something

| Method | Input | What it does |
|---|---|---|
| `transfer` | to, id | gives away the caller's item |
| `approve` | who, id | that address may move this one item, once. Zeros: nobody may |
| `transfer_from` | from, to, id | moves an item that `from` allowed the caller to move |

A call that cannot be done fails as a whole and changes nothing. These must fail: an item of somebody else, a receiver of all zeros, the collection
itself as a receiver, a receiver who has it already, coins sent with the call.

A permission ends when the item moves, in any way. There is **no permission for all items at once**: elsewhere, one careless signature of that kind is how whole
collections are stolen.

## Events

| Topic | Data | When |
|---|---|---|
| `Moved` | from, to, id (72 bytes) | every movement. New items come from the address of all zeros, destroyed ones go to it |
| `Allowed` | owner, who, id (72 bytes) | after `approve` |

They are not called `Transfer` and `Approval`, because those are a token's events, and an id would be read as an amount.

## The example `collection`

    qchain deploy ... --wasm contracts/build/collection.wasm --arg u64:100 --arg "str:BIRD Hundred Birds" --name birds
    qchain call   ... --from alice --contract birds --method mint --arg addr:bob --arg hex:<sha3-256 of the picture> --arg str:https://…
    qchain call   ... --from bob --contract birds --method transfer --arg addr:carol --arg u64:0

The number at the start (100) is how many there can ever be; destroyed ones count, so nobody can destroy and make new ones to get around it. `mint` is for the owner of the
collection, `burn` for who has the item. `owner`, `set_owner` as in QTS-1; `most` returns the limit. Deploy it without `--admin`: an admin could replace all rules.

## What it costs

Measured with `collection` (11 KB): `mint` 379,000 gas, `transfer` 364,000, deploy 1.3 million.

## What the pages show

The example describes itself ([ABOUT.md](ABOUT.md)), so the explorer and the wallet's Contracts tab have a form for each method. They show no pictures: a link can lead anywhere.

## Tests

`src/market_contract_tests.rs`: every method and refusal, 600 random calls compared with a model after each step. `fuzz/fuzz_targets/contract_exec.rs`: every item is always in
exactly one list. `testnet-contracts.sh`, section 12: on a running network.
