# qchain: post-quantum proof-of-stake L1 prototype (v0.23.1)

> Research prototype. **Not audited, not production-ready.** Read `docs/SECURITY.md` for assumptions and known limitations before relying on anything here.

Built by Ali ([@alishaikh909090](https://github.com/alishaikh909090)). Contact: gamingtheaa9@gmail.com. Pitch deck on request.

Docs: [`docs/WHITEPAPER.md`](docs/WHITEPAPER.md) (design) · [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) · [`docs/SECURITY.md`](docs/SECURITY.md) · [`docs/CRYPTO_PROOF.md`](docs/CRYPTO_PROOF.md) (NIST test vectors) · [`docs/RELEASE_NOTES.md`](docs/RELEASE_NOTES.md) · [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) · [`docs/STORAGE.md`](docs/STORAGE.md) · [`docs/POWER_LOSS.md`](docs/POWER_LOSS.md) · [`docs/TESTNET_PLAN.md`](docs/TESTNET_PLAN.md) · [`DEPLOY.md`](DEPLOY.md)

| Layer | Choice | Why |
|---|---|---|
| Wallet/validator signatures | ML-DSA-65 (FIPS 204) | lattice-based; no known quantum attack |
| Hashing / addresses | SHA3-256 | Grover only halves security, so 128-bit remains |
| P2P key exchange | ML-KEM-768 (FIPS 203) + X25519 hybrid | attacker must break both |
| P2P encryption | ChaCha20-Poly1305 | 256-bit key, tamper-evident |
| Consensus | Tendermint-style BFT (propose / prevote / precommit, locking, rounds); >2/3 of staked coins = final | no reorgs; halts instead of forking while <1/3 of stake is faulty. Tested by simulation + live multi-process runs, not audited |
| Sybil resistance | Proof-of-stake, stake-weighted voting and leader choice | attacking costs real coins |

## Smart contracts (v0.18, protocol 3)
Programs that live on the chain, written in Rust and compiled to WebAssembly. Every validator runs them
in the same metered interpreter, so their results are final like any transfer.
- Write: `contracts/` has the SDK and four examples (counter, token, a piggy bank that holds real coins, a token faucet that calls the token); guide in `contracts/README.md`
- Contracts call contracts: the callee sees the caller as sender, a failed callee is undone on its own, no re-entrancy, at most 8 deep
- Upgrades: immutable by default; a contract deployed with an admin can get new code (same address, storage and coins, optional `migrate`), and the admin role can be handed over or given up for good (`qchain upgrade`, `qchain set-admin`)
- Use: `qchain deploy`, `qchain call`, `qchain view` (free read), the wallet's Contracts tab, or the HTTP API (`/api/contract`, `/api/receipt`, `/api/view`); the explorer shows each contract's code, storage and calls
- Gas: fee ≥ 1 coin per 1,000,000 gas, at most 20 M per transaction and 100 M per block; a failing call pays its fee and changes nothing else
- Deterministic by construction: pinned interpreter (wasmi 2.0.6), eager compilation, no floating point, 1 MiB memory, receipts in the state root (rules in `docs/PROTOCOL_SPEC.md` §16)
- State root (protocol 3): Merkle trees over every growing map, so a block costs hashing for what it changed, not for the whole state (1,000,000 accounts: 5 ms per block instead of 175 ms)
- `./testnet-contracts.sh` runs it live on 4 validators. Upgrades by an admin (v0.19.0), or immutable. Not yet: an outside review of the gas table

## Public testnet features (since v0.5)
- Peer discovery: give a node one `--seeds` address; it learns and dials the rest, and remembers peers across restarts
- DoS limits: inbound connection cap, per-peer rate limit with identity ban, bounded send queues, per-sender mempool cap
- `qchain keygen` (key never leaves your machine), `qchain fetch-genesis`, HTTP API + web explorer + faucet (`--http`, `--faucet`)
- `./testnet-public.sh` rehearses a stranger joining; see DEPLOY.md for real servers
- `./testnet-leader.sh`: a leader signs two different proposals and is slashed
- `deploy/test-setup.sh`: rehearses the server setup kit (`deploy/setup-node.sh`, encrypted keys, systemd unit)

## Bitcoin anchoring (since v0.5)
Closes the long-range attack: old validators who unstaked could secretly sign a forged history that a new node can't tell apart. Bitcoin's hash-based proof-of-work gives an independent record of the real one.
- `qchain checkpoint` prints a 48-byte OP_RETURN payload (`QCH2 | chain id | height | block hash`) every 10 blocks, with the bitcoin-cli commands to publish it. The chain id stops an anchor from one network being replayed for another.
- `qchain verify-anchor --txhex <raw bitcoin tx>` strictly parses the transaction and compares its anchor with a node's history (MATCH / MISMATCH; wrong chain id refused).
- **Confirmation proof (SPV, v0.14):** add `--proof <merkle proof> --headers <file> --network mainnet|testnet|signet|regtest` and qchain itself checks that the transaction is buried in Bitcoin: txid (witness stripped) in a BIP37 merkle proof (`gettxoutproof` / mempool.space format), matching the block header, followed by linked headers with valid proof-of-work, at least `--min-confirmations` (default 6) and, on mainnet, at least 2^80 expected hashes of work (`--min-work-log2`). The proof source is not trusted. `./anchor-proof.sh <txid> <network>` fetches the inputs.
- Put `<height> <hash>` lines in `<dir>/checkpoints.txt`: the node then refuses any block that conflicts with them (proved in `selftest`: a fully-signed forged history is accepted without a checkpoint, refused with one). A malformed or conflicting file aborts start-up.
- **Live on public Bitcoin testnet4 (Dec 14, 2026):** block 30 of the qchain anchor-demo network (`dd2df45d…b082d1`) is in transaction [`fff94e32…348c`](https://blockstream.info/testnet4/tx/fff94e32222ce79e5a11000527d91dc59c736aed320c4b8d1eb4775d82c0348c), Bitcoin testnet4 block 166456. `./anchor-replay.sh` replays that qchain network in a fresh node and checks the transaction and its SPV proof against it (proof and headers in `docs/anchor-testnet4/`): MATCH, 12 confirmations.
- **Implemented:** payload, parser, content verification, SPV confirmation proofs, checkpoint enforcement, one checkpoint published on testnet4. **Not done yet:** mainnet, automatic publication. SPV proves work, not that the headers are on Bitcoin's best chain; on test networks it proves the format only. `./testnet-anchor.sh` runs the whole workflow offline, with the proof built by an independent Python encoder (`tools/regtest_proof.py`).

## Staking economics (constants in chain.rs)
- MIN_STAKE 10,000 to be an active validator; anyone can `stake` to join; at most 100 are active (MAX_ACTIVE_VALIDATORS: the ones with the most stake)
- Minimum delegation 1,000 (MIN_DELEGATION)
- Minimum relay fee 1 per transaction (mempool policy; evidence and unjail are free)
- Double-signing (two different prevotes or precommits for one height and round): provable on-chain, so 100% of stake (including unbonding coins) is slashed and the validator is tombstoned forever. Reporter gets 10%, the rest is burned. Nodes detect and report automatically.
- Downtime: jailed + 1% slashed after missing more than 50 of the last 100 blocks (protocol 2; chains from before v0.17 keep the old rule of 10 in a row); after 15 blocks the node auto-submits `Unjail`
- Delegator rewards (protocol 2): earned every block through a reward index, collected with `qchain claim` (and automatically when a delegation changes)
- Unstake: coins locked 20 blocks and still slashable (so you can't misbehave and run)
- Block reward: **1,000** per block (`BLOCK_REWARD` in chain.rs), shared between the proposer's own stake and its delegators (minus commission), plus fees. (Earlier READMEs said 100; the code has always minted 1,000 and v0.13 corrects the documentation, see docs/WHITEPAPER.md §5.)
- Supply invariant (checked in selftest): genesis + minted - burned = on-chain total

## Run
    cargo build --release
    cargo fmt --check && cargo check && cargo test          # unit, simulation and scenario tests
    ./testnet.sh                      # full live scenario on localhost
    ./testnet-byzantine.sh            # 4 independent processes: kill, halt, restart, late joiner, double-sign
    ./testnet-contracts.sh            # smart contracts live: token, failing call, coins held by a contract
    ./testnet-recovery.sh             # crashes, torn and damaged files, snapshots, --repair-store
    bash tests/storage_crash.sh       # crash injection at every commit step (needs: cargo build --release --features failpoints --target-dir target/failpoints)
    OLD=<v0.20 binary> bash tests/storage_migrate.sh   # rolling v0.20 -> v0.21 migration of a live network, rollback, second migration
    bash tests/storage_corrupt.sh     # 8 kinds of file damage: refused or recovered, deep verify, API answers unchanged
    KILLS=40 bash tests/storage_kill_loop.sh   # random SIGKILLs of a live validator, deep verify after each
    MODE=--low-memory bash tests/state_db.sh  # the same with the accounts on disk only (--low-memory, experimental)
    bash tests/state_db.sh            # state also on disk (--state-db, experimental): live network, contracts, restarts, kills, deep verify
    bash tests/storage_roles.sh       # validators without indexes finalize; db rebuild reproduces the indexes
    OLD=<v0.19.2 binary> bash tests/legacy_bigchain.sh   # ~550 MB protocol-2 chain: migrate, verify, export back, on copies
    sudo bash tests/small_memory.sh           # four validators with 512 MiB of memory each, normal and --low-memory
    sudo MODE=--low-memory bash tests/disk_full.sh  # a validator whose disk fills up under load, again and again
    HOURS=3 python3 tests/soak.py OUT          # hours of load with kills, pauses and damaged files; all chains re-executed after
    sudo CUTS=90 bash tests/storage_powercut.sh   # simulated power cuts on a custom FUSE fs (Linux only; not real hardware): docs/POWER_LOSS.md
    ROLE0=rpc bash tests/memory_plateau.sh   # node memory under sustained load, per role
    python3 tests/backup.py                    # backups under load, a lost disk and a safe restore (and what happens without the wait), kills
    GB=3 bash tests/backup_big.sh              # a backup of several GB: time and memory of every step
    python3 tests/scrub.py                     # stored blocks damaged under a running node: found and taken from other nodes again
    windows\migrate-test.bat          # Windows: migration test on copies of the laptop's chain folders
    windows\backup.bat                # Windows: backup of the laptop chains, each executed again from genesis
    windows\disk-test.bat             # Windows: how long a block waits for its state on this disk, then state-db-test
    sudo MBIT=4 python3 tests/slow_link.py     # two homes joined by a slow line (two network namespaces): load, longest wait for a block, bytes
    API=http://127.0.0.1:8080 python3 tests/wallet_ui.py   # the wallet page in headless Chrome against a running node with a faucet
    API=http://127.0.0.1:8080 python3 tests/explorer_ui.py # the explorer, the same way; the chain needs a few payments and a contract call
    python3 tests/evil_relay.py                # a peer that changes blocks on the way (needs: cargo build --release --example evil_relay)
    windows\duo-test.bat              # two laptops anywhere in the world, two validators each, over a Cloudflare quick tunnel
    windows\state-db-test.bat         # Windows: --state-db on a new local test chain, with kills and a benchmark
    qchain db verify --dir <dir> --key <key> [--deep]  # check a stopped node's files (also: db migrate, export-legacy, rebuild)
    OLD=<v0.19.2 binary> ./testnet-idle.sh   # 30 s idle blocks, instant wake on a tx, mixed v0.19.2 network
    BLOCKS=10000 bash tests/memory_flat.sh   # node memory over a long chain, restart from a snapshot
    sudo python3 tests/net_faults.py  # real packet loss (iptables): 2|2 split, isolation, crash, rolling restart
                                      # (QCHAIN_TRACE_CONSENSUS=1 adds timestamped consensus events to node logs)
    sudo python3 tests/net_faults_timing.py   # time per height under isolation and crash (round 0 <= 2.5 s, round 1 <= 5.5 s)
    sudo RUNS=8 bash tests/net_faults_repeat.sh   # net_faults.py repeated, with the rounds behind each check B result
    sudo python3 tests/net_bench.py   # throughput, finality latency, CPU, memory, bandwidth, disk per node
    python3 tests/wallet_contracts_e2e.py   # browser wallet's Contracts tab in headless Chrome
    cargo run --release --example view_flood   # attack tools from the v0.19.2 review (also sync_probe, dup_nonce;
                                               # usage in examples/*.rs, findings in docs/AUDIT_PREP.md F26-F32)
    ./target/release/qchain selftest  # offline consensus/attack test
    QCHAIN_FUZZ_SEEDS=5000 cargo test --release sim_fuzz   # longer consensus fuzz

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

Eight libFuzzer targets in `fuzz/` attack everything the node reads from outside: block/transaction/message
decoding, Bitcoin SPV proofs, anchor parsing, the state machine (supply and staking invariants), the
encrypted P2P handshake, stored block records, the state on disk, and smart contracts (arbitrary WebAssembly and call sequences). About 187 million
executions, 0 crashes (Dec 2026; details and limits in docs/AUDIT_PREP.md). Run them with `fuzz/run-all.sh` (needs `cargo install cargo-fuzz`; on stable Rust the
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
- windows/: scripts for running a node and testnet on Windows (setup, update, persistent testnet, demo contracts, gas benchmark, load test, Cloudflare link); see windows/README.txt

## Known gaps (next steps)
What comes next, contracts included: docs/ROADMAP.md
Full internal pre-audit review, fixed and open findings: docs/AUDIT_PREP.md
- `init --validators N` generates every genesis key on one machine (testnet only); use `init --pubkeys` so each operator keeps their own key
- Validator set capped at 100; protocol-1 chains still pay delegators one by one each block (protocol 2 and later use a reward index)
- Anchors are published manually; one is on Bitcoin testnet4, none on mainnet. Confirmation is checked by SPV proof (see above), not by a full Bitcoin node
- Contracts (protocol 3): gas table benchmarked on one machine only
- Consensus: lock violations (amnesia) are not slashable; large validator sets need vote aggregation (full list in docs/SECURITY.md)
- Blocks are capped at 1,000 txs by consensus (honest leaders propose at most 300). Most load and fault tests ran all validators on one 2-core machine; one ran between two laptops in two countries (docs/BENCHMARKS.md)
- By default the state is in memory and grows with accounts and contracts (`--low-memory` is experimental; docs/STORAGE.md); vote bandwidth grows with validators² (AUDIT_PREP.md O16, O17)
- The running laptop testnet has one operator; the path to an independently operated testnet is docs/TESTNET_PLAN.md
- Signatures are still 3.3 KB each; see COMPRESSION.md (votes now stored once; next ML-DSA-44, Falcon, then STARK aggregation)


## Browser wallet

Every node started with `--http` serves a wallet at `/wallet` (the explorer links to it).

- The key is made in the browser (ML-DSA-65), shown as 24 recovery words, and stored encrypted
  (PBKDF2 + AES-GCM) in that browser. The server never sees it; it only receives signed transactions (`POST /api/tx`).
- Send, stake/unstake, delegate/undelegate/claim rewards, faucet, balance, activity. Works on mobile.
- Contracts tab: read a contract for free, call it, deploy a `.wasm` (optionally upgradeable), and, as its admin, upgrade its code, hand the admin role to another address or give it up for good. `tests/wallet_contracts_e2e.py` drives all of this in headless Chrome against a live 4-node network.
- The signing code is JavaScript (`wallet-src/`, `@noble/post-quantum`); `src/wallet.js` is its bundle
  (`cd wallet-src && npm i && npm run build`). It signs exactly like the Rust code: `wallet-src/interop.mjs`
  checks a JS-signed transaction against a running node.
- Testnet only, unaudited. The recovery phrase is the only backup.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
The dependencies keep their own licenses.
