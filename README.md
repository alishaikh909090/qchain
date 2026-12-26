# qchain: post-quantum proof-of-stake L1 prototype (v0.34.0)

> Research prototype. **Not audited, not production-ready.** Read `docs/SECURITY.md` for assumptions and known limitations before relying on anything here.

Built by Ali ([@alishaikh909090](https://github.com/alishaikh909090)). Contact: gamingtheaa9@gmail.com. Pitch deck on request.

Docs: [`docs/WHITEPAPER.md`](docs/WHITEPAPER.md) (design) · [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) · [`docs/SECURITY.md`](docs/SECURITY.md) · [`docs/CRYPTO_PROOF.md`](docs/CRYPTO_PROOF.md) (NIST test vectors) · [`docs/RELEASE_NOTES.md`](docs/RELEASE_NOTES.md) · [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) · [`docs/PROTOCOL_SPEC.md`](docs/PROTOCOL_SPEC.md) · [`docs/STORAGE.md`](docs/STORAGE.md) · [`docs/POWER_LOSS.md`](docs/POWER_LOSS.md) · [`docs/AUDIT_PREP.md`](docs/AUDIT_PREP.md) (findings) · [`docs/ROADMAP.md`](docs/ROADMAP.md) · [`docs/TESTNET_PLAN.md`](docs/TESTNET_PLAN.md) · [`DEPLOY.md`](DEPLOY.md)

| Layer | Choice | Why |
|---|---|---|
| Wallet/validator signatures | ML-DSA-65 (FIPS 204) | lattice-based; no known quantum attack |
| Hashing / addresses | SHA3-256 | Grover only halves security, so 128-bit remains |
| P2P key exchange | ML-KEM-768 (FIPS 203) + X25519 hybrid | attacker must break both |
| P2P encryption | ChaCha20-Poly1305 | 256-bit key, tamper-evident |
| Consensus | Tendermint-style BFT (propose / prevote / precommit, locking, rounds); >2/3 of staked coins = final | no reorgs; halts instead of forking while <1/3 of stake is faulty. Tested by simulation + live multi-process runs, not audited |
| Sybil resistance | Proof-of-stake, stake-weighted voting and leader choice | attacking costs real coins |

## Protocol 5 (a draft)
The rules planned for the public testnet run on chains made with `qchain init --protocol 5`: six decimals, a lowest fee, a reward that counts time instead of blocks, leaders in a fixed order by stake, the time for contracts, dearer reads, a deposit for what contracts store, and seven days until coins come back from staking. They can still change, and such a chain may then stop working; new chains are protocol 3 unless asked otherwise. Rules: `docs/PROTOCOL_SPEC.md` §17. Why: `docs/PROPOSAL_PROTOCOL5.md`.

**Known weakness of protocols 1 to 3:** a validator can make itself the next leader again and again, whatever its stake (`docs/AUDIT_PREP.md` F62). It cannot make a wrong block or take coins. Fixed only in the draft.

## Smart contracts (protocol 3, the rules of every new chain)
Programs that live on the chain, written in Rust and compiled to WebAssembly. Every validator runs them
in the same metered interpreter, so their results are final like any transfer.
- Write: `contracts/` has the SDK and examples (a counter and an upgrade of it, a token, a piggy bank that holds real coins, a token faucet that calls the token, a multisig wallet, a time lock, an escrow, an exchange, a collection of things that exist once); tokens and collections follow written standards, `contracts/TOKEN_STANDARD.md` and `contracts/NFT_STANDARD.md`; guide in `contracts/README.md`; a project to copy, with tests that need no network, in `contracts/template`
- Contracts call contracts: the callee sees the caller as sender, a failed callee is undone on its own, no re-entrancy, at most 8 deep
- Upgrades: immutable by default; a contract deployed with an admin can get new code (same address, storage and coins, optional `migrate`), and the admin role can be handed over or given up for good (`qchain upgrade`, `qchain set-admin`)
- Use: `qchain deploy`, `qchain call`, `qchain view` (free read), the wallet's Contracts tab, or the HTTP API (`/api/contract`, `/api/receipt`, `/api/view`, and `/api/try`, a free trial of a call); the explorer shows each contract's code, storage and calls. A contract that describes itself (`contracts/ABOUT.md`) gets a form for each method, and its transactions are shown by name
- Tokens (QTS-1) are in the wallet like coins: balances, sending, history. Anyone can make a token with any name, so those somebody sends you are kept apart until you take them
- Shared wallets (the contract `multisig`) are a tab of the wallet: make one for up to 16 owners, ask, agree, pay. The page hashes what it shows and approves only that
- Swapping (the contract `exchange`) is a tab, too: a pool of coins and a token, or of two tokens, with the price while you type, the least you accept, and your part of the pool. Collections (`collection`) are another: make things from files, check that a file is the right one, give them away
- Addresses are handed out with some capital letters, so that a typing mistake is seen in the wallet, the search and the command line; small letters alone still work
- Gas: fee ≥ 1 coin per 1,000,000 gas, at most 20 M per transaction and 100 M per block; a failing call pays its fee and changes nothing else
- Deterministic by construction: pinned interpreter (wasmi 2.0.6), eager compilation, no floating point, 1 MiB memory, receipts in the state root (rules in `docs/PROTOCOL_SPEC.md` §16)
- State root (protocol 3): Merkle trees over every growing map, so a block costs hashing for what it changed, not for the whole state (1,000,000 accounts: 5 ms per block instead of 175 ms)
- `./testnet-contracts.sh` runs it live on 4 validators. Not yet: an outside review of the gas table and of the contracts (docs/ROADMAP.md)

## Running a network
- Peer discovery: give a node one `--seeds` address; it learns and dials the rest, and remembers peers across restarts
- Slow lines: nodes send each other a block as a list of transactions they mostly have already, so four validators keep up over a 4 Mbit/s home line (measured in a simulation, docs/BENCHMARKS.md)
- Clocks need not agree: a leader whose clock is behind the block before repeats that block's time. Only a proposal more than 15 s ahead gets no votes
- Idle chains make one empty block per 30 s; a transaction ends the wait and is final in about a second on one machine
- DoS limits: inbound connection cap, per-peer rate limit with identity ban, bounded send queues, per-sender mempool cap
- `qchain keygen` (key never leaves your machine), `qchain fetch-genesis`, HTTP API + web explorer + faucet (`--http`, `--faucet`)
- `./testnet-public.sh` rehearses a stranger joining; see DEPLOY.md for real servers
- `./testnet-leader.sh`: a leader signs two different proposals and is slashed
- `deploy/test-setup.sh`: rehearses the server setup kit (`deploy/setup-node.sh`, encrypted keys, systemd unit)

## Storage, backup and repair (docs/STORAGE.md)
- Blocks are in a checksummed log on disk; a restart resumes from a verified snapshot. A crash or full disk loses nothing that is final
- `qchain db backup` writes the whole chain to one file while the node runs; `qchain db restore` executes every block of it. A restored validator waits before it signs, so that it does not sign a height twice (which costs the whole stake). The old machine must stay off for good
- A running node reads its stored blocks once a week and takes a damaged one from another node again
- `qchain db verify [--deep]` checks a stopped node's files

## Bitcoin anchoring (since v0.5)
Closes the long-range attack: old validators who unstaked could secretly sign a forged history that a new node can't tell apart. Bitcoin's hash-based proof-of-work gives an independent record of the real one.
- `qchain checkpoint` prints a 48-byte OP_RETURN payload (`QCH2 | chain id | height | block hash`) every 10 blocks, with the bitcoin-cli commands to publish it. The chain id stops an anchor from one network being replayed for another.
- `qchain verify-anchor --txhex <raw bitcoin tx>` strictly parses the transaction and compares its anchor with a node's history (MATCH / MISMATCH; wrong chain id refused).
- **Confirmation proof (SPV, v0.14):** add `--proof <merkle proof> --headers <file> --network mainnet|testnet|signet|regtest` and qchain itself checks that the transaction is buried in Bitcoin: txid (witness stripped) in a BIP37 merkle proof (`gettxoutproof` / mempool.space format), matching the block header, followed by linked headers with valid proof-of-work, at least `--min-confirmations` (default 6) and, on mainnet, at least 2^80 expected hashes of work (`--min-work-log2`). The proof source is not trusted. `./anchor-proof.sh <txid> <network>` fetches the inputs.
- Put `<height> <hash>` lines in `<dir>/checkpoints.txt`: the node then refuses any block that conflicts with them (proved in `selftest`: a fully-signed forged history is accepted without a checkpoint, refused with one). A malformed or conflicting file aborts start-up.
- **Live on public Bitcoin testnet4 (Dec 14, 2026):** block 30 of the qchain anchor-demo network (`dd2df45d…b082d1`) is in transaction [`fff94e32…348c`](https://blockstream.info/testnet4/tx/fff94e32222ce79e5a11000527d91dc59c736aed320c4b8d1eb4775d82c0348c), Bitcoin testnet4 block 166456. `./anchor-replay.sh` replays that qchain network in a fresh node and checks the transaction and its SPV proof against it (proof and headers in `docs/anchor-testnet4/`): MATCH, 12 confirmations.
- **Implemented:** payload, parser, content verification, SPV confirmation proofs, checkpoint enforcement, one checkpoint published on testnet4. **Not done yet:** mainnet, automatic publication. SPV proves work, not that the headers are on Bitcoin's best chain; on test networks it proves the format only. `./testnet-anchor.sh` runs the whole workflow offline, with the proof built by an independent Python encoder (`tools/regtest_proof.py`).

## Staking economics (protocol 3; constants in chain.rs, those of the draft in rules.rs)
- MIN_STAKE 10,000 to be an active validator; anyone can `stake` to join; at most 100 are active (MAX_ACTIVE_VALIDATORS: the ones with the most stake)
- Minimum delegation 1,000 (MIN_DELEGATION)
- Minimum relay fee 1 per transaction (mempool policy; evidence and unjail are free). When more wait than fit, the better paid ones come first; the wallet pays what it takes
- Double-signing (two different prevotes or precommits for one height and round): provable on-chain, so 100% of stake (including unbonding coins) is slashed and the validator is tombstoned forever. Reporter gets 10%, the rest is burned. Nodes detect and report automatically.
- Downtime: jailed + 1% slashed after missing more than 50 of the last 100 blocks (protocol 2 and later; protocol 1 chains keep the old rule of 10 in a row); after 15 blocks the node auto-submits `Unjail`
- Delegator rewards (protocol 2 and later): earned every block through a reward index, collected with `qchain claim` (and automatically when a delegation changes)
- Unstake: coins locked 20 blocks and still slashable (so you can't misbehave and run)
- Block reward: **1,000** per block (`BLOCK_REWARD` in chain.rs), shared between the proposer's own stake and its delegators (minus commission), plus fees
- Supply invariant (checked in selftest): genesis + minted - burned = on-chain total

## Run
    cargo build --release
    cargo test --release              # unit, simulation and scenario tests
    ./target/release/qchain selftest  # offline consensus and attack scenarios
    ./testnet.sh                      # a full live scenario on localhost

### All tests
`bash tests/run-all.sh` runs the checks of a release one after the other (about three hours; its first lines say what it needs) and stops if a test
script is missing from it. One at a time, after `cargo build --release`:

Consensus and network

    ./testnet-byzantine.sh            # 4 processes: kill, halt, restart, late joiner, double-sign
    ./testnet-leader.sh               # a leader signs two different proposals and is slashed
    ./testnet-delegate.sh             # delegation, commission, rewards, shared slashing
    ./testnet-genesis.sh              # a genesis from public keys only: nobody holds anyone else's key
    ./testnet-public.sh               # a stranger joins, stakes and validates
    ./testnet-recovery.sh             # crashes, torn and damaged files, snapshots, --repair-store
    ./testnet-contracts.sh            # contracts live: token, failing call, coins held by a contract
    ./testnet-anchor.sh               # the Bitcoin checkpoint workflow offline; ./anchor-replay.sh: the one published on testnet4
    OLD=<v0.19.2 binary> ./testnet-idle.sh    # 30 s idle blocks, instant wake on a transaction, mixed versions
    sudo python3 tests/net_faults.py          # real packet loss (iptables): 2|2 split, isolation, crash, rolling restart
                                              # (QCHAIN_TRACE_CONSENSUS=1 adds timestamped consensus events to node logs)
    sudo MBIT=4 python3 tests/slow_link.py    # two homes joined by a slow line: load, longest wait for a block, bytes. CLOCK=2.4: clocks apart
    sudo python3 tests/routes.py             # votes go only where they are missing: all connected, only a line left, two votes by one validator
    python3 tests/fees.py                     # more transactions than there is room for: who gets in, who goes, the fee of the moment, replacing one that waits
    python3 tests/evil_relay.py               # a peer that changes blocks on the way (needs: cargo build --release --example evil_relay)
    bash deploy/test-setup.sh                 # the server setup kit: encrypted keys, genesis hash, the unit's command line
    bash tests/wire-proof.sh                  # what is on the wire between two nodes (tests/wire_proof.py), and one changed bit
    sudo python3 tests/abuse.py               # strangers without a coin flood, lie, go slow and fill up places (needs: cargo build --release --examples)
    sudo MANY=50000 python3 tests/many_peers.py   # up to 50,000 addresses, each its own network, flood a node and try to cut a new one off (examples/floodpool)
    python3 tests/proof_economics.py          # rewards, slashing, jailing and supply recomputed to the coin
    python3 tests/proof_anchor.py             # the anchor format against python-bitcoinlib
    HOURS=3 python3 tests/soak.py OUT         # hours of load with kills, pauses and damaged files; all chains executed again after

Storage

    bash tests/storage_crash.sh       # a crash at every commit step (needs: cargo build --release --features failpoints --target-dir target/failpoints)
    bash tests/storage_corrupt.sh     # damaged files: refused or recovered, deep verify, API answers unchanged
    KILLS=40 bash tests/storage_kill_loop.sh  # random SIGKILLs of a live validator, deep verify after each
    bash tests/storage_roles.sh       # validators without indexes finalize; db rebuild makes the indexes again
    bash tests/start_errors.sh       # why a node cannot start: one sentence, the right exit code, nothing changed
    sudo CUTS=90 bash tests/storage_powercut.sh   # simulated power cuts on a custom FUSE file system (Linux; not real hardware): docs/POWER_LOSS.md
    sudo bash tests/disk_full.sh      # a validator whose disk fills up under load, again and again (MODE=--low-memory: with the state on disk)
    bash tests/state_db.sh            # the state also on disk (--state-db, experimental); MODE=--low-memory: only on disk
    python3 tests/backup.py           # backups under load, a lost disk and a safe restore, an old machine still running, older versions, kills
    GB=3 bash tests/backup_big.sh     # a backup of several GB: time and memory of every step
    python3 tests/scrub.py            # stored blocks damaged under a running node: found and taken from other nodes again
    OLD=<v0.20 binary> bash tests/storage_migrate.sh      # v0.20 -> v0.21 layout on a live network, rollback, second migration
    OLD=<v0.19.2 binary> bash tests/legacy_bigchain.sh    # a ~550 MB protocol-2 chain: migrate, verify, export back, on copies

Pages, documents, fuzzing

    bash tests/web_net.sh explorer_ui.py wallet_ui.py     # both pages in headless Chrome against a network it starts
    bash tests/web_net.sh token_ui.py   # tokens in both pages: sending, false names, invented events
    bash tests/web_net.sh wallet_file_ui.py  # the wallet as a file, with a node that lies
    bash tests/web_net.sh shared_ui.py  # a shared wallet used by three people, and a node that lies to one of them
    bash tests/web_net.sh apps_ui.py    # swapping and collections used by two people, a price that moves, and addresses with a typing mistake
    bash tests/web_net.sh about_ui.py   # contracts that describe themselves, as forms in both pages, and one whose words try to be HTML
    bash tests/template.sh              # the project for contract authors builds and passes its tests from an empty folder
    python3 tests/protocol5_live.py     # the draft of protocol 5 on a live network: every leader and every new coin recomputed in Python
    python3 tests/validators_bench.py   # bytes and processor time for each validator with 4 to 30 of them
    QCHAIN_NEW_CHAIN_PROTOCOL=5 ./testnet.sh   # any of the scripts above on a chain of the draft
    bash tests/restart_idle.sh          # payments on a quiet chain after restarts and with the leader off; 40 kills around proposals
    bash tests/source_check.sh          # is a contract on the chain made from this source? contracts/source-check.sh
    OLD=<v0.24.1 binary> bash tests/token_index.sh   # the token index on a chain made by an older version
    python3 tests/wallet_contracts_e2e.py                 # the wallet's Contracts tab, the same way
    python3 tests/docs.py                                 # commands, options, files, constants and versions in the documents against the program
    fuzz/run-all.sh
    QCHAIN_FUZZ_SEEDS=5000 cargo test --release sim_fuzz  # longer consensus simulation

Measurements (docs/BENCHMARKS.md)

    sudo python3 tests/net_bench.py                 # throughput, finality latency, CPU, memory, bandwidth, disk per node
    sudo python3 tests/net_faults_timing.py         # time per height under isolation and crash (round 0 <= 2.5 s, round 1 <= 5.5 s)
    sudo RUNS=8 bash tests/net_faults_repeat.sh     # net_faults.py repeated, with the rounds behind each check B result
    BLOCKS=10000 bash tests/memory_flat.sh          # node memory over a long chain, restart from a snapshot
    ROLE0=rpc bash tests/memory_plateau.sh          # node memory under sustained load, per role
    sudo bash tests/small_memory.sh                 # four validators with 512 MiB of memory each, normal and --low-memory
    cargo run --release --example view_flood        # attack tools of the v0.19.2 review (also sync_probe, dup_nonce; usage in examples/*.rs)

`tests/livenet.py` holds what the newer live tests share. Windows: `windows\backup-test.bat`, `duo-test.bat` (two laptops anywhere in the world),
`state-db-test.bat`, `disk-test.bat`, `migrate-test.bat` (windows/README.txt).

Manual:
    qchain init --dir net --validators 4 --wallets alice,bob,carol --plaintext   # local demo only; keys are encrypted unless --plaintext
    qchain node --dir net --key val0 --listen 127.0.0.1:9100
    qchain node --dir net --key val1 --listen 127.0.0.1:9101 --seeds 127.0.0.1:9100
    ...
    qchain send    --dir net --node 127.0.0.1:9100 --from alice --to bob --amount 1000
    qchain balance --dir net --node 127.0.0.1:9101 --who bob
    qchain status  --dir net --node 127.0.0.1:9102
    qchain attack  --dir net --node 127.0.0.1:9100
    qchain stake      --dir net --node 127.0.0.1:9100 --from dave --amount 150000
    qchain node       --dir net --key dave --listen 127.0.0.1:9104 --peers 127.0.0.1:9100
    qchain validators --dir net --node 127.0.0.1:9100
    qchain unstake    --dir net --node 127.0.0.1:9100 --from dave --amount 50000
    qchain equivocate --dir net --node 127.0.0.1:9100 --key val3   # demo: get slashed

## Two ways to run a node

| | Normal (the default) | `qchain node --low-memory ...` |
|---|---|---|
| For | validators with enough memory; the fastest | small servers and a large state |
| Accounts, contract storage and code | in memory | on disk, read when needed and checked up to the state root |
| Memory for 1M accounts / 1M contract entries, without caches | 731 / 424 MiB | 78 / 78 MiB |
| Status | the usual way, tested longest (still an unaudited prototype) | **experimental, off by default**, protocol 3 only |

Both follow the same rules and work together in one network; a node can change from one to the other at any start. In a test each
of four validators had 512 MiB in all, with 380,000 accounts and under load: both ways ran (`tests/small_memory.sh`). Not tried yet:
a real rented server. Do not use `--low-memory` for a validator of a chain where strangers can deploy contracts: a
block full of storage reads can take it seconds (AUDIT_PREP O26). It stays off by default until that is solved and its tests are complete.

## Protocol specification

`docs/PROTOCOL_SPEC.md`: encoding, transactions, state transition, block validity, consensus, handshake, storage, anchoring and constants, for auditors and for anyone writing another client. `docs/test-vectors.json` holds conformance vectors; the Rust code reproduces them and `wallet-src/vectors_check.mjs` recomputes them from the spec with independent JavaScript libraries (`cd wallet-src && node vectors_check.mjs`).

## Fuzzing

Nine libFuzzer targets in `fuzz/` attack what the node reads from outside: block/transaction/message
decoding, Bitcoin SPV proofs, anchor parsing, the state machine (supply and staking invariants), the
encrypted P2P handshake, stored block records, the state on disk, backup files, and smart contracts (arbitrary WebAssembly and call sequences).
The longest run was about 187 million executions of the first five without a crash (v0.17); short runs of all nine precede each release. Two targets
found a bug on their first run, both fixed before release. Hours, not the days an auditor would run: details and limits in docs/AUDIT_PREP.md. Run them with `fuzz/run-all.sh` (needs `cargo install cargo-fuzz`; on stable Rust the
script sets `RUSTC_BOOTSTRAP=1`).

## Files
- crypto.rs: ML-DSA keys, SHA3, bounded decoder for untrusted bytes
- chain.rs: accounts, txs, blocks, validation, finality certificates
- vm.rs: smart contracts (WebAssembly interpreter setup, host functions, gas, receipts)
- p2p.rs: PQ handshake + encrypted framed transport, wire messages
- consensus.rs: pure Tendermint-style state machine (rules, locking, rounds); consensus/tests.rs: adversarial simulation
- anchor.rs: Bitcoin checkpoint payload, tx parser, checkpoint file loader
- spv.rs: Bitcoin confirmation proofs (txid, BIP37 merkle proof, header chain, proof-of-work)
- node.rs: validator adapter (signing, persistence before voting, timers, gossip), mempool, sync, disk storage
- client.rs: wallet/ops CLI + hostile-client attack suite
- compact.rs, relay.rs, outbox.rs, here.rs, routes.rs: what nodes send each other, and how little of it twice
- tokens.rs: what the API says about tokens
- about.rs, local.rs: what a contract says about itself; a chain in memory for contract tests
- store.rs, blocklog.rs, dbtool.rs: blocks on disk, the database of positions and indexes, `qchain db ...`
- backup.rs, scrub.rs: backup and restore, and the check of old blocks
- statedb.rs and others: the state on disk (`--state-db`, `--low-memory`, experimental)
- api.rs, explorer.html, wallet.html, web/: HTTP API and the two pages
- every file, with what it is for: docs/ARCHITECTURE.md
- windows/: scripts for running a node and testnet on Windows (setup, update, persistent testnet, backup, demo contracts, tests, Cloudflare link); see windows/README.txt

## Known gaps (next steps)
What comes next, contracts included: docs/ROADMAP.md
Full internal pre-audit review, fixed and open findings: docs/AUDIT_PREP.md
- `init --validators N` generates every genesis key on one machine (testnet only); use `init --pubkeys` so each operator keeps their own key
- Validator set capped at 100; protocol-1 chains still pay delegators one by one each block (protocol 2 and later use a reward index)
- Anchors are published manually; one is on Bitcoin testnet4, none on mainnet. Confirmation is checked by SPV proof (see above), not by a full Bitcoin node
- Contracts (protocol 3): gas table benchmarked on two machines only, a cloud machine and a laptop; calls are about 2x too cheap on the laptop, and reads of a large state on disk far too cheap (AUDIT_PREP O11, O26)
- Consensus: lock violations (amnesia) are not slashable; large validator sets need vote aggregation (full list in docs/SECURITY.md)
- Blocks are capped at 1,000 txs by consensus (honest leaders propose at most 300). Most load and fault tests ran all validators on one 2-core machine; two ran between two laptops in two homes, 16 and 18 minutes long (docs/BENCHMARKS.md)
- By default the state is in memory and grows with accounts and contracts (`--low-memory` is experimental; docs/STORAGE.md); vote bandwidth grows with validators² (AUDIT_PREP.md O16, O17)
- The running laptop testnet has one operator; the path to an independently operated testnet is docs/TESTNET_PLAN.md
- Signatures are still 3.3 KB each; see COMPRESSION.md (votes now stored once; next ML-DSA-44, Falcon, then STARK aggregation)

## Browser wallet

Every node started with `--http` serves a wallet at `/wallet` (the explorer links to it). Whoever runs that node could change the page, and it handles your keys. So for a node that is not yours take the same
wallet as a file: `wallet/qchain-wallet.html` (or write it with `qchain wallet-file`, which also prints its SHA-256). Open it from your disk and give it the address of a node.

- The key is made in the browser (ML-DSA-65), shown as 24 recovery words, and stored encrypted
  (PBKDF2 + AES-GCM) in that browser. The server never sees it; it only receives signed transactions (`POST /api/tx`).
- Send, stake/unstake, delegate/undelegate/claim rewards, faucet, balance, activity, address as a QR code. Every transaction is shown before it is signed;
  the wallet locks itself after 15 minutes. Laid out for phone widths too (tested in Chrome only).
- Contracts tab: read a contract for free, call it, deploy a `.wasm` (optionally upgradeable), and, as its admin, upgrade its code, hand the admin role to another address or give it up for good. `tests/wallet_contracts_e2e.py` drives all of this in headless Chrome against a live 4-node network.
- The signing code is JavaScript (`wallet-src/`, `@noble/post-quantum`); `src/wallet.js` is its bundle
  (`cd wallet-src && npm i && npm run build`). It signs exactly like the Rust code: `wallet-src/interop.mjs`
  checks a JS-signed transaction against a running node.
- Testnet only, unaudited. The recovery phrase is the only backup.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
The dependencies keep their own licenses.
