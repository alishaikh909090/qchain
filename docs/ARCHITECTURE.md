# qchain architecture (v0.34.0)

## 1. Source map

| File | Responsibility |
|---|---|
| `src/crypto.rs` | ML-DSA-65 keys and signatures, SHA3-256, signing contexts, bounded decoder (`de`) for untrusted bytes |
| `src/chain.rs` | Ledger: accounts, transactions, staking/slashing/delegation state machine, block and certificate validation (`validate_proposal`, `check_votes`), vote/proposal/evidence signing bytes |
| `src/vm.rs` | Smart contracts (protocol 3): wasmi engine configuration, host functions, gas, limits, receipts; `apply_contract_tx` in `chain.rs` applies the results |
| `src/smt.rs` | Merkle crit-bit tree and `TMap` (a map that keeps its tree up to date as it changes): the protocol-3 state root |
| `contracts/` | Contract SDK (`qchain-sdk`, no_std Rust), the standards for tokens and for things that exist once (`TOKEN_STANDARD.md`, `NFT_STANDARD.md`, crates `qchain-token` and `qchain-nft`), example contracts and their committed `.wasm` builds |
| `src/consensus.rs` | **Pure** Tendermint-style state machine (`Engine`). No clock, network, disk or signatures; events in, `Action`s out |
| `src/consensus/tests.rs` | Unit tests + deterministic adversarial simulation of the engine |
| `src/node.rs` | Node: the adapter around the engine (signing, persistence, timers, gossip), mempool, sync, peer management, storage, HTTP API bridge |
| `src/p2p.rs` | PQ handshake, encrypted framed transport, wire messages (`Msg`) |
| `src/anchor.rs` | Bitcoin checkpoint payload, raw-tx parser, `checkpoints.txt` loader |
| `src/api.rs`, `explorer.html`, `wallet.html`, `wallet.js`, `src/web/` | HTTP API, block explorer, browser wallet. `wallet.js` is the wallet's cryptography, built from `wallet-src/`; `src/web/` has the pages' scripts, style and typefaces (Spline Sans, SIL Open Font License) |
| `src/http.rs`, `src/reads.rs` | The HTTP server: what strangers may send, how much and how slowly. Answers from stored blocks, on threads of their own |
| `src/net.rs`, `src/peers.rs`, `src/inbox.rs` | Connections and their limits; which nodes this one knows and calls, and who goes when there is no room; in which order what comes in is worked off |
| `examples/intruder.rs`, `tests/abuse.py` | Strangers who want to stop a node, and the test that they cannot |
| `src/client.rs` | Wallet/ops CLI, hostile-client demos (`attack`, `equivocate`, `flood`) |
| `src/main.rs`, `src/lib.rs` | The command line; the library that the binary, the examples and the fuzz targets share |
| `src/rules.rs`, `src/turns.rs` | What differs between the protocols, as numbers; whose turn it is under protocol 5 |
| `src/codec.rs` | The binary encoding: the bytes that are hashed, signed, sent and stored |
| `src/keystore.rs` | Encrypted key files (Argon2id, ChaCha20-Poly1305) |
| `src/spv.rs` | Proof that a Bitcoin transaction is confirmed: merkle proof, header chain, work |
| `src/demo.rs` | Offline scenario suite (`qchain selftest`) and the integration-style `cargo test` cases |
| `src/under_protocol_3.rs`, `src/under_protocol_5.rs`, `src/protocol5_tests.rs` | The contract tests once under each protocol, and what only protocol 5 has |
| `src/contract_tests.rs`, `src/token_tests.rs`, `src/wallet_contract_tests.rs`, `src/market_contract_tests.rs` | Contracts end to end through blocks, hostile WebAssembly, limits, pinned gas costs; the token standard, multisig, time lock, escrow, collection and exchange against models |
| `src/about.rs`, `src/web/about.js` | What a contract says about itself (contracts/ABOUT.md), read from its file for the API, the commands and the pages. Not consensus |
| `src/local.rs` | A chain in memory for the tests of contract authors (contracts/template) |
| `src/tokens.rs` | What the API says about tokens: movements read from receipts, names and balances asked of the contracts. Not consensus |
| `src/kat.rs`, `src/vectors.rs` | NIST and RFC known-answer tests; the conformance vectors in `docs/test-vectors.json` |
| `src/testdir.rs` | A temporary folder of its own for each test |

What is on disk (§4 and `docs/STORAGE.md`):

| File | Responsibility |
|---|---|
| `src/store.rs`, `src/blocklog.rs` | The block log in checksummed segments and `state.redb` (positions, indexes); which blocks are in memory |
| `src/dbtool.rs` | `qchain db ...`: verify, migrate, export, rebuild |
| `src/backup.rs` | Backup and restore, and the wait of a restored validator before it signs |
| `src/scrub.rs` | The check of old blocks while the node runs, and what a replacement from a peer must fulfil |
| `src/space.rs`, `src/dbfile.rs` | The warning before a full disk; the file under the databases (sparse on Windows) |
| `src/mirror.rs`, `src/statefile.rs`, `src/statedb.rs` | The state on disk next to the one in memory (`--state-db`, experimental): when it is written, its file, its trees |
| `src/treebase.rs`, `src/accounts.rs`, `src/storage.rs`, `src/code.rs` | Reading accounts, contract storage and code from there (`--low-memory`, experimental) |
| `src/failpoint.rs` | Crash injection for the tests; never in a release build |

## 2. Why the consensus engine is a separate pure module

Consensus bugs are timing bugs. Keeping the rules in a module that cannot read a clock or a socket lets the
test suite replay thousands of adversarial schedules deterministically (`QCHAIN_FUZZ_SEEDS=N cargo test
--release sim_fuzz`), crash and restore engines at arbitrary points, and assert agreement after every run. The
node adds only what the engine must not know about:

- **Authentication.** The engine is told "validator V voted X". `node.rs` verifies the ML-DSA signature
  (`SignedVote::verify_with`), checks V is in the active set, and for proposals that the signer is the
  round's leader (`proposal_bytes` signature) *before* calling the engine. The engine re-checks the leader.
- **Validity.** `Chain::validate_proposal` (deterministic: signatures, state root, tx root, certificate of
  the previous block, proposer) is evaluated once per block hash; the engine only learns "valid / not valid".
- **Durability.** After every engine call, `Node::persist` writes `consensus.bin` if the snapshot changed,
  *before* the produced actions (votes) are signed and broadcast.
- **Time.** Engine `Schedule` actions become timers in `Node::tick`; stale timers are ignored by the engine.

## 3. Message flow and gossip

```
leader tick ──Propose──► node builds block (Chain::propose; its time is never before the last block's) ─ signs proposal ─► Msg::Proposal ─► everyone
Msg::Proposal ─► verify leader sig, validate block ─► Engine::on_proposal ─► Vote actions
Vote action ─► persist ─► sign (SignedVote) ─► Msg::Vote broadcast + fed back to own engine
Msg::Vote ─► verify sig ─► Engine::on_vote ─► (New | Duplicate | Conflict | Rejected)
Conflict ─► Evidence tx from the two signatures ─► mempool ─► included, offender slashed
Decide ─► certificate = stored precommits of that round ─► Chain::commit ─► Msg::Commit ─► new height
```

Votes and proposals are relayed on first receipt, since v0.30.0 only to peers that do not get them from others anyway. Since a full block is 1.6 MB and every peer has had its
transactions already, nodes since v0.23.0 send each other blocks as lists of ids:

```
new tx ─► HaveTxs(id) ─► peer lacks it ─► GetTxs ─► Txs ─► mempool ─► HaveTxs(id) to its peers
proposal ─► CompactProposal (header, votes, ids) ─► put together from the mempool ─► GetBlockTxs for the rest ─► on_block
stuck? ─► Here (height, round, votes and proposals held) every 1.5 s ─► peer sends what is missing
vote of V from a peer ─► that peer has V's votes from elsewhere ─► the next ones are not sent to it ─► Here every 0.3 s ─► it lacks one ─► about two peers send it
```

| File | Part |
|---|---|
| `src/compact.rs` | taking a block apart and putting it together; which body fits a header |
| `src/pool.rs` | the pending transactions: which come next, which go when there are too many, what it costs to be next |
| `src/relay.rs` | which announced transactions to ask of which peer, and how many at once |
| `src/outbox.rs` | what waits for one peer: transactions go last |
| `src/here.rs` | what a node has of a height, and what was sent to whom when |
| `src/routes.rs` | whose votes and proposals a peer gets from others, and who answers when it lacks some |

To older peers a node sends whole blocks and transactions, and every 1.5 s its own recent votes, its proof-of-lock prevotes
and the current proposal again; after 6 s without a new block every vote it holds for the current and previous
round. Repeating is what makes the protocol live over a lossy network. Between nodes since v0.30.0 a vote no longer crosses
every connection; to older ones it does. What nobody saves is that each block carries a vote of every validator.

Late precommits for the block just committed are collected and (same round only) included in the next
block's `last_commit` so downtime tracking sees them.

## 4. Storage layout (per node, `<dir>/node-<key>/`)

| File | Content |
|---|---|
| `blocks/seg-NNNNNN.qlog` | finalized blocks 1..h-1 **without** votes, one CRC32C-checked record each (`src/store.rs`) |
| `tip.bin` | newest block **with** its certificate; atomically replaced |
| `state.redb` | redb database: block locations and hashes, committed height, and on the `rpc` role the transaction, account-history and receipt indexes; rebuilt from the log by `qchain db rebuild` |
| `trees.redb`, `keys.dat` | only with `--state-db` or `--low-memory` (both experimental; with the second, accounts, contract storage and code are then read from here and there is no `snapshot.bin`): the state trees and accounts' public keys, of a block at most 64 before the newest; rebuilt from the blocks |
| `STORAGE`, `LOCK` | layout format, chain, role; one process per directory |
| `consensus.bin` | engine snapshot + locked/valid block bodies for the height in progress; atomically replaced, `fsync`ed |
| `snapshot.bin` | state after height H and after H−1, every 1,000 blocks; used at start only if both roots match the stored headers |
| `quarantine/` | whatever a start cut off or would not use, and damaged bytes that were replaced; never deleted by the node |
| `RESTORED` | only after `qchain db restore`: this validator must not sign yet |
| `scrub.txt` | how far the check of old blocks is |
| `peers.txt` | known peer addresses |

The certificate of block N is stored once, as block N+1's `last_commit`. Per block the node appends the
previous block to the log (synced), replaces `tip.bin`, then commits one database transaction. On startup
it resumes from a verified snapshot (or genesis) and re-executes and re-verifies every stored block after
it; a snapshot is trusted only through the state roots in stored headers. Torn tails are cut back and
copied to `quarantine/` first; a damaged record, or a stored block other than the tip that fails, makes
the node refuse to start unless `--repair-store` (`testnet-recovery.sh`, `tests/storage_crash.sh`). Only
the newest blocks within `--block-cache-mb` stay in memory (`src/blocklog.rs`). `consensus.bin` for a
height that is no longer the next height is ignored. A v0.20 directory is converted by `qchain db
migrate` and back by `qchain db export-legacy` (`src/dbtool.rs`). Details: `docs/STORAGE.md`.

## 5. Deterministic validation

Every node computes `state_root` from the block's transactions with the same integer-only state machine
(`BTreeMap` iteration order, no floats, no wall-clock in validation, header `time` only may not go backwards), and a
block is valid only if the state root, tx root, `last_commit_root`, proposer, previous-block certificate and
checkpoint (if configured) all match. The offline suite replays chains on independent `Chain` instances.

## 6. Bitcoin anchoring

```
qchain checkpoint        prints payload  QCH2 | chain_id | height | hash  every ANCHOR_INTERVAL (10) blocks
                         + the bitcoin-cli commands to publish it             [operator action, external]
qchain verify-anchor     parse a raw Bitcoin tx (strict), reject wrong chain id, compare with the node's block
checkpoints.txt          "<height> <hex hash>"; malformed/conflicting lines abort start-up (fail closed)
Chain::checkpoints       a block at a checkpointed height with a different hash is refused during validation and sync
```

`verify-anchor --proof --headers` also checks that the transaction is confirmed (`src/spv.rs`): its merkle proof, the header chain and the
work in it, without trusting where they came from. One checkpoint is on Bitcoin testnet4 (`anchor-replay.sh`), none on mainnet. **Not**
implemented: broadcasting the Bitcoin transaction (needs a funded Bitcoin key), and automation. Automatic publication was deliberately not
added: it would put a Bitcoin signing key and a Bitcoin RPC credential inside a network-facing node.

## 7. Networking limits

Inbound connections 128, outbound 16, per-peer rate limit 500 msg/s (nodes) / 50 msg/s (clients) with a
60 s ban on exceed, send queue 4096 messages and 32 MB (slow peers are dropped), 64 messages or 512 KB of a stranger waiting to be read, mempool 10,000 txs (`--mempool`; then the one worth least goes) / 64 per sender,
frames 16 KB before the handshake completes and 16 MB after (buffers grow as bytes arrive), sync batches
of 200 blocks and at most 2 MiB, one at a time for each peer and two for each address, future-round state bounded per validator. Costly requests count for more
in the rate limit (`View` 10, `GetBlocks` 20, `GetValidators` 5). Per-IP limits count IPv6 per /64.

Threads: one event loop owns the chain, the consensus engine and the mempool; every connection
has a reader and a writer thread; every web visitor's connection has one, and four requests are answered at a time; two threads read stored blocks for the API and for peers that sync; two view workers
answer read-only contract calls on an O(1) `ViewSnapshot` of the state, so no request can hold the event
loop for a contract's worth of gas. A heartbeat in the event loop pings node peers quiet for 5 s and drops
those silent for 15 s (sockets also have a 20 s write timeout), so a link that drops packets is redialed. One more thread reads
stored blocks for the weekly check.
