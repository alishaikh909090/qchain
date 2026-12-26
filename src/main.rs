//! qchain — post-quantum L1 blockchain prototype.

use qchain::{client, demo, node};

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "qchain",
    version,
    about = "Post-quantum proof-of-stake blockchain: ML-DSA signatures, ML-KEM transport, BFT finality, slashing"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum DbCmd {
    /// Convert a v0.20 node directory (blocks.bin) to this layout: copies, re-executes and checks
    /// every block, keeps the old files in legacy-v0.20/
    Migrate {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
        #[arg(long, default_value = "rpc", value_parser = ["validator", "rpc"])]
        role: String,
    },
    /// Check every stored block (checksum, height, links), the database and tip.bin, and look for
    /// duplicate transactions; --deep also re-executes the chain from genesis. Exit 1 on problems.
    Verify {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
        #[arg(long)]
        deep: bool,
    },
    /// Rollback: write blocks.bin from the block log so a v0.20 or v0.19.2 binary can run here
    ExportLegacy {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
    },
    /// Write every finalized block to one file. Works while the node runs. Holds no keys
    Backup {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
        /// the file to write; never overwritten
        #[arg(long)]
        out: PathBuf,
    },
    /// Read a backup completely and check it; --deep also executes every block from genesis
    CheckBackup {
        file: PathBuf,
        #[arg(long)]
        deep: bool,
    },
    /// Make a node directory from a backup, executing every block. A validator then signs nothing until
    /// the network has finalized a block made after the restore
    Restore {
        #[arg(long)]
        from: PathBuf,
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
        #[arg(long, default_value = "rpc", value_parser = ["validator", "rpc"])]
        role: String,
        /// Only when a whole network goes back to a backup and nobody else is left to finalize blocks. A validator
        /// that signed anything after the backup can lose its whole stake
        #[arg(long)]
        sign_at_once: bool,
    },
    /// Set state.redb aside and rebuild it from the block log (the next start rebuilds indexes)
    Rebuild {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        key: String,
    },
}

#[derive(Subcommand)]
enum Cmd {
    /// Create genesis + keys for a new network
    Init {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long, default_value_t = 4)]
        validators: usize,
        #[arg(long, value_delimiter = ',', default_value = "alice,bob,carol")]
        wallets: Vec<String>,
        #[arg(long, default_value_t = 7777)]
        chain_id: u32,
        /// genesis validators' PUBLIC key files (from `keygen`, comma separated); each operator keeps their own private key
        #[arg(long, value_delimiter = ',')]
        pubkeys: Vec<PathBuf>,
        /// (default, kept for old scripts) encrypt every generated key file; passphrase from QCHAIN_PASSPHRASE[_FILE]
        #[arg(long, conflicts_with = "plaintext")]
        encrypt: bool,
        /// write key files UNENCRYPTED (throwaway local test networks only)
        #[arg(long)]
        plaintext: bool,
        /// rule set for the new chain: 3 (contracts), 2 (reward index, no contracts), 1 (chains made up to v0.16) or 5 (DRAFT: its rules can still change, and a chain made with it may then stop working)
        #[arg(long)]
        protocol: Option<u32>,
    },
    /// Run a validator node
    Node {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        /// key name in <dir>/keys (val0.., or any wallet that staked)
        #[arg(long)]
        key: String,
        #[arg(long)]
        listen: String,
        /// public address other nodes should dial (ip:port); default = --listen
        #[arg(long)]
        external: Option<String>,
        /// seed nodes to bootstrap from (ip:port, comma separated); more peers are discovered
        #[arg(long, alias = "peers", value_delimiter = ',')]
        seeds: Vec<String>,
        /// serve explorer + JSON API here, e.g. 0.0.0.0:8080
        #[arg(long)]
        http: Option<String>,
        /// key name whose coins this node hands out through the faucet
        #[arg(long)]
        faucet: Option<String>,
        /// re-execute and re-verify every stored block from genesis at start, ignoring the node's
        /// own state snapshot (slower; the snapshot is checked against the stored block anyway)
        #[arg(long)]
        verify_all: bool,
        /// save a state snapshot every this many blocks, for a fast restart (0 = never)
        #[arg(long, default_value_t = qchain::node::SNAPSHOT_EVERY)]
        snapshot_every: u64,
        /// most MiB of blocks kept in memory; older blocks are read back from disk. Not the node's
        /// total memory: the database has its own cache (--db-cache-mb)
        #[arg(long, default_value_t = qchain::node::BLOCK_CACHE_MB as u64, value_parser = clap::value_parser!(u64).range(4..=65536))]
        block_cache_mb: u64,
        /// MiB of the database's own page cache (state.redb), separate from --block-cache-mb:
        /// memory in steady state is about block cache + database cache + network queues
        #[arg(long, env = "QCHAIN_DB_CACHE_MB", default_value_t = qchain::store::DB_CACHE_MB as u64, value_parser = clap::value_parser!(u64).range(4..=65536))]
        db_cache_mb: u64,
        /// if stored blocks fail verification at start, set them aside in quarantine/ and re-sync
        /// them from peers (without it the node refuses to start and says why)
        #[arg(long)]
        repair_store: bool,
        /// least time between blocks, in milliseconds (node policy)
        #[arg(long, env = "QCHAIN_BLOCK_TIME_MS", default_value_t = qchain::node::BLOCK_TIME_MS, value_parser = clap::value_parser!(u64).range(100..=60_000))]
        block_time_ms: u64,
        /// with no pending transactions, wait this long before an empty block, in milliseconds
        /// (node policy; a transaction arriving ends the wait at once)
        #[arg(long, env = "QCHAIN_IDLE_BLOCK_MS", default_value_t = qchain::node::IDLE_BLOCK_MS, value_parser = clap::value_parser!(u64).range(100..=600_000))]
        idle_block_ms: u64,
        /// most pending transactions to keep; when there are more, the one that pays least for what it asks goes
        #[arg(long, env = "QCHAIN_MEMPOOL", default_value_t = qchain::node::MEMPOOL_MAX as u64, value_parser = clap::value_parser!(u64).range(100..=1_000_000))]
        mempool: u64,
        /// storage role: "rpc" keeps transaction, account-history and receipt indexes (the default
        /// for a new directory), "validator" keeps only what consensus needs; default: as recorded
        #[arg(long, value_parser = ["validator", "rpc"])]
        role: Option<String>,
        /// also keep the state on disk and compare its root with the state in memory at every
        /// block (docs/STORAGE.md, Phase 2; experimental, protocol 3 chains only, uses more disk)
        #[arg(long, env = "QCHAIN_STATE_DB", value_parser = clap::builder::BoolishValueParser::new())]
        state_db: bool,
        /// keep accounts, contract storage and code on disk only and read them when needed (implies
        /// --state-db; experimental, protocol 3 chains only, slower)
        #[arg(long, env = "QCHAIN_LOW_MEMORY", value_parser = clap::builder::BoolishValueParser::new())]
        low_memory: bool,
        /// with --low-memory: most MiB of checked state records kept in memory
        #[arg(long, env = "QCHAIN_STATE_CACHE_MB", default_value_t = qchain::statedb::STATE_CACHE_MB as u64, value_parser = clap::value_parser!(u64).range(4..=65536))]
        state_cache_mb: u64,
        /// read all stored blocks this often, while the node runs, to find what has gone bad on disk; a bad
        /// block is taken from another node again (hours between the starts of two passes; 0 = never)
        #[arg(long, env = "QCHAIN_SCRUB_HOURS", default_value_t = 168.0)]
        scrub_hours: f64,
        /// how fast to read for --scrub-hours, in MB per second
        #[arg(long, env = "QCHAIN_SCRUB_MB_S", default_value_t = 4.0)]
        scrub_mb_s: f64,
    },
    /// Tools for a node's directory: check, back up, restore, convert (docs/STORAGE.md). The node must be stopped, except for `backup`
    Db {
        #[command(subcommand)]
        action: DbCmd,
        /// MiB of the database's own page cache while the tool runs (as the node's --db-cache-mb)
        #[arg(long, global = true, env = "QCHAIN_DB_CACHE_MB", default_value_t = qchain::store::DB_CACHE_MB as u64, value_parser = clap::value_parser!(u64).range(4..=65536))]
        db_cache_mb: u64,
    },
    /// Create your own key on this machine (never leaves it) and print your address
    Keygen {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        name: String,
        /// (default, kept for old scripts) encrypt the key file; passphrase from QCHAIN_PASSPHRASE[_FILE]
        #[arg(long, conflicts_with = "plaintext")]
        encrypt: bool,
        /// write the key file UNENCRYPTED (throwaway local test networks only)
        #[arg(long)]
        plaintext: bool,
    },
    /// Encrypt an existing plain key file in place (passphrase from QCHAIN_PASSPHRASE[_FILE])
    EncryptKey {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Download genesis.bin from a public node's HTTP API
    FetchGenesis {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        /// e.g. 203.0.113.5:8080
        #[arg(long)]
        http: String,
        /// SHA3-256 of genesis.bin as published by the network's operators (64 hex characters).
        /// The download is plain HTTP: without this, whoever answers can hand you another chain.
        #[arg(long)]
        sha3: Option<String>,
    },
    /// Send coins and wait for finality
    Send {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        /// in coins, with a point if there is a part ("2.5", from protocol 5 on)
        #[arg(long)]
        amount: String,
        /// in coins; without it, the least that nodes ask for
        #[arg(long)]
        fee: Option<String>,
    },
    /// Write the wallet page as one file that asks for the node to use, so that no node can change the page that handles your keys
    WalletFile {
        #[arg(long, default_value = "qchain-wallet.html")]
        out: PathBuf,
    },
    /// Query a balance (wallet name or hex address)
    Balance {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        who: String,
    },
    /// Node status
    Status {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
    },
    /// Run hostile-client attacks against a live node
    Attack {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
    },
    /// Bond coins to become / grow a validator
    Stake {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        amount: String,
    },
    /// Start unbonding stake
    Unstake {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        amount: String,
    },
    /// Bond coins behind a validator (earn rewards, share its slashing risk)
    Delegate {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        /// validator key name or hex address
        #[arg(long)]
        validator: String,
        #[arg(long)]
        amount: String,
    },
    /// Start unbonding a delegation
    Undelegate {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        validator: String,
        #[arg(long)]
        amount: String,
    },
    /// Load test: fund fresh wallets from one wallet, then stream N transfers and time finality
    Loadtest {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        /// wallet that pays for the test (e.g. the faucet)
        #[arg(long)]
        from: String,
        /// number of transfers
        #[arg(long, default_value_t = 100_000)]
        txs: usize,
        #[arg(long, default_value_t = 8)]
        conns: usize,
    },
    /// Delegators (protocol 2): collect the rewards your delegation has earned
    Claim {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        validator: String,
    },
    /// Contracts (protocol 3): deploy a WebAssembly contract (see contracts/README.md)
    Deploy {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        /// the contract's .wasm file
        #[arg(long)]
        wasm: PathBuf,
        /// input for the contract's `init`: u64:N, addr:<hex|wallet>, str:TEXT or hex:BYTES (repeatable, concatenated)
        #[arg(long = "arg")]
        args: Vec<String>,
        /// gas to buy (1,000,000 for a coin); without it, enough for a file of this size
        #[arg(long)]
        gas: Option<u64>,
        /// remember the address as <dir>/contracts/<NAME> (then use --contract NAME)
        #[arg(long)]
        name: Option<String>,
        /// let this wallet (name or hex) replace the code later; without it nobody ever can
        #[arg(long)]
        admin: Option<String>,
    },
    /// Contracts: replace a contract's code, keeping its storage (only its admin can)
    Upgrade {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        contract: String,
        /// the new .wasm file
        #[arg(long)]
        wasm: PathBuf,
        /// input for the new code's `migrate` (same forms as for call)
        #[arg(long = "arg")]
        args: Vec<String>,
        /// as for deploy
        #[arg(long)]
        gas: Option<u64>,
    },
    /// Contracts: give the admin role to another wallet, or "none" to make the contract immutable
    SetAdmin {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        contract: String,
        /// wallet name, 64-hex address, or none
        #[arg(long)]
        admin: String,
    },
    /// Contracts: call a method (changes state; costs gas)
    Call {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        /// contract address (hex) or a name saved by `deploy --name`
        #[arg(long)]
        contract: String,
        #[arg(long)]
        method: String,
        /// u64:N, coins:N, addr:<hex|wallet>, str:TEXT or hex:BYTES (repeatable, concatenated)
        #[arg(long = "arg")]
        args: Vec<String>,
        /// coins to send with the call
        #[arg(long, default_value = "0")]
        amount: String,
        /// gas to buy; without it, enough for a contract that calls two others (2,000,000, from protocol 5 on 4,000,000)
        #[arg(long)]
        gas: Option<u64>,
    },
    /// Contracts: read-only call (free, nothing changes)
    View {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        contract: String,
        #[arg(long)]
        method: String,
        #[arg(long = "arg")]
        args: Vec<String>,
        /// address the contract sees as the caller (wallet name or hex; default all zeros)
        #[arg(long)]
        caller: Option<String>,
    },
    /// Contracts: show and check what a .wasm file says about its methods (contracts/ABOUT.md)
    About {
        /// the contract's .wasm file
        #[arg(long)]
        wasm: PathBuf,
    },
    /// Validators: set your commission in basis points (1000 = 10%, max 5000)
    Commission {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        bps: u64,
    },
    /// Show validator set, stake, jail/slash status, unbonding
    Validators {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
    },
    /// Make a validator key double-sign (to demonstrate slashing)
    Equivocate {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        #[arg(long)]
        key: String,
        /// sign two different PROPOSALS as round leader instead of two prevotes
        #[arg(long)]
        proposal: bool,
        /// send the second one to this node instead: then no node sees both until they tell each other
        #[arg(long)]
        other: Option<String>,
    },
    /// Throughput benchmark: pre-sign many transfers, submit them over several connections, time finality
    Bench {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        /// wallet name prefix (keys/<prefix>1.seed ...)
        #[arg(long, default_value = "u")]
        prefix: String,
        /// number of sending wallets
        #[arg(long, default_value_t = 200)]
        senders: usize,
        /// transfers per wallet (nonce-chained, at most 64)
        #[arg(long, default_value_t = 10)]
        per_sender: usize,
        /// parallel client connections
        #[arg(long, default_value_t = 8)]
        conns: usize,
    },
    /// Flood a node with requests to test its rate limiting
    Flood {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
    },
    /// Print the latest Bitcoin-anchor payload (OP_RETURN data) for this chain
    Checkpoint {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
    },
    /// Check a raw Bitcoin transaction (hex) against this chain's history
    VerifyAnchor {
        #[arg(long, default_value = "net")]
        dir: PathBuf,
        #[arg(long)]
        node: String,
        /// raw transaction hex (bitcoin-cli getrawtransaction <txid>)
        #[arg(long)]
        txhex: String,
        /// SPV proof that the transaction is in a Bitcoin block: hex from
        /// `bitcoin-cli gettxoutproof '["<txid>"]'` or mempool.space /api/tx/<txid>/merkleblock-proof
        /// (or @file holding that hex)
        #[arg(long)]
        proof: Option<String>,
        /// file of 80-byte block headers in hex, oldest first, starting with the block in the proof
        /// (anchor-proof.sh builds it); needed with --proof
        #[arg(long)]
        headers: Option<PathBuf>,
        /// bitcoin network the proof is from: mainnet, testnet (3 or 4), signet, regtest
        #[arg(long, default_value = "mainnet")]
        network: String,
        /// confirmations required (the proof's block counts as 1)
        #[arg(long, default_value_t = 6)]
        min_confirmations: usize,
        /// minimum total proof-of-work as log2(hashes); default 80 on mainnet, 0 elsewhere
        #[arg(long)]
        min_work_log2: Option<f64>,
    },
    /// Break down where block bytes go
    Sizes,
    /// Offline consensus + attack self-test (v0 demo)
    Selftest,
}

fn main() {
    match Cli::parse().cmd {
        Cmd::Init {
            dir,
            validators,
            wallets,
            chain_id,
            pubkeys,
            encrypt: _,
            plaintext,
            protocol,
        } => {
            // the test scripts make their networks without saying which protocol; this runs them all under another one
            let from_env = || {
                std::env::var("QCHAIN_NEW_CHAIN_PROTOCOL")
                    .ok()?
                    .parse()
                    .ok()
            };
            let protocol = protocol
                .or_else(from_env)
                .unwrap_or(qchain::chain::DEFAULT_PROTOCOL);
            if !qchain::rules::known(protocol) {
                eprintln!(
                    "--protocol must be 1, 2, 3 or 5 (4 was the first draft, only in v0.29.0)"
                );
                std::process::exit(2)
            }
            if protocol > qchain::chain::DEFAULT_PROTOCOL {
                println!(
                    "protocol {protocol} is a DRAFT: its rules can still change, and this chain may then stop working with newer versions"
                );
            }
            client::init(
                &dir, validators, &wallets, chain_id, &pubkeys, !plaintext, protocol,
            )
        }
        Cmd::Node {
            dir,
            key,
            listen,
            external,
            seeds,
            http,
            faucet,
            verify_all,
            snapshot_every,
            block_cache_mb,
            db_cache_mb,
            repair_store,
            block_time_ms,
            idle_block_ms,
            mempool,
            role,
            state_db,
            low_memory,
            state_cache_mb,
            scrub_hours,
            scrub_mb_s,
        } => {
            qchain::store::Store::set_db_cache_mb(db_cache_mb as usize);
            qchain::statedb::NodeCache::set_mb(state_cache_mb as usize);
            qchain::net::no_memory_file();
            node::run(
                &dir,
                node::NodeOpts {
                    key,
                    listen,
                    external,
                    seeds: seeds.into_iter().filter(|p| !p.is_empty()).collect(),
                    http,
                    faucet,
                    verify_all,
                    snapshot_every,
                    block_cache_mb: block_cache_mb as usize,
                    repair_store,
                    block_time_ms,
                    idle_block_ms: idle_block_ms.max(block_time_ms),
                    mempool: mempool as usize,
                    role: role.as_deref().and_then(qchain::store::Role::parse),
                    state_db: state_db || low_memory,
                    low_memory,
                    // at most 100 years: more does not fit a Duration's arithmetic
                    scrub: (scrub_hours > 0.0 && scrub_mb_s > 0.0).then(|| {
                        let s = (scrub_hours * 3600.0).min(3.2e9);
                        (std::time::Duration::from_secs_f64(s), scrub_mb_s)
                    }),
                },
            )
        }
        Cmd::Db {
            action,
            db_cache_mb,
        } => {
            qchain::store::Store::set_db_cache_mb(db_cache_mb as usize);
            let r = match action {
                DbCmd::Migrate { dir, key, role } => qchain::dbtool::migrate(
                    &dir,
                    &key,
                    qchain::store::Role::parse(&role).unwrap_or(qchain::store::Role::Rpc),
                )
                .map(|_| 0),
                DbCmd::Verify { dir, key, deep } => qchain::dbtool::verify(&dir, &key, deep),
                DbCmd::ExportLegacy { dir, key } => {
                    qchain::dbtool::export_legacy(&dir, &key).map(|_| 0)
                }
                DbCmd::Rebuild { dir, key } => qchain::dbtool::rebuild(&dir, &key).map(|_| 0),
                DbCmd::Backup { dir, key, out } => {
                    qchain::backup::backup(&dir, &key, &out).map(|_| 0)
                }
                DbCmd::CheckBackup { file, deep } => qchain::backup::check(&file, deep).map(|_| 0),
                DbCmd::Restore {
                    from,
                    dir,
                    key,
                    role,
                    sign_at_once,
                } => qchain::backup::restore(
                    &from,
                    &dir,
                    &key,
                    qchain::store::Role::parse(&role).unwrap_or(qchain::store::Role::Rpc),
                    sign_at_once,
                )
                .map(|_| 0),
            };
            match r {
                Ok(0) => {}
                Ok(_) => std::process::exit(1),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            }
        }
        Cmd::Keygen {
            dir,
            name,
            encrypt: _,
            plaintext,
        } => client::keygen(&dir, &name, !plaintext),
        Cmd::EncryptKey { dir, name } => client::encrypt_key(&dir, &name),
        Cmd::FetchGenesis { dir, http, sha3 } => {
            client::fetch_genesis(&dir, &http, sha3.as_deref())
        }
        Cmd::Send {
            dir,
            node,
            from,
            to,
            amount,
            fee,
        } => client::send(&dir, &node, &from, &to, &amount, fee.as_deref()),
        Cmd::WalletFile { out } => {
            use sha2::Digest;
            let page = qchain::api::wallet_file();
            if let Err(e) = std::fs::write(&out, &page) {
                eprintln!("{}: {e}", out.display());
                std::process::exit(1);
            }
            let hash = hex::encode(sha2::Sha256::digest(page.as_bytes()));
            println!(
                "{} ({} KB)\nSHA-256 {hash}",
                out.display(),
                page.len() / 1000
            );
        }
        Cmd::Balance { dir, node, who } => client::balance(&dir, &node, &who),
        Cmd::Status { dir, node } => client::status(&dir, &node),
        Cmd::Attack { dir, node } => client::attack(&dir, &node),
        Cmd::Stake {
            dir,
            node,
            from,
            amount,
        } => client::stake(&dir, &node, &from, &amount),
        Cmd::Unstake {
            dir,
            node,
            from,
            amount,
        } => client::unstake(&dir, &node, &from, &amount),
        Cmd::Validators { dir, node } => client::validators(&dir, &node),
        Cmd::Equivocate {
            dir,
            node,
            key,
            proposal,
            other,
        } => {
            let other = other.as_deref();
            if proposal {
                client::equivocate_proposal(&dir, &node, other, &key)
            } else {
                client::equivocate(&dir, &node, other, &key)
            }
        }
        Cmd::Bench {
            dir,
            node,
            prefix,
            senders,
            per_sender,
            conns,
        } => client::bench(&dir, &node, &prefix, senders, per_sender, conns),
        Cmd::Flood { dir, node } => client::flood(&dir, &node),
        Cmd::Checkpoint { dir, node } => client::checkpoint(&dir, &node),
        Cmd::VerifyAnchor {
            dir,
            node,
            txhex,
            proof,
            headers,
            network,
            min_confirmations,
            min_work_log2,
        } => client::verify_anchor(
            &dir,
            &node,
            &txhex,
            proof.map(|p| client::SpvArgs {
                proof: p,
                headers,
                network,
                min_confirmations,
                min_work_log2,
            }),
        ),
        Cmd::Delegate {
            dir,
            node,
            from,
            validator,
            amount,
        } => client::delegate(&dir, &node, &from, &validator, &amount),
        Cmd::Undelegate {
            dir,
            node,
            from,
            validator,
            amount,
        } => client::undelegate(&dir, &node, &from, &validator, &amount),
        Cmd::Commission {
            dir,
            node,
            from,
            bps,
        } => client::commission(&dir, &node, &from, bps),
        Cmd::Loadtest {
            dir,
            node,
            from,
            txs,
            conns,
        } => client::loadtest(&dir, &node, &from, txs, conns),
        Cmd::Claim {
            dir,
            node,
            from,
            validator,
        } => client::claim(&dir, &node, &from, &validator),
        Cmd::Deploy {
            dir,
            node,
            from,
            wasm,
            args,
            gas,
            name,
            admin,
        } => client::deploy(
            &dir,
            &node,
            &from,
            &wasm,
            &args,
            gas,
            name.as_deref(),
            admin.as_deref(),
        ),
        Cmd::Upgrade {
            dir,
            node,
            from,
            contract,
            wasm,
            args,
            gas,
        } => client::upgrade(&dir, &node, &from, &contract, &wasm, &args, gas),
        Cmd::SetAdmin {
            dir,
            node,
            from,
            contract,
            admin,
        } => client::set_admin(&dir, &node, &from, &contract, &admin),
        Cmd::Call {
            dir,
            node,
            from,
            contract,
            method,
            args,
            amount,
            gas,
        } => client::call(&dir, &node, &from, &contract, &method, &args, &amount, gas),
        Cmd::View {
            dir,
            node,
            contract,
            method,
            args,
            caller,
        } => client::view(&dir, &node, &contract, &method, &args, caller.as_deref()),
        Cmd::About { wasm } => client::about(&wasm),
        Cmd::Sizes => demo::sizes(),
        Cmd::Selftest => demo::selftest(),
    }
}
