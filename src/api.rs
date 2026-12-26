//! HTTP JSON API + block explorer page + faucet endpoint.
//! Only `/api/tx` and `/api/faucet` change something. Requests are forwarded to the node loop, so the API
//! always reflects exactly the node's finalized state. The server itself is `http`.
//!
//!   GET  /                    explorer (single page)
//!   GET  /api/status          chain + node status
//!   GET  /api/blocks?limit=N  latest blocks
//!   GET  /api/block/<height>  one block with its transactions
//!   GET  /api/validators      validator set, stake, jail/slash status, unbonding
//!   GET  /api/account/<hex>   balance, nonce, stake
//!   GET  /api/account/<hex>/tokens           tokens the address has or had, asked of their contracts
//!   GET  /api/account/<hex>/token-transfers  movements of tokens from and to the address, newest first
//!   GET  /api/account/<hex>/public-key         its ML-DSA-65 public key in hex; 404 until its first transaction is in a block
//!   GET  /api/account/<hex>/contract-payments  coins that contracts sent from and to the address, newest first
//!   GET  /api/token/<hex>[?holder=<hex>]     one token: name, symbol, decimals, supply, who can make more
//!   GET  /api/token/<hex>/transfers          movements of the token, newest first
//!   GET  /api/genesis         genesis.bin (for new nodes joining)
//!   POST /api/view            body: {contract, method, input?, caller?}: ask a contract, free
//!   POST /api/try             the same and {amount?}: what a call would do now, and how much gas it uses; nothing is kept
//!   POST /api/faucet          body: hex address -> test coins (rate-limited)
//!   POST /api/tx              body: hex of a signed transaction (what the browser wallet sends)
//!   GET  /wallet              the browser wallet

use crate::chain::{Block, Tx, TxKind};
use crate::crypto::*;
use crate::http::{self, Method, Reply, Request};
use crate::inbox::Door;
use crate::node::Ev;
use std::collections::HashMap;
use std::net::{IpAddr, TcpListener};
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

const EXPLORER: &str = include_str!("explorer.html");
const WALLET: &str = include_str!("wallet.html");
/// Style, scripts and typefaces of the two pages, all from this node: a page that holds keys loads nothing
/// from another site. The typefaces' names carry a number, as browsers keep them for a year.
const FILES: [(&str, &str, &[u8]); 14] = [
    ("/wallet.js", JS, include_bytes!("wallet.js")),
    ("/ui/ui.css", CSS, include_bytes!("web/ui.css")),
    ("/ui/ui.js", JS, include_bytes!("web/ui.js")),
    ("/ui/chain.js", JS, include_bytes!("web/chain.js")),
    ("/ui/explorer.js", JS, include_bytes!("web/explorer.js")),
    (
        "/ui/wallet-page.js",
        JS,
        include_bytes!("web/wallet-page.js"),
    ),
    ("/ui/about.js", JS, include_bytes!("web/about.js")),
    ("/ui/shared.js", JS, include_bytes!("web/shared.js")),
    ("/ui/apps.js", JS, include_bytes!("web/apps.js")),
    // the contract the wallet puts on the chain for a shared wallet
    (
        "/ui/multisig-1.wasm",
        "application/wasm",
        include_bytes!("../contracts/build/multisig.wasm"),
    ),
    // and for a pool or a collection
    (
        "/ui/exchange-1.wasm",
        "application/wasm",
        include_bytes!("../contracts/build/exchange.wasm"),
    ),
    (
        "/ui/collection-1.wasm",
        "application/wasm",
        include_bytes!("../contracts/build/collection.wasm"),
    ),
    ("/ui/sans-1.woff2", WOFF2, include_bytes!("web/sans.woff2")),
    ("/ui/mono-1.woff2", WOFF2, include_bytes!("web/mono.woff2")),
];
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const WOFF2: &str = "font/woff2";
/// What the pages may do: run scripts of this node only and no script written into a page, talk to this node only,
/// send no forms elsewhere, and not be shown inside another site. Text from the chain (contract names,
/// events) reaches these pages, so a mistake in escaping it must not become a way to a visitor's keys.
const PAGE_RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; \
    img-src 'self' data:; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| n << 8 | *c.get(i).unwrap_or(&0) as u32);
        for i in 0..4 {
            match i <= c.len() {
                true => out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char),
                false => out.push('='),
            }
        }
    }
    out
}

/// The wallet page with everything it needs in one file (`qchain wallet-file`). A page that a node serves is what that node wants it to be, and
/// it handles keys; a file stays as it is, and its hash can be compared. It asks for the node to use. Its scripts are named by their hashes, so
/// nothing else runs in it, whatever a node answers.
pub fn wallet_file() -> String {
    use sha2::Digest;
    let get = |name: &str| {
        let f = FILES
            .iter()
            .find(|f| f.0 == name)
            .expect("a file of the page");
        f.2
    };
    let text = |name: &str| std::str::from_utf8(get(name)).expect("text");
    let mut page = WALLET.to_string();
    let mut change = |from: &str, to: &str| {
        assert_eq!(page.matches(from).count(), 1, "{from}");
        page = page.replacen(from, to, 1);
    };
    change(
        "<link rel=\"preload\" href=\"/ui/sans-1.woff2\" as=\"font\" type=\"font/woff2\" crossorigin>\n",
        "",
    );
    let mut css = text("/ui/ui.css").to_string();
    for font in ["/ui/sans-1.woff2", "/ui/mono-1.woff2"] {
        css = css.replace(
            font,
            &format!("data:font/woff2;base64,{}", base64(get(font))),
        );
    }
    change(
        "<link rel=\"stylesheet\" href=\"/ui/ui.css\">",
        &format!("<style>\n{css}</style>"),
    );
    let mut hashes = String::new();
    for name in [
        "/ui/ui.js",
        "/wallet.js",
        "/ui/wallet-page.js",
        "/ui/about.js",
        "/ui/shared.js",
        "/ui/apps.js",
    ] {
        let js = text(name);
        assert!(!js.contains("</script") && !js.contains("<!--"), "{name}");
        hashes += &format!(" 'sha256-{}'", base64(&sha2::Sha256::digest(js.as_bytes())));
        change(
            &format!("<script src=\"{name}\"></script>"),
            &format!("<script>{js}</script>"),
        );
    }
    let rules = format!(
        "default-src 'none'; script-src{hashes}; style-src 'unsafe-inline'; font-src data:; img-src data:; \
         connect-src http: https:; form-action 'none'; base-uri 'none'"
    );
    change(
        "<meta charset=\"utf-8\">",
        &format!(
            "<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{rules}\">"
        ),
    );
    change(
        "<html lang=\"en\">",
        &format!(
            "<html lang=\"en\" data-file=\"{}\">",
            env!("CARGO_PKG_VERSION")
        ),
    );
    page
}

pub enum ApiReq {
    Status,
    Blocks {
        limit: usize,
        /// only blocks below this height (pagination)
        before: Option<u64>,
    },
    /// one transaction by id
    TxById(Hash),
    /// a block height, block hash, transaction id or address
    Search(String),
    Block(u64),
    Validators,
    Account(Address),
    /// the public key of an address
    PublicKey(Address),
    /// transactions involving an address (sent or received), newest first
    AccountTxs(Address),
    /// most recent transactions on the chain
    RecentTxs {
        limit: usize,
    },
    Genesis,
    Faucet {
        to: Address,
        ip: String,
    },
    /// signed transaction submitted by a wallet
    Tx(Tx),
    /// result of a contract transaction
    Receipt(Hash),
    /// a contract: code, deployer, balance, storage
    Contract(Address),
    /// one token, and what `holder` has of it
    Token {
        token: Address,
        holder: Option<Address>,
    },
    /// the tokens of an address
    Tokens(Address),
    /// coins that contracts sent from or to an address
    Sent(Address),
    /// movements of the tokens of an address, or of one token
    TokenMoves {
        of: Address,
        by_token: bool,
    },
    /// read-only contract call (nothing is changed or broadcast)
    View {
        contract: Address,
        method: String,
        input: Vec<u8>,
        caller: Address,
        /// Some: a trial of a call that sends so many units along (`POST /api/try`)
        trial: Option<u64>,
    },
}

pub struct ApiReply {
    pub status: u16,
    pub ctype: &'static str,
    pub body: Vec<u8>,
}

pub fn ok_json(v: serde_json::Value) -> ApiReply {
    ApiReply {
        status: 200,
        ctype: "application/json",
        body: v.to_string().into_bytes(),
    }
}

pub fn err(status: u16, msg: &str) -> ApiReply {
    ApiReply {
        status,
        ctype: "application/json",
        body: serde_json::json!({"error": msg}).to_string().into_bytes(),
    }
}

pub fn parse_addr(s: &str) -> Option<Address> {
    read_address(s.trim().trim_matches('"')).ok()
}

pub fn tx_json(t: &Tx) -> serde_json::Value {
    let kind = match &t.body.kind {
        TxKind::Transfer { to, amount } => {
            serde_json::json!({"type": "transfer", "to": hex::encode(to), "amount": amount})
        }
        TxKind::Stake { amount } => serde_json::json!({"type": "stake", "amount": amount}),
        TxKind::Unstake { amount } => serde_json::json!({"type": "unstake", "amount": amount}),
        TxKind::Unjail => serde_json::json!({"type": "unjail"}),
        TxKind::Delegate { validator, amount } => {
            serde_json::json!({"type": "delegate", "to": hex::encode(validator), "amount": amount})
        }
        TxKind::Undelegate { validator, amount } => {
            serde_json::json!({"type": "undelegate", "to": hex::encode(validator), "amount": amount})
        }
        TxKind::SetCommission { bps } => {
            serde_json::json!({"type": "set_commission", "amount": bps})
        }
        TxKind::Evidence(e) => {
            serde_json::json!({"type": "evidence", "offender": hex::encode(e.offender), "height": e.height})
        }
        TxKind::ProposalEvidence(e) => {
            serde_json::json!({"type": "proposal_evidence", "offender": hex::encode(e.offender), "height": e.height, "round": e.round})
        }
        TxKind::ClaimRewards { validator } => {
            serde_json::json!({"type": "claim_rewards", "to": hex::encode(validator)})
        }
        TxKind::Deploy {
            code,
            input,
            gas,
            admin,
        } => serde_json::json!({
            "type": "deploy",
            "to": hex::encode(crate::vm::contract_address(&t.body.from, t.body.nonce)),
            "code_bytes": code.len(),
            "code_hash": hex::encode(crate::crypto::sha3(code)),
            "input": hex::encode(input),
            "gas": gas,
            "admin": admin.map(hex::encode),
        }),
        TxKind::Upgrade {
            contract,
            code,
            input,
            gas,
        } => serde_json::json!({
            "type": "upgrade",
            "to": hex::encode(contract),
            "code_bytes": code.len(),
            "code_hash": hex::encode(crate::crypto::sha3(code)),
            "input": hex::encode(input),
            "gas": gas,
        }),
        TxKind::SetAdmin { contract, admin } => serde_json::json!({
            "type": "set_admin",
            "to": hex::encode(contract),
            "admin": admin.map(hex::encode),
        }),
        TxKind::Call {
            contract,
            method,
            input,
            amount,
            gas,
        } => serde_json::json!({
            "type": "call",
            "to": hex::encode(contract),
            "method": method,
            "input": hex::encode(input),
            "amount": amount,
            "gas": gas,
        }),
    };
    serde_json::json!({
        "id": hex::encode(t.id()),
        "from": hex::encode(t.sender()),
        "fee": t.body.fee,
        "nonce": t.body.nonce,
        "kind": kind,
        "sig_bytes": t.sig.len(),
    })
}

/// One transaction as an explorer row: who, what, to whom, how much, and where it was finalized.
pub fn tx_row(b: &Block, t: &Tx) -> serde_json::Value {
    let mut v = tx_json(t);
    v["height"] = serde_json::json!(b.header.height);
    v["time"] = serde_json::json!(b.header.time);
    v
}

pub fn receipt_json(r: &crate::vm::Receipt, height: u64) -> serde_json::Value {
    serde_json::json!({
        "tx": hex::encode(r.tx),
        "height": height,
        "ok": r.ok,
        "gas_used": r.gas_used,
        "return": hex::encode(&r.ret),
        "return_text": printable(&r.ret),
        "events": r.events.iter().map(|e| serde_json::json!({
            "contract": hex::encode(e.contract),
            "topic": hex::encode(&e.topic),
            "topic_text": printable(&e.topic),
            "data": hex::encode(&e.data),
        })).collect::<Vec<_>>(),
        "error": r.error,
        "contract": r.contract.map(hex::encode),
    })
}

/// The bytes as text if they are short printable UTF-8 (names, messages), else null.
pub fn printable(b: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(b).ok()?;
    (!s.is_empty() && s.len() <= 256 && s.chars().all(|c| !c.is_control())).then(|| s.to_string())
}

pub fn block_summary(b: &Block) -> serde_json::Value {
    serde_json::json!({
        "height": b.header.height,
        "hash": hex::encode(b.header.hash()),
        "time": b.header.time,
        "round": b.header.round,
        "proposer": hex::encode(b.header.proposer),
        "txs": b.txs.len(),
        "votes": b.votes.len(),
        "bytes": crate::codec::to_vec(b).map(|v| v.len()).unwrap_or(0),
    })
}

pub fn block_full(b: &Block) -> serde_json::Value {
    let mut v = block_summary(b);
    v["prev"] = serde_json::json!(hex::encode(b.header.prev));
    v["state_root"] = serde_json::json!(hex::encode(b.header.state_root));
    v["voters"] = serde_json::json!(
        b.votes
            .iter()
            .map(|x| hex::encode(x.validator))
            .collect::<Vec<_>>()
    );
    v["transactions"] = serde_json::json!(b.txs.iter().map(tx_json).collect::<Vec<_>>());
    v
}

fn route(method: Method, url: &str, body: String, ip: String) -> Result<ApiReq, ApiReply> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    use Method::{Get, Post};
    match (method, parts.as_slice()) {
        (Get, ["api", "status"]) => Ok(ApiReq::Status),
        (Get, ["api", "blocks"]) => {
            let q = |k: &str| {
                query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix(k))
                    .and_then(|v| v.parse().ok())
            };
            Ok(ApiReq::Blocks {
                limit: q("limit=").unwrap_or(20) as usize,
                before: q("before="),
            })
        }
        (Get, ["api", "tx", id]) => parse_addr(id)
            .map(ApiReq::TxById)
            .ok_or_else(|| err(400, "bad transaction id (64 hex chars)")),
        (Get, ["api", "search", q]) => Ok(ApiReq::Search(q.trim().to_string())),
        (Get, ["api", "block", h]) => h
            .parse()
            .map(ApiReq::Block)
            .map_err(|_| err(400, "bad height")),
        (Get, ["api", "validators"]) => Ok(ApiReq::Validators),
        (Get, ["api", "account", a]) => parse_addr(a)
            .map(ApiReq::Account)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "account", a, "public-key"]) => parse_addr(a)
            .map(ApiReq::PublicKey)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "account", a, "txs"]) => parse_addr(a)
            .map(ApiReq::AccountTxs)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "account", a, "tokens"]) => parse_addr(a)
            .map(ApiReq::Tokens)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (
            Get,
            [
                "api",
                what @ ("account" | "token"),
                a,
                "token-transfers" | "transfers",
            ],
        ) if (*what == "token") == (parts[3] == "transfers") => parse_addr(a)
            .map(|of| ApiReq::TokenMoves {
                of,
                by_token: *what == "token",
            })
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "token", t]) => {
            let holder = query.split('&').find_map(|kv| kv.strip_prefix("holder="));
            let holder = match holder.map(parse_addr) {
                Some(None) => return Err(err(400, "bad holder address (64 hex chars)")),
                h => h.flatten(),
            };
            parse_addr(t)
                .map(|token| ApiReq::Token { token, holder })
                .ok_or_else(|| err(400, "bad address (64 hex chars)"))
        }
        (Get, ["api", "account", a, "contract-payments"]) => parse_addr(a)
            .map(ApiReq::Sent)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "txs"]) => {
            let limit = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("limit="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(20);
            Ok(ApiReq::RecentTxs { limit })
        }
        (Get, ["api", "genesis"]) => Ok(ApiReq::Genesis),
        (Get, ["api", "receipt", id]) => parse_addr(id)
            .map(ApiReq::Receipt)
            .ok_or_else(|| err(400, "bad transaction id (64 hex chars)")),
        (Get, ["api", "contract", a]) => parse_addr(a)
            .map(ApiReq::Contract)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Post, ["api", what @ ("view" | "try")]) => {
            let v: serde_json::Value = serde_json::from_str(&body).map_err(|_| {
                err(
                    400,
                    "body must be JSON: {contract, method, input?, caller?}, for a trial also {amount?}",
                )
            })?;
            let field = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
            let contract =
                parse_addr(field("contract")).ok_or_else(|| err(400, "bad contract address"))?;
            let input = hex::decode(field("input")).map_err(|_| err(400, "input must be hex"))?;
            if input.len() > crate::vm::MAX_INPUT_BYTES {
                return Err(err(400, "input too long"));
            }
            let caller = if field("caller").is_empty() {
                [0; 32]
            } else {
                parse_addr(field("caller")).ok_or_else(|| err(400, "bad caller address"))?
            };
            let amount = match v.get("amount") {
                None => 0,
                Some(a) => (a.as_u64()).ok_or_else(|| err(400, "amount must be a number"))?,
            };
            Ok(ApiReq::View {
                contract,
                method: field("method").to_string(),
                input,
                caller,
                trial: (*what == "try").then_some(amount),
            })
        }
        (Post, ["api", "faucet"]) => {
            let raw = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("address").and_then(|a| a.as_str()).map(String::from))
                .unwrap_or(body);
            parse_addr(&raw)
                .map(|to| ApiReq::Faucet { to, ip })
                .ok_or_else(|| err(400, "bad address (64 hex chars)"))
        }
        (Post, ["api", "tx"]) => {
            let raw = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("tx").and_then(|a| a.as_str()).map(String::from))
                .unwrap_or(body);
            let bytes = hex::decode(raw.trim().trim_matches('"'))
                .map_err(|_| err(400, "tx must be hex"))?;
            crate::crypto::de::<Tx>(&bytes)
                .map(ApiReq::Tx)
                .ok_or_else(|| err(400, "cannot decode transaction"))
        }
        _ => Err(err(404, "not found")),
    }
}

/// Requests per second allowed per client IP (loopback exempt), with a burst of API_BURST. The node
/// answers API calls on its consensus thread, so one client must not be able to keep it busy.
const API_RATE: f64 = 20.0;
const API_BURST: f64 = 60.0;

struct RateLimit(Mutex<HashMap<IpAddr, (f64, Instant)>>);
impl RateLimit {
    fn allow(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() {
            return true;
        }
        let now = Instant::now();
        let mut m = self.0.lock().unwrap();
        if m.len() > 50_000 {
            m.retain(|_, (_, t)| now.duration_since(*t).as_secs_f64() < API_BURST / API_RATE);
        }
        let (tokens, last) = m.entry(ip).or_insert((API_BURST, now));
        *tokens = (*tokens + now.duration_since(*last).as_secs_f64() * API_RATE).min(API_BURST);
        *last = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

pub fn serve(addr: &str, most: usize, ev: Door<Ev>) {
    let l = TcpListener::bind(addr)
        .unwrap_or_else(|e| crate::node::port_taken("--http", addr, e.to_string()));
    let limit = RateLimit(Mutex::new(HashMap::new()));
    http::serve(l, most, move |rq, from| handle(rq, from, &limit, &ev));
}

/// The key per-address limits are counted under: the IPv4 address, or the /64 of an IPv6 address
/// (one customer usually holds a whole /64, i.e. 2^64 addresses, so per-address limits on IPv6 would
/// not limit anyone). IPv4-mapped IPv6 counts as IPv4; loopback stays loopback.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            if v6.is_loopback() {
                return ip;
            }
            let s = v6.segments();
            IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

/// The client's address (as a limit key, see `limit_key`). A request that arrives from this machine (loopback) may come through a proxy or tunnel here,
/// which brings every visitor from 127.0.0.1. A header then names the visitor, so rate limits and the faucet's cooldown count for each visitor and
/// not for all together (nginx and Caddy were not known up to v0.33, AUDIT_PREP F72). Of `X-Forwarded-For` only the last address counts: that is the
/// one the proxy itself saw, while anybody can send the ones before it. Cloudflare's tunnel sends that too, and `CF-Connecting-IP`. On any other
/// connection the headers are ignored, so a remote client cannot pick its own address.
fn client_ip(rq: &Request, from: IpAddr) -> IpAddr {
    if !from.is_loopback() {
        return from;
    }
    let last = |name| {
        let l = rq.headers.iter().rfind(|(n, _)| n == name)?;
        l.1.rsplit(',').next()?.trim().parse::<IpAddr>().ok()
    };
    let named = ["x-forwarded-for", "cf-connecting-ip", "x-real-ip"]
        .into_iter()
        .find_map(last);
    named.map_or(from, limit_key)
}

/// True unless the request carries an Origin header for a different host. Browsers send Origin on
/// cross-site POSTs; tools such as curl and the qchain CLI send none.
fn same_origin(rq: &Request) -> bool {
    match rq.header("origin") {
        None => true,
        Some(o) => {
            let host = o.split("://").nth(1).unwrap_or("").trim_end_matches('/');
            (rq.header("host")).is_some_and(|h| h.eq_ignore_ascii_case(host))
        }
    }
}

fn handle(rq: &Request, from: IpAddr, limit: &RateLimit, ev: &Door<Ev>) -> Reply {
    let peer = client_ip(rq, from);
    let url = rq.url.as_str();
    let method = match rq.method {
        Method::Head => Method::Get, // the server leaves the body away
        m => m,
    };
    let is_get = method == Method::Get;
    // a wallet that is a file of its own (`wallet_file`) sends these. Whoever may read may also ask what a call would do, and a
    // transaction carries its signature
    let anywhere = matches!(url, "/api/tx" | "/api/view" | "/api/try");
    let page = |ctype, body: &[u8]| ApiReply {
        status: 200,
        ctype,
        body: body.to_vec(),
    };
    let reply = if !limit.allow(peer) {
        err(429, "too many requests; slow down")
    } else if !is_get && !anywhere && !same_origin(rq) {
        // a web page on another site must not make visitors' browsers call the faucet (it would
        // spend the faucet from each visitor's IP address, getting round the per-IP cooldown)
        err(403, "cross-site requests are not accepted")
    } else if url == "/" || url.starts_with("/?") {
        page("text/html; charset=utf-8", EXPLORER.as_bytes())
    } else if url == "/wallet" || url.starts_with("/wallet?") {
        page("text/html; charset=utf-8", WALLET.as_bytes())
    } else if let Some((_, ctype, body)) = FILES.iter().find(|f| f.0 == url) {
        page(ctype, body)
    } else {
        let body = String::from_utf8_lossy(&rq.body).into_owned();
        match route(method, url, body, peer.to_string()) {
            Err(e) => e,
            Ok(req) => {
                let (tx, rx) = channel();
                let sent = ev.send_api(Ev::Api { req, reply: tx });
                (sent.ok())
                    .and_then(|_| rx.recv_timeout(Duration::from_secs(5)).ok())
                    .unwrap_or_else(|| err(503, "node busy"))
            }
        }
    };
    let keep = match reply.ctype {
        WOFF2 => "public, max-age=31536000, immutable",
        // pages and data change with every block and every upgrade: always revalidate
        _ => "no-cache",
    };
    let mut headers = vec![
        ("Content-Type", reply.ctype),
        ("Cache-Control", keep),
        // the wallet page holds keys: no framing by other sites (clickjacking), no MIME sniffing
        ("X-Frame-Options", "DENY"),
        ("Content-Security-Policy", PAGE_RULES),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
    ];
    if is_get || anywhere {
        // public read API: any site may read it. The faucet is same-origin only,
        // so a web page a visitor happens to open cannot spend it in their name.
        headers.push(("Access-Control-Allow-Origin", "*"));
    }
    Reply {
        status: reply.status,
        headers: headers
            .into_iter()
            .map(|(n, v)| (n, v.to_string()))
            .collect(),
        body: reply.body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_rate_limit_per_ip() {
        let l = RateLimit(Mutex::new(HashMap::new()));
        let a: IpAddr = "198.51.100.1".parse().unwrap();
        let allowed = (0..200).filter(|_| l.allow(a)).count();
        assert!(
            (API_BURST as usize..API_BURST as usize + 5).contains(&allowed),
            "burst then refused: {allowed}"
        );
        assert!(
            l.allow("198.51.100.2".parse().unwrap()),
            "others unaffected"
        );
        assert!(
            (0..1000).all(|_| l.allow("127.0.0.1".parse().unwrap())),
            "loopback exempt"
        );
    }

    #[test]
    fn whose_request_it_is() {
        let rq = |headers: &[(&str, &str)]| Request {
            method: Method::Get,
            url: "/".into(),
            headers: headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            body: vec![],
        };
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let (here, far) = (ip("127.0.0.1"), ip("203.0.113.1"));
        let nginx = [("x-forwarded-for", "1.1.1.1, 198.51.100.7")];
        assert_eq!(client_ip(&rq(&nginx), here), ip("198.51.100.7"));
        assert_eq!(client_ip(&rq(&nginx), far), far, "not from a proxy here");
        // a visitor of nginx who says that he comes through Cloudflare
        let both = [
            ("cf-connecting-ip", "9.9.9.9"),
            ("x-forwarded-for", "198.51.100.7"),
        ];
        assert_eq!(client_ip(&rq(&both), here), ip("198.51.100.7"));
        let two = [
            ("x-forwarded-for", "1.1.1.1"),
            ("x-forwarded-for", "198.51.100.7"),
        ];
        assert_eq!(client_ip(&rq(&two), here), ip("198.51.100.7"));
        let cf = [("cf-connecting-ip", "2001:db8:1:2:3::4")];
        assert_eq!(client_ip(&rq(&cf), here), ip("2001:db8:1:2::"));
        assert_eq!(
            client_ip(&rq(&[("x-real-ip", "198.51.100.8")]), here),
            ip("198.51.100.8")
        );
        assert_eq!(client_ip(&rq(&[]), here), here);
        assert_eq!(
            client_ip(&rq(&[("x-forwarded-for", "unknown")]), here),
            here
        );
    }

    /// The pages load nothing from other sites and have no script written into them: with `PAGE_RULES` a browser
    /// would refuse either, and the page would not work.
    #[test]
    fn pages_keep_their_own_rules() {
        assert!(!PAGE_RULES.contains("script-src 'self' 'unsafe") && !PAGE_RULES.contains("eval"));
        for page in [EXPLORER, WALLET] {
            for tag in page.split("<script").skip(1) {
                assert!(
                    tag.starts_with(" src=\"/") && tag.contains("\"></script>"),
                    "{tag}"
                );
            }
            for on in ["onclick=", "onload=", "onerror=", "javascript:", "@import"] {
                assert!(!page.contains(on), "{on}");
            }
            for (i, _) in page
                .match_indices("src=\"")
                .chain(page.match_indices("href=\""))
            {
                let url = page[i..].split('"').nth(1).unwrap();
                assert!(
                    url.starts_with('/')
                        || url.starts_with('#')
                        || url.starts_with("data:image/svg"),
                    "{url}"
                );
                if let Some(f) = url.strip_prefix("/ui/") {
                    assert!(
                        FILES.iter().any(|x| x.0 == format!("/ui/{f}")),
                        "{url} is not served"
                    );
                }
            }
        }
        let css = std::str::from_utf8(FILES[1].2).unwrap();
        for (i, _) in css.match_indices("url(") {
            let url = css[i + 4..].split(')').next().unwrap();
            assert!(FILES.iter().any(|x| x.0 == url), "{url} is not served");
        }
    }

    /// The wallet knows shared wallets, pools and collections by the hash of their code. If a contract is built anew, the page must know the new hash (and keep
    /// the old one: those on the chain do not change).
    #[test]
    fn pages_know_the_contracts_they_use() {
        let get = |name: &str| FILES.iter().find(|f| f.0 == name).unwrap().2;
        let js = std::str::from_utf8(get("/ui/ui.js")).unwrap();
        for (list, file) in [
            ("MULTISIG", "/ui/multisig-1.wasm"),
            ("EXCHANGE", "/ui/exchange-1.wasm"),
            ("COLLECTION", "/ui/collection-1.wasm"),
        ] {
            let hash = hex::encode(sha3(get(file)));
            // the list and the name of the file stand in one line
            let line = js
                .lines()
                .find(|l| l.contains(&format!("{list} = [")))
                .unwrap();
            assert!(
                line.contains(&format!("'{hash}'")) && line.contains(file),
                "{list} in ui.js needs {hash}"
            );
        }
    }

    #[test]
    fn the_wallet_file_needs_nothing_else() {
        for (b, t) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(base64(b.as_bytes()), t);
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xbf]), "+/+/");
        let f = wallet_file();
        // the one in the repository is this one: `cargo run --release -- wallet-file --out wallet/qchain-wallet.html`
        assert!(
            f == include_str!("../wallet/qchain-wallet.html"),
            "wallet/qchain-wallet.html is old"
        );
        for no in [
            "src=\"/",
            "<link rel=\"stylesheet",
            "url(/",
            "preload",
            "<script src",
        ] {
            assert!(!f.contains(no), "{no}");
        }
        assert_eq!(
            (f.matches("<script>").count(), f.matches("'sha256-").count()),
            (6, 6)
        );
        let rules = f
            .split("Content-Security-Policy\" content=\"")
            .nth(1)
            .unwrap();
        let rules = rules.split('"').next().unwrap();
        assert!(rules.starts_with("default-src 'none'; script-src 'sha256-"));
        assert!(!rules.contains("script-src 'self'") && !rules.contains("eval"));
        assert!(!rules.split(';').nth(1).unwrap().contains("unsafe"));
    }

    /// The numbers with which a wallet file checks what a node says are those of the rules.
    #[test]
    fn the_wallet_file_knows_the_rules() {
        let js = FILES
            .iter()
            .find(|f| f.0 == "/ui/wallet-page.js")
            .unwrap()
            .2;
        let js = std::str::from_utf8(js).unwrap();
        let (a, b) = (crate::rules::rules(3), crate::rules::rules(5));
        let n = |x: u64| match x {
            1_000_000 => "1e6".to_string(),
            100_000 => "1e5".to_string(),
            x => x.to_string(),
        };
        let want = format!(
            "const COUNTS = {{coin: [{}, {}], decimals: [{}, {}], min_fee: [{}, {}], gas_per_unit: [{}, {}]}};",
            n(a.coin),
            n(b.coin),
            a.decimals,
            b.decimals,
            n(a.relay_fee),
            n(b.relay_fee),
            n(a.gas_per_unit),
            n(b.gas_per_unit)
        );
        assert!(js.contains(&want), "{want}");
        for p in 0..9 {
            assert_eq!(crate::rules::known(p), [1, 2, 3, 5].contains(&p));
        }
        assert_eq!(js.matches("[1, 2, 3, 5].includes(s.protocol)").count(), 2);
    }

    #[test]
    fn ipv6_limits_count_per_64() {
        let k = |s: &str| limit_key(s.parse().unwrap());
        assert_eq!(k("2001:db8:1:2::1"), k("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_ne!(k("2001:db8:1:2::1"), k("2001:db8:1:3::1"));
        assert_eq!(k("::ffff:198.51.100.7"), k("198.51.100.7"));
        assert!(k("::1").is_loopback());
        assert_eq!(k("198.51.100.7"), "198.51.100.7".parse::<IpAddr>().unwrap());
        // a whole /64 shares one bucket
        let l = RateLimit(Mutex::new(HashMap::new()));
        let allowed = (0..200u16)
            .filter(|i| l.allow(k(&format!("2001:db8:1:2::{i:x}"))))
            .count();
        assert!(allowed <= API_BURST as usize + 5, "{allowed}");
    }
}
