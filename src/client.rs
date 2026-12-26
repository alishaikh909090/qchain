//! Wallet / ops client: talks to a node over the same post-quantum encrypted transport.

use crate::chain::*;
use crate::consensus::VoteKind;
use crate::crypto::*;
use crate::node::{load_genesis, load_genesis_protocol, load_seed};
use crate::p2p::{self, Msg, Reader, Writer};
use crate::rules::{Rules, rules};
use rand_core::{OsRng, RngCore};
use std::collections::HashMap;
use std::fs;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The numbers of the chain whose genesis.bin is in `dir`.
fn rules_of(dir: &Path) -> &'static Rules {
    rules(load_genesis_protocol(dir).1)
}
/// An amount of coins from the command line, in the chain's units.
fn units(r: &Rules, coins: &str) -> u64 {
    r.parse(coins).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    })
}

pub struct Conn {
    r: Reader,
    w: Writer,
}

/// End a command for a reason outside the program: a sentence and code 1, not a panic.
fn stop(why: String) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}
/// The connection was there and is gone. What was asked for may have happened all the same.
const LOST: &str = "the node stopped answering. If this was a transaction, it may have arrived: look at the account before you send it again";

impl Conn {
    pub fn open(node: &str, key: &Keypair, chain_id: u32) -> std::io::Result<Conn> {
        let s = TcpStream::connect(node)?;
        let (r, w, _) = p2p::connect(s, key, chain_id)?;
        r.set_timeout(Some(Duration::from_secs(10)));
        Ok(Conn { r, w })
    }
    /// `open` for a command: says what is wrong and ends it.
    pub fn reach(node: &str, key: &Keypair, chain_id: u32) -> Conn {
        Conn::open(node, key, chain_id).unwrap_or_else(|e| {
            stop(format!("no connection to the node at {node}: {e}. Is it running, has it finished starting, and is it on this chain (id {chain_id})?"))
        })
    }
    pub fn send(&mut self, m: Msg) {
        if self.w.send(&m).is_err() {
            stop(LOST.into())
        }
    }
    /// Send a request and wait for the first reply matching `want`.
    pub fn ask(&mut self, m: Msg, want: fn(&Msg) -> bool) -> Msg {
        self.send(m);
        loop {
            let r = self.r.recv().unwrap_or_else(|_| stop(LOST.into()));
            if want(&r) {
                return r;
            }
        }
    }
    pub fn account(&mut self, a: Address) -> (Account, u64) {
        match self.ask(Msg::GetAccount(a), |m| matches!(m, Msg::Account { .. })) {
            Msg::Account { acct, height } => (acct, height),
            _ => unreachable!(),
        }
    }
    pub fn ack(&mut self, m: Msg) -> String {
        match self.ask(m, |m| matches!(m, Msg::Ack(_))) {
            Msg::Ack(s) => s,
            _ => unreachable!(),
        }
    }
}

fn wallet(dir: &Path, name: &str) -> Keypair {
    Keypair::from_seed(&load_seed(dir, name))
}

/// Resolve a wallet name (keys/<name>.seed) or a hex address.
fn resolve(dir: &Path, who: &str) -> Address {
    if dir.join("keys").join(format!("{who}.seed")).exists() {
        return wallet(dir, who).address();
    }
    read_address(who).unwrap_or_else(|why| {
        eprintln!("{who}: no wallet of that name here, and {why}");
        std::process::exit(1)
    })
}

/// Write a private key file: created with mode 0600 from the start (no window in which another
/// local user could read it) and never overwriting an existing file.
pub fn write_secret(path: &Path, data: &[u8]) {
    use std::io::Write;
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o
        .open(path)
        .unwrap_or_else(|e| panic!("cannot create {}: {e}", path.display()));
    f.write_all(data).unwrap();
    f.sync_all().unwrap();
}

/// Passphrase for writing encrypted key files (`--encrypt`), from the environment; exits if absent
/// or too short.
fn new_passphrase() -> String {
    let Some(p) = crate::keystore::passphrase_from_env() else {
        eprintln!(
            "key files are encrypted by default: set QCHAIN_PASSPHRASE_FILE (a file holding the passphrase) \
             or QCHAIN_PASSPHRASE, or pass --plaintext for a throwaway local test network"
        );
        std::process::exit(2)
    };
    if let Err(e) = crate::keystore::check_new_passphrase(&p) {
        eprintln!("{e}");
        std::process::exit(2)
    }
    p
}

/// Key file contents: encrypted under `pass` if given, else legacy plain hex.
fn seed_file(s: &[u8; 32], pass: Option<&str>) -> String {
    match pass {
        Some(p) => crate::keystore::encrypt(s, p),
        None => hex::encode(s),
    }
}

pub fn init(
    dir: &Path,
    validators: usize,
    wallets: &[String],
    chain_id: u32,
    pubkeys: &[PathBuf],
    encrypt: bool,
    protocol: u32,
) {
    let coin = rules(protocol).coin;
    fs::create_dir_all(dir.join("keys")).unwrap();
    let pass = encrypt.then(new_passphrase);
    let seed = |name: &str| {
        let mut s = [0u8; 32];
        OsRng.fill_bytes(&mut s);
        write_secret(
            &dir.join("keys").join(format!("{name}.seed")),
            seed_file(&s, pass.as_deref()).as_bytes(),
        );
        Keypair::from_seed(&s)
    };
    // genesis validators: either public keys supplied by their operators (private keys never meet), or generated here
    let vals: Vec<(Vec<u8>, u64)> = if pubkeys.is_empty() {
        (0..validators)
            .map(|i| (seed(&format!("val{i}")).pk, 100_000 * coin))
            .collect()
    } else {
        let mut v: Vec<(Vec<u8>, u64)> = vec![];
        for f in pubkeys {
            let pk = hex::decode(
                fs::read_to_string(f)
                    .unwrap_or_else(|_| panic!("cannot read {}", f.display()))
                    .trim(),
            )
            .expect("pubkey file must be hex");
            assert_eq!(
                pk.len(),
                fips204::ml_dsa_65::PK_LEN,
                "{}: not an ML-DSA-65 public key",
                f.display()
            );
            assert!(
                !v.iter().any(|(k, _)| *k == pk),
                "duplicate public key {}",
                f.display()
            );
            println!(
                "validator {}  from {}",
                hex::encode(address_of(&pk)),
                f.display()
            );
            v.push((pk, 100_000 * coin));
        }
        v
    };
    let validators = vals.len();
    let mut alloc = vec![];
    for w in wallets {
        let k = seed(w);
        alloc.push((k.address(), 1_000_000 * coin));
        println!(
            "wallet {:<8} {}  balance 1000000",
            w,
            hex::encode(k.address())
        );
    }
    let g = Genesis {
        chain_id,
        validators: vals,
        alloc,
    };
    fs::write(
        dir.join("genesis.bin"),
        crate::chain::genesis_to_bytes(&g, protocol),
    )
    .unwrap();
    println!(
        "genesis: chain_id={chain_id} protocol={protocol} validators={validators} x 100000 stake  -> {}",
        dir.display()
    );
}

/// Encrypt an existing plain key file in place (atomic: temp file, fsync, rename; mode 0600).
pub fn encrypt_key(dir: &Path, name: &str) {
    let p = dir.join("keys").join(format!("{name}.seed"));
    let text = fs::read_to_string(&p).unwrap_or_else(|_| {
        eprintln!("no key file {}", p.display());
        std::process::exit(2)
    });
    if crate::keystore::is_encrypted(&text) {
        println!("{} is already encrypted", p.display());
        return;
    }
    let seed = crate::keystore::decode(&text, None).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    let pass = new_passphrase();
    let enc = crate::keystore::encrypt(&seed, &pass);
    // prove it decrypts before replacing the only copy
    assert_eq!(crate::keystore::decode(&enc, Some(&pass)).ok(), Some(seed));
    let tmp = p.with_extension("seed.tmp");
    let _ = fs::remove_file(&tmp);
    write_secret(&tmp, enc.as_bytes());
    fs::File::open(&tmp).and_then(|f| f.sync_all()).unwrap();
    fs::rename(&tmp, &p).unwrap();
    if let Ok(d) = fs::File::open(p.parent().unwrap()) {
        let _ = d.sync_all();
    }
    println!(
        "{} encrypted (address {}). Keep the passphrase: without it the key is lost.",
        p.display(),
        hex::encode(Keypair::from_seed(&seed).address())
    );
}

/// Create a key locally. The seed file stays on this machine; only the address is shown.
pub fn keygen(dir: &Path, name: &str, encrypt: bool) {
    fs::create_dir_all(dir.join("keys")).unwrap();
    let p = dir.join("keys").join(format!("{name}.seed"));
    if p.exists() {
        println!(
            "keys/{name}.seed already exists, not overwriting. Address: {}",
            hex::encode(wallet(dir, name).address())
        );
        return;
    }
    let pass = encrypt.then(new_passphrase);
    let mut s = [0u8; 32];
    OsRng.fill_bytes(&mut s);
    write_secret(&p, seed_file(&s, pass.as_deref()).as_bytes());
    let pubf = dir.join("keys").join(format!("{name}.pub"));
    fs::write(&pubf, hex::encode(&Keypair::from_seed(&s).pk)).unwrap();
    println!(
        "public key (safe to share, e.g. to be a genesis validator): {}",
        pubf.display()
    );
    println!(
        "key saved to {}  (BACK THIS FILE UP; anyone with it controls your coins)",
        p.display()
    );
    println!("address: {}", hex::encode(Keypair::from_seed(&s).address()));
}

/// Fetch genesis.bin over plain HTTP (no TLS dependency). Verify the printed hash with the operator.
pub fn fetch_genesis(dir: &Path, http: &str, expect_sha3: Option<&str>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(http)
        .unwrap_or_else(|e| stop(format!("no connection to http://{http}: {e}")));
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET /api/genesis HTTP/1.1\r\nHost: {http}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut buf = vec![];
    s.read_to_end(&mut buf).expect("read");
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("bad http reply")
        + 4;
    assert!(
        buf.starts_with(b"HTTP/1.1 200"),
        "node refused: {}",
        String::from_utf8_lossy(&buf[..split.min(60)])
    );
    let body = &buf[split..];
    let got = hex::encode(sha3(body));
    match expect_sha3 {
        Some(want) if !want.trim().eq_ignore_ascii_case(&got) => {
            eprintln!(
                "REFUSED: genesis from {http} has sha3 {got}, expected {}. Nothing was saved.",
                want.trim()
            );
            std::process::exit(1);
        }
        Some(_) => {}
        None => eprintln!(
            "WARNING: genesis not verified. Compare sha3 {got} with the value the network's \
             operators published (or pass --sha3) before running a node."
        ),
    }
    let (g, _) = crate::chain::genesis_from_bytes(body).expect("reply is not a valid genesis");
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("genesis.bin"), body).unwrap();
    println!(
        "genesis saved: chain_id={} validators={}  sha3={}",
        g.chain_id,
        g.validators.len(),
        hex::encode(sha3(body))
    );
    println!("compare that hash with the one published by the network operator before trusting it");
}

pub fn status(dir: &Path, node: &str) {
    let g = load_genesis(dir);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    if let Msg::Status {
        height,
        tip,
        round,
        mempool,
        peers,
        active,
        power,
    } = c.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. }))
    {
        println!(
            "{node}  height={height} tip={} round={round} mempool={mempool} peers={peers} validators={active} stake={}",
            short(&tip),
            rules_of(dir).show(power)
        );
    }
}

pub fn balance(dir: &Path, node: &str, who: &str) {
    let g = load_genesis(dir);
    let a = resolve(dir, who);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let (acct, h) = c.account(a);
    println!(
        "{who:<8} balance={:<9} nonce={}  (node {node} @ height {h})",
        rules_of(dir).show(acct.balance),
        acct.nonce
    );
}

/// address -> key name for every key in <dir>/keys
fn names(dir: &Path) -> HashMap<Address, String> {
    let mut m = HashMap::new();
    for e in fs::read_dir(dir.join("keys"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let f = e.file_name().to_string_lossy().to_string();
        if let Some(n) = f.strip_suffix(".seed") {
            m.insert(wallet(dir, n).address(), n.to_string());
        }
    }
    m
}

/// Sign, submit, and wait until the tx is final (sender nonce advances).
fn submit(dir: &Path, node: &str, from: &str, kind: TxKind, fee: u64, label: &str) -> bool {
    submit_tx(dir, node, from, kind, fee, label).is_some()
}

/// `submit`, returning the finalized transaction's id and the open connection.
fn submit_tx(
    dir: &Path,
    node: &str,
    from: &str,
    kind: TxKind,
    fee: u64,
    label: &str,
) -> Option<(Hash, Conn)> {
    let g = load_genesis(dir);
    let k = wallet(dir, from);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let (acct, _) = c.account(k.address());
    let mut tx = Tx::build(&k, kind, fee, acct.nonce, g.chain_id);
    if acct.pk.is_some() {
        tx = tx.without_pk(); // chain already knows our key
    }
    let t = Instant::now();
    let id = tx.id();
    let r = c.ack(Msg::Tx(tx));
    println!("{label}: {r}");
    if !r.starts_with("accepted") {
        return None;
    }
    while t.elapsed() < Duration::from_secs(25) {
        std::thread::sleep(Duration::from_millis(200));
        let (a, h) = c.account(k.address());
        if a.nonce > acct.nonce {
            println!(
                "  FINALIZED in block #{h} after {} ms (irreversible)",
                t.elapsed().as_millis()
            );
            return Some((id, c));
        }
    }
    println!("  NOT finalized after 25 s (no quorum?) - tx stays pending");
    None
}

/// Contract input from `--arg` values, concatenated: `u64:N` (8 bytes little-endian), `coins:N` (an amount of the chain's coins, as
/// contracts count it: also 8 bytes), `addr:<64 hex | wallet name>` (32 bytes), `str:TEXT` (UTF-8) or `hex:BYTES`.
pub fn encode_args(dir: &Path, args: &[String]) -> Vec<u8> {
    let mut out = vec![];
    for a in args {
        let Some((kind, v)) = a.split_once(':') else {
            eprintln!("bad --arg {a:?}: use u64:N, coins:N, addr:X, str:TEXT or hex:BYTES");
            std::process::exit(2);
        };
        match kind {
            "u64" => out.extend(
                v.parse::<u64>()
                    .unwrap_or_else(|_| {
                        eprintln!("bad number in --arg {a:?}");
                        std::process::exit(2)
                    })
                    .to_le_bytes(),
            ),
            "coins" => out.extend(units(rules_of(dir), v).to_le_bytes()),
            "addr" => out.extend(resolve(dir, v)),
            "str" => out.extend(v.as_bytes()),
            "hex" => out.extend(hex_arg(v)),
            _ => {
                eprintln!("bad --arg {a:?}: use u64:N, coins:N, addr:X, str:TEXT or hex:BYTES");
                std::process::exit(2);
            }
        }
    }
    out
}

/// A contract address: a name saved by `deploy --name`, or 64 hex characters.
fn resolve_contract(dir: &Path, c: &str) -> Address {
    let saved = dir.join("contracts").join(c);
    let text = if saved.is_file() {
        fs::read_to_string(&saved).unwrap_or_default()
    } else {
        c.to_string()
    };
    hex::decode(text.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .unwrap_or_else(|| {
            eprintln!(
                "unknown contract {c:?}: give its address (64 hex) or a name saved by deploy --name"
            );
            std::process::exit(2)
        })
}

/// How a contract's returned bytes read: hex, plus a number or text when they look like one.
fn show_bytes(b: &[u8]) -> String {
    let mut s = format!("0x{}", hex::encode(b));
    if b.len() == 8 {
        s += &format!("  (u64: {})", u64::from_le_bytes(b.try_into().unwrap()));
    } else if let Some(t) = crate::api::printable(b) {
        s += &format!("  (text: {t:?})");
    }
    s
}

fn print_receipt(c: &mut Conn, id: Hash) -> bool {
    let Msg::Receipt(r) = c.ask(Msg::GetReceipt(id), |m| matches!(m, Msg::Receipt(_))) else {
        unreachable!()
    };
    let Some((h, r)) = r else {
        println!("  (the node has no receipt for it)");
        return false;
    };
    if r.ok {
        println!("  contract SUCCEEDED (block #{h}, gas used {})", r.gas_used);
    } else {
        println!(
            "  contract FAILED: {} (block #{h}, gas used {}; only the fee was kept)",
            r.error, r.gas_used
        );
    }
    if !r.ret.is_empty() {
        println!("  returned {}", show_bytes(&r.ret));
    }
    for e in &r.events {
        let topic = crate::api::printable(&e.topic).unwrap_or_else(|| hex::encode(&e.topic));
        println!(
            "  event {topic} (from {}): 0x{}",
            short(&e.contract),
            hex::encode(&e.data)
        );
    }
    r.ok
}

fn read_contract(wasm: &Path) -> Vec<u8> {
    let code = fs::read(wasm).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {e}", wasm.display());
        std::process::exit(2)
    });
    if !crate::vm::validate_code(&code) {
        eprintln!(
            "{} is not a valid qchain contract (WebAssembly without floats or a start function, at most {} bytes)",
            wasm.display(),
            crate::vm::MAX_CODE_BYTES
        );
        std::process::exit(2);
    }
    code
}

/// Gas that is enough to put a file of this size on the chain and run a usual `init`: storing and compiling costs 100 for each byte and
/// 100,000, and most of `init` is storage. In whole coins, because a part of one is paid for anyway.
pub fn deploy_gas(bytes: usize) -> u64 {
    (600_000 + 120 * bytes as u64)
        .max(2_000_000)
        .next_multiple_of(1_000_000)
}

/// `admin`: who may upgrade the contract later (wallet name or hex), None = nobody.
#[allow(clippy::too_many_arguments)]
pub fn deploy(
    dir: &Path,
    node: &str,
    from: &str,
    wasm: &Path,
    args: &[String],
    gas: Option<u64>,
    name: Option<&str>,
    admin: Option<&str>,
) {
    let code = read_contract(wasm);
    let gas = gas.unwrap_or(deploy_gas(code.len()));
    let admin = admin.map(|a| resolve(dir, a));
    let g = load_genesis(dir);
    let k = wallet(dir, from);
    let nonce = Conn::reach(node, &Keypair::generate(), g.chain_id)
        .account(k.address())
        .0
        .nonce;
    let addr = crate::vm::contract_address(&k.address(), nonce);
    let input = encode_args(dir, args);
    let Some((id, mut c)) = submit_tx(
        dir,
        node,
        from,
        TxKind::Deploy {
            code,
            input,
            gas,
            admin,
        },
        rules_of(dir).gas_fee(gas),
        &format!("deploy {} from {from}", wasm.display()),
    ) else {
        std::process::exit(1)
    };
    if !print_receipt(&mut c, id) {
        std::process::exit(1);
    }
    println!("  contract address {}", hex::encode(addr));
    match admin {
        Some(a) => println!("  upgradeable by {}", hex::encode(a)),
        None => println!("  immutable: nobody can change its code"),
    }
    if let Some(n) = name {
        fs::create_dir_all(dir.join("contracts")).unwrap();
        fs::write(dir.join("contracts").join(n), hex::encode(addr)).unwrap();
        println!("  saved as {n} (use --contract {n})");
    }
}

#[allow(clippy::too_many_arguments)]
pub fn call(
    dir: &Path,
    node: &str,
    from: &str,
    contract: &str,
    method: &str,
    args: &[String],
    amount: &str,
    gas: Option<u64>,
) {
    let gas = gas.unwrap_or(rules_of(dir).usual_gas);
    let amount = units(rules_of(dir), amount);
    let addr = resolve_contract(dir, contract);
    let input = encode_args(dir, args);
    let Some((id, mut c)) = submit_tx(
        dir,
        node,
        from,
        TxKind::Call {
            contract: addr,
            method: method.into(),
            input,
            amount,
            gas,
        },
        rules_of(dir).gas_fee(gas),
        &format!("call {contract}.{method} from {from}"),
    ) else {
        std::process::exit(1)
    };
    if !print_receipt(&mut c, id) {
        std::process::exit(1);
    }
}

/// Replace a contract's code (sender must be its admin); runs the new code's `migrate`.
pub fn upgrade(
    dir: &Path,
    node: &str,
    from: &str,
    contract: &str,
    wasm: &Path,
    args: &[String],
    gas: Option<u64>,
) {
    let addr = resolve_contract(dir, contract);
    let code = read_contract(wasm);
    let gas = gas.unwrap_or(deploy_gas(code.len()));
    let Some((id, mut c)) = submit_tx(
        dir,
        node,
        from,
        TxKind::Upgrade {
            contract: addr,
            code,
            input: encode_args(dir, args),
            gas,
        },
        rules_of(dir).gas_fee(gas),
        &format!("upgrade {contract} to {} from {from}", wasm.display()),
    ) else {
        std::process::exit(1)
    };
    if !print_receipt(&mut c, id) {
        std::process::exit(1);
    }
}

/// Hand a contract's admin role to `admin` (wallet name or hex), or give it up ("none").
pub fn set_admin(dir: &Path, node: &str, from: &str, contract: &str, admin: &str) {
    let addr = resolve_contract(dir, contract);
    let new = (admin != "none").then(|| resolve(dir, admin));
    let label = match new {
        Some(a) => format!("make {} admin of {contract}", hex::encode(a)),
        None => format!("make {contract} immutable for good"),
    };
    if !submit(
        dir,
        node,
        from,
        TxKind::SetAdmin {
            contract: addr,
            admin: new,
        },
        rules_of(dir).relay_fee,
        &label,
    ) {
        std::process::exit(1);
    }
}

pub fn view(
    dir: &Path,
    node: &str,
    contract: &str,
    method: &str,
    args: &[String],
    caller: Option<&str>,
) {
    let g = load_genesis(dir);
    let addr = resolve_contract(dir, contract);
    let caller = caller.map(|c| resolve(dir, c)).unwrap_or([0; 32]);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let m = c.ask(
        Msg::View {
            contract: addr,
            method: method.into(),
            input: encode_args(dir, args),
            caller,
        },
        |m| matches!(m, Msg::ViewResult { .. }),
    );
    let Msg::ViewResult {
        ok,
        ret,
        gas_used,
        error,
        height,
    } = m
    else {
        unreachable!()
    };
    if ok {
        println!(
            "{contract}.{method} = {}  (height {height}, gas {gas_used})",
            show_bytes(&ret)
        );
    } else {
        println!("{contract}.{method} FAILED: {error}");
        std::process::exit(1);
    }
}

/// What a contract's file says about itself, as a page would show it, and what is wrong with it.
pub fn about(wasm: &Path) {
    let code = read_contract(wasm);
    if let Some(a) = crate::about::of(&code) {
        println!("{}", a.text);
        for m in &a.methods {
            println!("{m}");
        }
    }
    println!("SHA3-256 of the code: {}", hex::encode(sha3(&code)));
    let wrong = crate::about::check(&code);
    for w in &wrong {
        eprintln!("{}: {w}", wasm.display());
    }
    if !wrong.is_empty() {
        std::process::exit(1);
    }
}

pub fn send(dir: &Path, node: &str, from: &str, to: &str, coins: &str, fee: Option<&str>) {
    let r = rules_of(dir);
    let (amount, fee) = (units(r, coins), fee.map_or(r.relay_fee, |f| units(r, f)));
    let to_a = resolve(dir, to);
    submit(
        dir,
        node,
        from,
        TxKind::Transfer { to: to_a, amount },
        fee,
        &format!("send {coins} {from} -> {to}"),
    );
}

pub fn stake(dir: &Path, node: &str, from: &str, coins: &str) {
    let r = rules_of(dir);
    let amount = units(r, coins);
    submit(
        dir,
        node,
        from,
        TxKind::Stake { amount },
        r.relay_fee,
        &format!("stake {coins} by {from}"),
    );
}

pub fn unstake(dir: &Path, node: &str, from: &str, coins: &str) {
    let r = rules_of(dir);
    let amount = units(r, coins);
    if submit(
        dir,
        node,
        from,
        TxKind::Unstake { amount },
        r.relay_fee,
        &format!("unstake {coins} by {from}"),
    ) {
        println!(
            "  coins locked (still slashable) for {}, then returned automatically",
            r.unbonding()
        );
    }
}

pub fn delegate(dir: &Path, node: &str, from: &str, validator: &str, coins: &str) {
    let r = rules_of(dir);
    let amount = units(r, coins);
    let v = resolve(dir, validator);
    submit(
        dir,
        node,
        from,
        TxKind::Delegate {
            validator: v,
            amount,
        },
        r.relay_fee,
        &format!("delegate {coins} {from} -> validator {validator}"),
    );
}

pub fn claim(dir: &Path, node: &str, from: &str, validator: &str) {
    let r = rules_of(dir);
    let v = resolve(dir, validator);
    submit(
        dir,
        node,
        from,
        TxKind::ClaimRewards { validator: v },
        r.relay_fee,
        &format!("claim rewards of {from}'s delegation to {validator}"),
    );
}

pub fn undelegate(dir: &Path, node: &str, from: &str, validator: &str, coins: &str) {
    let r = rules_of(dir);
    let amount = units(r, coins);
    let v = resolve(dir, validator);
    if submit(
        dir,
        node,
        from,
        TxKind::Undelegate {
            validator: v,
            amount,
        },
        r.relay_fee,
        &format!("undelegate {coins} {from} from {validator}"),
    ) {
        println!(
            "  coins locked (still slashable) for {}, then returned automatically",
            r.unbonding()
        );
    }
}

pub fn commission(dir: &Path, node: &str, from: &str, bps: u64) {
    let r = rules_of(dir);
    submit(
        dir,
        node,
        from,
        TxKind::SetCommission { bps },
        r.relay_fee,
        &format!(
            "{from} sets commission to {}% (an increase applies after {}; a decrease at once)",
            bps as f64 / 100.0,
            r.commission_wait()
        ),
    );
}

pub fn validators(dir: &Path, node: &str) {
    let g = load_genesis(dir);
    let r = rules_of(dir);
    let nm = names(dir);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    if let Msg::Validators {
        height,
        list,
        unbonding,
        delegations,
        minted,
        burned,
        ..
    } = c.ask(Msg::GetValidators, |m| matches!(m, Msg::Validators { .. }))
    {
        let active: std::collections::HashSet<Address> =
            crate::chain::select_active(list.iter().map(|(a, v)| (a, v)), r)
                .into_iter()
                .map(|(a, _)| a)
                .collect();
        let total: u64 = list
            .iter()
            .filter(|(a, _)| active.contains(a))
            .map(|(_, v)| v.stake)
            .sum();
        println!(
            "validators @ height {height}  (quorum = >2/3 of {} active stake)",
            r.show(total)
        );
        for (a, v) in &list {
            let pct = if active.contains(a) && total > 0 {
                format!("{:.1}%", v.stake as f64 * 100.0 / total as f64)
            } else {
                "-".into()
            };
            let n = nm.get(a).cloned().unwrap_or_else(|| short(a));
            let own = v.stake - v.delegated;
            let rising = v
                .pending_commission
                .map(|(b, at)| format!(" -> {}% from {}", b as f64 / 100.0, r.when(at)))
                .unwrap_or_default();
            let del = if v.delegated > 0 || !rising.is_empty() {
                format!(
                    "own={} delegated={} comm={}%{rising}",
                    r.show(own),
                    r.show(v.delegated),
                    v.commission_bps as f64 / 100.0
                )
            } else {
                String::new()
            };
            println!(
                "  {n:<6} stake={:<7} power={:<6} missed={:<2} {:<22} {del}",
                r.show(v.stake),
                pct,
                v.missed,
                v.status(r)
            );
        }
        for (val, del, amt) in &delegations {
            println!(
                "  delegation: {} -> {} : {}",
                nm.get(del).cloned().unwrap_or_else(|| short(del)),
                nm.get(val).cloned().unwrap_or_else(|| short(val)),
                r.show(*amt)
            );
        }
        for u in &unbonding {
            println!(
                "  unbonding: {} {} -> released at {}",
                nm.get(&u.owner).cloned().unwrap_or_else(|| short(&u.owner)),
                r.show(u.amount),
                r.when(u.release)
            );
        }
        println!(
            "  minted (block rewards)={}  burned (slashing)={}",
            r.show(minted),
            r.show(burned)
        );
    }
}

/// Make validator `key` sign two different blocks at the same height (the cardinal BFT sin).
pub fn equivocate(dir: &Path, node: &str, other: Option<&str>, key: &str) {
    let g = load_genesis(dir);
    let k = wallet(dir, key);
    // connect under a throwaway identity: the validator's own node already holds one under its key
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let tip = match c.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. })) {
        Msg::Status { height, .. } => height,
        _ => unreachable!(),
    };
    // two different prevotes for the same height and round: a provable double-sign
    let (ha, hb) = ([0xAAu8; 32], [0xBBu8; 32]);
    println!(
        "{key} prevotes block {} AND block {} at height {} round 0",
        short(&ha),
        short(&hb),
        tip + 1
    );
    let va = SignedVote::sign(&k, g.chain_id, VoteKind::Prevote, tip + 1, 0, Some(ha));
    let vb = SignedVote::sign(&k, g.chain_id, VoteKind::Prevote, tip + 1, 0, Some(hb));
    if let Some(o) = other {
        let mut second = Conn::reach(o, &Keypair::generate(), g.chain_id);
        c.send(Msg::Vote(va));
        second.send(Msg::Vote(vb));
        // a client's connection is served to its end only if it stays open for a moment
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("  one to {node}, the other to {o}");
        return;
    }
    c.send(Msg::Vote(va));
    println!("  node says: {}", c.ack(Msg::Vote(vb)));
}

/// Make a validator key act as an equivocating LEADER: find a round of the next height in which
/// this key is the proposer, and send the node two different signed proposals for that round.
/// The blocks need not be valid: the node checks the leader signature and detects the conflict
/// before executing anything, and the two signatures alone are slashable evidence.
pub fn equivocate_proposal(dir: &Path, node: &str, other: Option<&str>, key: &str) {
    let (g, protocol) = load_genesis_protocol(dir);
    let r = rules(protocol);
    let k = wallet(dir, key);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let (height, tip, active) =
        match c.ask(Msg::GetValidators, |m| matches!(m, Msg::Validators { .. })) {
            Msg::Validators {
                height, tip, list, ..
            } => (
                height,
                tip,
                crate::chain::select_active(list.iter().map(|(a, v)| (a, v)), r),
            ),
            _ => unreachable!(),
        };
    let h = height + 1;
    let rounds: Vec<u32> = if protocol >= 5 {
        // whose turn it is stands in the state, which a client does not have: one of these rounds is ours, and proposals for the others are ignored
        (1..=active.len() as u32).collect()
    } else {
        let ours = |r: &u32| pick_proposer(&active, &tip, h, *r) == k.address();
        (1..200u32).find(ours).into_iter().collect()
    };
    if rounds.is_empty() {
        println!("{key} is not a leader of any of the next 200 rounds at height {h}");
        return;
    }
    println!("{key} is the leader of height {h} round {rounds:?}: signing two different proposals");
    let mut second = other.map(|o| Conn::reach(o, &Keypair::generate(), g.chain_id));
    for (round, t) in rounds.iter().flat_map(|r| [(*r, 1u64), (*r, 2)]) {
        let header = Header {
            chain_id: g.chain_id,
            height: h,
            round,
            prev: tip,
            tx_root: tx_root(&[]),
            last_commit_root: votes_root(&[]),
            state_root: [0; 32],
            proposer: k.address(),
            time: t,
        };
        let block = Block {
            header,
            txs: vec![],
            last_commit: vec![],
            votes: vec![],
        };
        let hash = block.header.hash();
        let sig = k.sign(
            &proposal_bytes(g.chain_id, h, round, None, hash),
            CTX_PROPOSAL,
        );
        let to = second.as_mut().filter(|_| t == 2).unwrap_or(&mut c);
        println!("  proposal {} (round {round})", short(&hash));
        to.send(Msg::Proposal {
            block,
            round,
            pol_round: None,
            sig,
        });
    }
    std::thread::sleep(Duration::from_millis(500));
}

/// Hostile client: tries to cheat a live node over the network.
pub fn attack(dir: &Path, node: &str) {
    let g = load_genesis(dir);
    let eve = Keypair::generate();
    let alice = wallet(dir, "alice");
    let mut c = Conn::reach(node, &eve, g.chain_id);
    let (a0, _) = c.account(alice.address());
    println!(
        "attacker 'eve' {} connected to {node}",
        short(&eve.address())
    );

    // 1. steal: tx claiming to be from alice, signed by eve
    let mut t = Tx::new(
        &eve,
        eve.address(),
        a0.balance / 2,
        rules_of(dir).relay_fee,
        a0.nonce,
        g.chain_id,
    );
    t.body.from = alice.address();
    t.pk = Some(alice.pk.clone());
    println!(
        "  1. spend alice's coins with eve's signature   -> {}",
        c.ack(Msg::Tx(t))
    );

    // 2. replay an old, real tx from the chain
    let old = match c.ask(Msg::GetBlocks { from: 1 }, |m| matches!(m, Msg::Blocks(_))) {
        Msg::Blocks(v) => v.into_iter().flat_map(|b| b.txs).next(),
        _ => None,
    };
    if let Some(tx) = old {
        println!(
            "  2. replay an already-finalized tx             -> {}",
            c.ack(Msg::Tx(tx))
        );
    }

    // 3. forge a finalized block: fake votes from all validators, signed by eve
    let tip = match c.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. })) {
        Msg::Status { height, .. } => height,
        _ => 0,
    };
    let last = match c.ask(Msg::GetBlocks { from: tip }, |m| {
        matches!(m, Msg::Blocks(_))
    }) {
        Msg::Blocks(v) => v.into_iter().last(),
        _ => None,
    };
    let _last_header = last.as_ref().map(|b| b.header.clone()).expect("tip");
    if let Some(last) = last {
        let mut forged = last.clone();
        forged.header.height = tip + 1;
        forged.header.prev = last.header.hash();
        forged.txs.clear();
        forged.header.tx_root = tx_root(&[]);
        let vals = match c.ask(Msg::GetValidators, |m| matches!(m, Msg::Validators { .. })) {
            Msg::Validators { list, .. } => list,
            _ => vec![],
        };
        forged.votes = vals
            .iter()
            .filter(|(_, v)| v.eligible(rules_of(dir)))
            .map(|(a, _)| Vote {
                validator: *a,
                round: 0,
                sig: eve.sign(
                    &vote_bytes(
                        g.chain_id,
                        VoteKind::Precommit,
                        forged.header.height,
                        0,
                        Some(forged.header.hash()),
                    ),
                    CTX_VOTE,
                ),
            })
            .collect();
        println!(
            "  3. inject block with forged validator votes   -> {}",
            c.ack(Msg::Commit(forged))
        );
    }

    // 4. forge a single vote
    let v = SignedVote {
        kind: VoteKind::Prevote,
        height: tip + 1,
        round: 0,
        hash: Some([7; 32]),
        validator: wallet(dir, "val0").address(),
        sig: eve.sign(
            &vote_bytes(g.chain_id, VoteKind::Prevote, tip + 1, 0, Some([7; 32])),
            CTX_VOTE,
        ),
    };
    println!(
        "  4. forged vote impersonating val0             -> {}",
        c.ack(Msg::Vote(v))
    );

    // 5. wrong network
    let r = if Conn::open(node, &eve, g.chain_id + 1).is_err() {
        "refused: node closed the handshake"
    } else {
        "CONNECTED?!"
    };
    println!("  5. handshake with wrong chain id              -> {r}");

    // from v0.34 on the node does not talk to eve any more after what she did: somebody else asks
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let (a1, _) = c.account(alice.address());
    println!(
        "  alice balance before={} after={}  ->  {}",
        rules_of(dir).show(a0.balance),
        rules_of(dir).show(a1.balance),
        if a0.balance == a1.balance {
            "UNTOUCHED"
        } else {
            "CHANGED!"
        }
    );
}

/// Spam a node with requests as fast as possible; a protected node cuts us off.
pub fn flood(dir: &Path, node: &str) {
    let g = load_genesis(dir);
    let eve = Keypair::generate();
    let mut c = Conn::reach(node, &eve, g.chain_id);
    let t = Instant::now();
    let mut sent = 0u32;
    for _ in 0..5000 {
        if c.w.send(&Msg::GetStatus).is_err() {
            break;
        }
        sent += 1;
    }
    c.r.set_timeout(Some(Duration::from_secs(2)));
    let mut answered = 0u32;
    while let Ok(m) = c.r.recv() {
        if matches!(m, Msg::Status { .. }) {
            answered += 1;
        }
    }
    println!(
        "flood: sent {sent} requests in {:?}; node answered {answered} then {}",
        t.elapsed(),
        if answered < sent {
            "CUT US OFF (rate limit)"
        } else {
            "kept serving (no protection!)"
        }
    );
    let r = Conn::open(node, &eve, g.chain_id);
    println!(
        "flood: reconnect attempt by the same identity -> {}",
        match r {
            Ok(mut c2) => {
                if c2.w.send(&Msg::GetStatus).is_err() {
                    "refused".into()
                } else {
                    c2.r.set_timeout(Some(Duration::from_secs(2)));
                    if c2.r.recv().is_ok() {
                        "ACCEPTED (not banned)".to_string()
                    } else {
                        "banned (closed immediately)".into()
                    }
                }
            }
            Err(_) => "refused".into(),
        }
    );
}

/// Fetch the block at `h` from a node.
fn block_at(c: &mut Conn, h: u64) -> Option<Block> {
    // a node does not answer GetBlocks beyond its tip, so ask for its height first
    let tip = match c.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. })) {
        Msg::Status { height, .. } => height,
        _ => 0,
    };
    if h > tip {
        return None;
    }
    match c.ask(Msg::GetBlocks { from: h }, |m| matches!(m, Msg::Blocks(_))) {
        Msg::Blocks(v) => v.into_iter().find(|b| b.header.height == h),
        _ => None,
    }
}

pub fn checkpoint(dir: &Path, node: &str) {
    use crate::anchor::*;
    let g = load_genesis(dir);
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let tip = match c.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. })) {
        Msg::Status { height, .. } => height,
        _ => 0,
    };
    let h = tip / ANCHOR_INTERVAL * ANCHOR_INTERVAL;
    if h == 0 {
        return println!(
            "chain height {tip}: no checkpoint yet (first one at height {ANCHOR_INTERVAL})"
        );
    }
    let b = block_at(&mut c, h).expect("block");
    let hash = b.header.hash();
    let p = payload(g.chain_id, h, &hash);
    println!(
        "checkpoint  height={h}  block={}  (chain tip {tip})",
        hex::encode(hash)
    );
    println!("OP_RETURN payload ({} bytes): {}", p.len(), hex::encode(&p));
    println!("\nWrite it to Bitcoin with any wallet that supports OP_RETURN, e.g. Bitcoin Core:");
    println!(
        "  RAW=$(bitcoin-cli createrawtransaction '[]' '{{\"data\":\"{}\"}}')",
        hex::encode(&p)
    );
    println!(
        "  bitcoin-cli sendrawtransaction $(bitcoin-cli signrawtransactionwithwallet $(bitcoin-cli fundrawtransaction $RAW | jq -r .hex) | jq -r .hex)"
    );
    println!("\nOnce it has ~6 confirmations, publish the Bitcoin txid and add this line to every");
    println!("node's <dir>/checkpoints.txt so it refuses any conflicting history:");
    println!("  {h} {}", hex::encode(hash));
}

pub struct SpvArgs {
    pub proof: String,
    pub headers: Option<std::path::PathBuf>,
    pub network: String,
    pub min_confirmations: usize,
    pub min_work_log2: Option<f64>,
}

fn hex_arg(s: &str) -> Vec<u8> {
    let text = match s.strip_prefix('@') {
        Some(path) => {
            std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
        }
        None => s.to_string(),
    };
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    hex::decode(clean).unwrap_or_else(|_| {
        println!("not valid hex: {}", s.chars().take(40).collect::<String>());
        std::process::exit(1)
    })
}

/// Exit code: 0 = every anchor in the transaction matches this node's chain (and, with --proof,
/// the transaction is proven buried in Bitcoin); 1 = mismatch, wrong chain, no anchor,
/// unparsable transaction or a failed Bitcoin proof; 3 = the node has not reached an anchored
/// height yet.
pub fn verify_anchor(dir: &Path, node: &str, txhex: &str, spv: Option<SpvArgs>) {
    use crate::anchor::*;
    let g = load_genesis(dir);
    let raw = hex_arg(txhex);
    let fail = |m: String| -> ! {
        println!("{m}");
        std::process::exit(1)
    };
    let confirmed = spv.is_some();
    if let Some(a) = spv {
        use crate::spv;
        let net = spv::Network::parse(&a.network).unwrap_or_else(|| {
            fail(format!(
                "unknown --network {} (mainnet, testnet, signet, regtest)",
                a.network
            ))
        });
        let Some(hpath) = a.headers else {
            fail("--proof needs --headers (block headers from the proof's block upward)".into())
        };
        let htext = std::fs::read_to_string(&hpath)
            .unwrap_or_else(|e| fail(format!("cannot read {}: {e}", hpath.display())));
        let headers = spv::parse_headers(&htext).unwrap_or_else(|e| fail(format!("headers: {e}")));
        let min_work = a.min_work_log2.unwrap_or(net.default_min_work_log2());
        match spv::verify(
            &raw,
            &hex_arg(&a.proof),
            &headers,
            net,
            a.min_confirmations,
            min_work,
        ) {
            Ok(c) => {
                println!(
                    "BITCOIN   txid {} is in block {}",
                    spv::display_hex(&c.txid),
                    spv::display_hex(&c.block_hash)
                );
                println!(
                    "          {} confirmations, about 2^{:.1} hashes of proof-of-work on top ({:?})",
                    c.confirmations, c.work_log2, net
                );
                if !net.has_economic_security() {
                    println!(
                        "          NOTE: {net:?} coins and blocks are free; this proves the format, not economic security"
                    );
                }
            }
            Err(e) => fail(format!("REFUSED: Bitcoin proof failed: {e}")),
        }
    }
    let anchors = match anchors_in_tx(&raw, g.chain_id) {
        Ok(a) => a,
        Err(AnchorError::NoAnchor) => {
            fail("no qchain anchor (QCH2) for this chain found in that transaction".into())
        }
        Err(AnchorError::WrongChain { expected, got }) => fail(format!(
            "REFUSED: that anchor is for chain id {got}, this chain is {expected} (replay from another network?)"
        )),
        Err(AnchorError::Malformed(why)) => fail(format!(
            "could not parse that as a Bitcoin transaction: {why}"
        )),
    };
    let mut c = Conn::reach(node, &Keypair::generate(), g.chain_id);
    let (mut mismatch, mut unknown) = (false, false);
    for Anchor {
        height: h, hash, ..
    } in anchors
    {
        match block_at(&mut c, h) {
            Some(b) if b.header.hash() == hash => println!(
                "MATCH     anchor says block {h} = {}; this node's block {h} is identical",
                hex::encode(hash)
            ),
            Some(b) => {
                mismatch = true;
                println!(
                    "MISMATCH  anchor says block {h} = {}\n          this node has        {}  -> node is on a different history!",
                    hex::encode(hash),
                    hex::encode(b.header.hash())
                )
            }
            None => {
                unknown = true;
                println!("UNKNOWN   anchor is for height {h}, node has not reached it")
            }
        }
    }
    if !confirmed {
        println!(
            "(this checks the transaction's CONTENT only; add --proof and --headers to check it is buried in Bitcoin)"
        );
    }
    if mismatch {
        std::process::exit(1)
    }
    if unknown {
        std::process::exit(3)
    }
}

/// Read many accounts' nonces over several paced connections (each stays under the node's
/// per-client rate limit of 50 requests/s).
fn fetch_nonces(node: &str, chain_id: u32, addrs: &[Address], conns: usize) -> Vec<u64> {
    let chunk = addrs.len().div_ceil(conns.max(1)).max(1);
    let handles: Vec<_> = addrs
        .chunks(chunk)
        .map(|part| {
            let part = part.to_vec();
            let node = node.to_string();
            std::thread::spawn(move || {
                let mut c = Conn::reach(&node, &Keypair::generate(), chain_id);
                part.iter()
                    .map(|a| {
                        std::thread::sleep(Duration::from_millis(25));
                        c.account(*a).0.nonce
                    })
                    .collect::<Vec<u64>>()
            })
        })
        .collect();
    handles
        .into_iter()
        .flat_map(|h| h.join().expect("thread"))
        .collect()
}

/// Submit pre-signed transactions over one connection per list (each sender's nonce chain must sit
/// in one list), paced under the node's per-client rate limit, then wait until every one is final.
fn stream_and_wait(
    node: &str,
    chain_id: u32,
    txs: Vec<Vec<Tx>>,
    n: usize,
    addrs: &[Address],
    start_nonce: &[u64],
    conns: usize,
) {
    let t = Instant::now();
    let node_s = node.to_string();
    let handles: Vec<_> = txs
        .into_iter()
        .map(|list| {
            let node = node_s.clone();
            std::thread::spawn(move || {
                let mut c = Conn::reach(&node, &Keypair::generate(), chain_id);
                let (mut ok, mut full_waits) = (0usize, 0usize);
                let mut bad: Vec<String> = Vec::new();
                for tx in list {
                    loop {
                        // ~40/s per connection: stay under RATE_CLIENT (50/s) so we are not banned
                        std::thread::sleep(Duration::from_millis(25));
                        let r = c.ack(Msg::Tx(tx.clone()));
                        if r.contains("mempool full") {
                            full_waits += 1;
                            std::thread::sleep(Duration::from_millis(1000));
                            continue;
                        }
                        if r.starts_with("accepted") {
                            ok += 1;
                        } else if bad.len() < 3 {
                            bad.push(r);
                        }
                        break;
                    }
                }
                (ok, bad, full_waits)
            })
        })
        .collect();
    let (mut accepted, mut waits) = (0, 0);
    for h in handles {
        let (ok, bad, w) = h.join().expect("thread");
        accepted += ok;
        waits += w;
        for b in bad {
            println!("  rejected sample: {b}");
        }
    }
    let t_sub = t.elapsed();
    println!(
        "accepted {accepted}/{n} in {:?} ({:.1} tx/s submit; {waits} backoffs on full mempool)",
        t_sub,
        accepted as f64 / t_sub.as_secs_f64()
    );
    // finality: wait (with one cheap status request per 2 s, so the client does not compete with
    // the node for CPU) until the mempool is empty, then confirm by re-reading every sender's nonce
    let mut done = 0usize;
    let mut sc = Conn::reach(node, &Keypair::generate(), chain_id);
    let mut last_report = Instant::now();
    while t.elapsed() < Duration::from_secs(3600) {
        loop {
            std::thread::sleep(Duration::from_secs(2));
            match sc.ask(Msg::GetStatus, |m| matches!(m, Msg::Status { .. })) {
                Msg::Status {
                    mempool, height, ..
                } => {
                    if last_report.elapsed() >= Duration::from_secs(30) {
                        println!(
                            "  t={:>4}s height {height} mempool {mempool}",
                            t.elapsed().as_secs()
                        );
                        last_report = Instant::now();
                    }
                    if mempool == 0 {
                        break;
                    }
                }
                _ => unreachable!(),
            }
        }
        let now = fetch_nonces(node, chain_id, addrs, conns);
        done = now
            .iter()
            .zip(start_nonce)
            .map(|(a, b)| (a - b) as usize)
            .sum();
        if done >= accepted {
            break;
        }
    }
    let tot = t.elapsed();
    let mut c = Conn::reach(node, &Keypair::generate(), chain_id);
    let (_, h) = c.account(addrs[0]);
    println!(
        "FINALIZED {done}/{accepted} in {:?} -> {:.1} tx/s end-to-end (chain height now {h})",
        tot,
        done as f64 / tot.as_secs_f64()
    );
}

/// Throughput benchmark. All transactions are signed up front (so signing cost is not in the
/// measurement), then submitted over `conns` connections, paced under the node's per-client rate
/// limit; on "mempool full" a connection backs off and retries, so more transactions than the
/// mempool holds can be streamed. Finality is measured by re-reading the senders' nonces. Nothing
/// is faked: every transaction goes through the normal mempool, block validation and BFT finality.
pub fn bench(
    dir: &Path,
    node: &str,
    prefix: &str,
    senders: usize,
    per_sender: usize,
    conns: usize,
) {
    let per_sender = per_sender.clamp(1, 64);
    let g = load_genesis(dir);
    let fee = rules_of(dir).relay_fee;
    let t0 = Instant::now();
    let keys: Vec<Keypair> = (1..=senders)
        .map(|i| wallet(dir, &format!("{prefix}{i}")))
        .collect();
    let addrs: Vec<Address> = keys.iter().map(|k| k.address()).collect();
    let start_nonce = fetch_nonces(node, g.chain_id, &addrs, conns);
    // sign on every core; a sender's whole nonce chain goes to ONE connection so order is kept.
    // Every tx carries the public key (a later one is accepted without it only after the chain has
    // stored the key, which may not have happened yet when it is submitted).
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get());
    let signed: Vec<(usize, Vec<Tx>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..workers)
            .map(|w| {
                let (keys, addrs, start_nonce) = (&keys, &addrs, &start_nonce);
                sc.spawn(move || {
                    (w..senders)
                        .step_by(workers)
                        .map(|i| {
                            let to = addrs[(i + 1) % senders];
                            let v: Vec<Tx> = (0..per_sender)
                                .map(|j| {
                                    Tx::build(
                                        &keys[i],
                                        TxKind::Transfer {
                                            to,
                                            amount: 1 + j as u64,
                                        },
                                        fee,
                                        start_nonce[i] + j as u64,
                                        g.chain_id,
                                    )
                                })
                                .collect();
                            (i, v)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter()
            .flat_map(|h| h.join().expect("signer"))
            .collect()
    });
    let mut txs: Vec<Vec<Tx>> = vec![Vec::new(); conns];
    let mut n = 0usize;
    let mut signed = signed;
    signed.sort_by_key(|(i, _)| *i);
    for (i, v) in signed {
        n += v.len();
        txs[i % conns].extend(v);
    }
    println!("signed {n} transactions in {:?}", t0.elapsed());
    stream_and_wait(node, g.chain_id, txs, n, &addrs, &start_nonce, conns);
}

/// Load test from a single funded wallet: make enough fresh wallets (in memory only) for `total`
/// transfers, fund them from `from`, then stream `total` smallest transfers between them through the
/// normal mempool, blocks and BFT finality, and report the throughput. Nothing is faked or skipped.
pub fn loadtest(dir: &Path, node: &str, from: &str, total: usize, conns: usize) {
    const PER: usize = 64; // the node keeps at most 64 pending transactions per sender
    let g = load_genesis(dir);
    let chain_id = g.chain_id;
    let senders = total.div_ceil(PER).max(2);
    let per = total.div_ceil(senders);
    let total = senders * per;
    let funder = wallet(dir, from);
    let keys: Vec<Keypair> = (0..senders).map(|_| Keypair::generate()).collect();
    let addrs: Vec<Address> = keys.iter().map(|k| k.address()).collect();
    let r = rules_of(dir);
    let fee = r.relay_fee;
    let each = (per as u64) * (1 + fee) + 10 * fee; // so many transfers of 1 unit and their fees, with room to spare
    let mut c = Conn::reach(node, &Keypair::generate(), chain_id);
    let (fa, _) = c.account(funder.address());
    let need = (each + fee) * senders as u64;
    if fa.balance < need {
        eprintln!(
            "{from} has {} coins; {} are needed for {total} transfers",
            r.show(fa.balance),
            r.show(need)
        );
        std::process::exit(2);
    }
    println!(
        "loadtest: {total} transfers from {senders} new wallets ({per} each); funding them from {from}..."
    );
    let t0 = Instant::now();
    // funding: nonce-chained transfers from one wallet, at most 60 pending at a time
    let mut nonce = fa.nonce;
    let mut known_pk = fa.pk.is_some();
    for chunk in addrs.chunks(60) {
        for to in chunk {
            let mut tx = Tx::new(&funder, *to, each, fee, nonce, chain_id);
            if known_pk {
                tx = tx.without_pk();
            }
            std::thread::sleep(Duration::from_millis(25));
            let r = c.ack(Msg::Tx(tx));
            if !r.starts_with("accepted") {
                eprintln!("funding refused: {r}");
                std::process::exit(1);
            }
            nonce += 1;
        }
        // wait for this chunk to be final before the next (keeps under the per-sender cap)
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let (a, _) = c.account(funder.address());
            if a.nonce >= nonce {
                known_pk = true;
                break;
            }
            if Instant::now() > deadline {
                eprintln!("funding transactions not final after 120 s");
                std::process::exit(1);
            }
        }
    }
    println!("funded {senders} wallets in {:?}", t0.elapsed());
    // sign every transfer up front, on every core: sender i pays 1 unit to sender i+1
    let t1 = Instant::now();
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get());
    let mut signed: Vec<(usize, Vec<Tx>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..workers)
            .map(|w| {
                let (keys, addrs) = (&keys, &addrs);
                sc.spawn(move || {
                    (w..senders)
                        .step_by(workers)
                        .map(|i| {
                            let to = addrs[(i + 1) % senders];
                            let v: Vec<Tx> = (0..per)
                                // every one carries the public key: the node only accepts one without it
                                // after the chain has stored the key, which is not yet the case here
                                .map(|j| Tx::new(&keys[i], to, 1, fee, j as u64, chain_id))
                                .collect();
                            (i, v)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter()
            .flat_map(|h| h.join().expect("signer"))
            .collect()
    });
    signed.sort_by_key(|(i, _)| *i);
    let mut txs: Vec<Vec<Tx>> = vec![Vec::new(); conns];
    for (i, v) in signed {
        txs[i % conns].extend(v);
    }
    println!("signed {total} transfers in {:?}", t1.elapsed());
    let start = vec![0u64; senders];
    stream_and_wait(node, chain_id, txs, total, &addrs, &start, conns);
}
