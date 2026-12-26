# Roadmap

Status on 2026-12-26, v0.34.0. A prototype, not audited. The order is a plan, not a promise: a phase starts when the one
before it has passed its tests. What is done is in RELEASE_NOTES.md; nothing below is implemented unless it says so.

| | Work | New chain needed? | Status |
|---|---|---|---|
| 1 | Blocks on disk, indexes (storage Phase 1) | no | Done, v0.21 |
| 2 | State on disk, `--low-memory` (storage Phase 2) | no | Done, v0.22.0, experimental, off by default |
| 3 | Slow lines: blocks as lists, transactions fetched once | no | Done, v0.23.0; second test between two homes passed (v0.24.0) and found F58 (clocks), fixed in v0.24.1 |
| 4 | Storage Phase 3 (STORAGE.md): backup and restore (3a), checking old blocks while the node runs (3b), archive role (3c) | no | 3a and 3b done, v0.24.0; 3c open |
| 5 | **Contracts, part A** (below) | no | Token standard, and tokens in wallet and explorer: done, v0.25.0. Multisig, time lock and shared wallets: done, v0.26.0. Escrow, exchange and collections: done, v0.27.0. Tools for authors: done, v0.28.0. Source check and security guide: done, v0.28.0 |
| 6 | **Contracts, part B, and the other rule changes: protocol 5** (below) | **yes** | **The second draft runs, v0.30.0** (`qchain init --protocol 5`, PROTOCOL_SPEC §17); every point of PROPOSAL_PROTOCOL5.md is decided. Gas is measured on a laptop. Open before it is fixed: a longer run on several machines (`windows/duo-chain.bat` is made for it; so far both of its sides ran on one laptop) |
| 6a | Strangers who attack from the network (AUDIT_PREP F64 to F75) | no | Done, v0.34.0 |
| 7 | Public testnet with independent operators (TESTNET_PLAN.md) | starts on protocol 5 | Open |
| 8 | Outside audit, then a decision about a mainnet | – | Open |

## Contracts today (protocol 3)

Deploy, call, upgrade by an admin, calls between contracts, gas, events, receipts, free reads; a Rust SDK, a wallet tab and an
explorer view; examples `counter`, `token`, `piggybank`, `dripper`, `standard_token`, `multisig`, `timelock`, `escrow`,
`collection`, `exchange` (contracts/README.md).

## Contracts, part A: no rule changes, works on today's chains

1. **A token standard.** Done, v0.25.0: QTS-1 (contracts/TOKEN_STANDARD.md) with allowances, minting and burning by an owner, symbol, decimals and
   fixed events; the crate `qchain-token` and the example `standard_token`.
2. **Tokens in the wallet and explorer.** Done, v0.25.0: balances, sending like coins, history, a page for each token.
3. **More reference contracts**, each with tests for misuse. Done, v0.26.0: `multisig` and `timelock` (vesting, counted in blocks because contracts
   cannot ask for the time). The wallet has a tab for shared wallets. Done, v0.27.0: `escrow`, `exchange`, and `collection` (NFTs) with a
   standard, QNS-1. Since v0.28.0 the pages show them, and any other contract that describes itself, as forms. Since v0.34.0 pools and collections have
   pages of their own in the wallet and the explorer.
4. **Tools for contract authors.** Done, v0.28.0: a project template (contracts/template), tests on one's own machine without a network
   (`qchain::local`), a description of a contract's methods that the wallet and explorer read (contracts/ABOUT.md). Since v0.29.0 also a free trial run of a call that changes something (`POST /api/try`); the wallet uses it.
5. **Source check.** Done, v0.28.0: `contracts/source-check.sh` builds a source and compares it with the code on the chain (contracts/SOURCE_CHECK.md); the node
   and the pages name contracts whose code is one of the examples. Open: other compilers and systems than the one tested.
6. **A contract security guide.** Done, v0.28.0: contracts/SECURITY_GUIDE.md, with a review of the examples by their author, which is not an audit. All
   examples but `counter_v2` are in the fuzz target `contract_exec`.

## Contracts, part B: rules, so only for a new chain (protocol 5)

**In the draft:** points 1, 2 (time; the signature check is left out), 3 (a deposit; unused gas is not refunded, a trial run instead) and the lowest fee as a rule. Gas is measured in the cloud and on the laptop; blocks full of reads only in the cloud.

Decided and tested together, once, before the public testnet's first block, so that there is one new chain and not several. The choices and recommendations: PROPOSAL_PROTOCOL5.md.

1. **Read prices** by the byte (AUDIT_PREP O26), and calls about twice as expensive (O11), measured again on several machines.
2. **What a contract can ask for:** the block's time, and checking an ML-DSA signature. Both need a design first: time is chosen by
   the leader within limits, and a signature check must have a price.
3. **To decide:** storage rent or a deposit for stored data, refund of unused gas, passing a callee's error text on (O15).
4. **Fees:** the lowest fee as a rule (O2). Ordering by fee and a full mempool (O18) needed no rule: done, v0.32.0.
5. A new measurement of the worst case of a full block, on the slowest machine that is meant to be a validator.

## Open for later

Votes are 3.3 KB each and are not aggregated, so a block with 30 validators carries 200 kB of them (O17). Since v0.30.0 nodes pass them on only where they are missing, which was the larger part. Combining them would need a scheme that is no
standard yet, or proofs that cost more than they save.
