//! HTTP JSON API + block explorer page + faucet endpoint.
//! Read-only except POST /api/faucet. Requests are forwarded to the node loop, so the API
//! always reflects exactly the node's finalized state.
//!
//!   GET  /                    explorer (single page)
//!   GET  /api/status          chain + node status
//!   GET  /api/blocks?limit=N  latest blocks
//!   GET  /api/block/<height>  one block with its transactions
//!   GET  /api/validators      validator set, stake, jail/slash status, unbonding
//!   GET  /api/account/<hex>   balance, nonce, stake
//!   GET  /api/genesis         genesis.bin (for new nodes joining)
//!   POST /api/faucet          body: hex address -> test coins (rate-limited)
//!   POST /api/tx              body: hex of a signed transaction (what the browser wallet sends)
//!   GET  /wallet              the browser wallet

use crate::chain::{Block, Tx, TxKind};
use crate::crypto::*;
use crate::node::Ev;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

const EXPLORER: &str = include_str!("explorer.html");
const WALLET: &str = include_str!("wallet.html");
const WALLET_JS: &str = include_str!("wallet.js");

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
    hex::decode(s.trim().trim_matches('"'))
        .ok()?
        .try_into()
        .ok()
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

fn route(
    method: &tiny_http::Method,
    url: &str,
    body: String,
    ip: String,
) -> Result<ApiReq, ApiReply> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    use tiny_http::Method::*;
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
        (Get, ["api", "search", q]) => Ok(ApiReq::Search(q.trim().to_lowercase())),
        (Get, ["api", "block", h]) => h
            .parse()
            .map(ApiReq::Block)
            .map_err(|_| err(400, "bad height")),
        (Get, ["api", "validators"]) => Ok(ApiReq::Validators),
        (Get, ["api", "account", a]) => parse_addr(a)
            .map(ApiReq::Account)
            .ok_or_else(|| err(400, "bad address (64 hex chars)")),
        (Get, ["api", "account", a, "txs"]) => parse_addr(a)
            .map(ApiReq::AccountTxs)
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

pub fn serve(addr: &str, ev: Sender<Ev>) {
    let server = tiny_http::Server::http(addr).expect("http bind");
    thread::spawn(move || {
        for mut rq in server.incoming_requests() {
            let url = rq.url().to_string();
            let reply = if url == "/" || url.starts_with("/?") {
                ApiReply {
                    status: 200,
                    ctype: "text/html; charset=utf-8",
                    body: EXPLORER.as_bytes().to_vec(),
                }
            } else if url == "/wallet" || url.starts_with("/wallet?") {
                ApiReply {
                    status: 200,
                    ctype: "text/html; charset=utf-8",
                    body: WALLET.as_bytes().to_vec(),
                }
            } else if url == "/wallet.js" {
                ApiReply {
                    status: 200,
                    ctype: "text/javascript; charset=utf-8",
                    body: WALLET_JS.as_bytes().to_vec(),
                }
            } else {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(
                    &mut std::io::Read::take(rq.as_reader(), 16384),
                    &mut body,
                );
                let ip = rq
                    .remote_addr()
                    .map(|a| a.ip().to_string())
                    .unwrap_or_default();
                match route(rq.method(), &url, body, ip) {
                    Err(e) => e,
                    Ok(req) => {
                        let (tx, rx) = channel();
                        if ev.send(Ev::Api { req, reply: tx }).is_err() {
                            break;
                        }
                        rx.recv_timeout(Duration::from_secs(5))
                            .unwrap_or_else(|_| err(503, "node busy"))
                    }
                }
            };
            let resp = tiny_http::Response::from_data(reply.body)
                .with_status_code(reply.status)
                .with_header(tiny_http::Header::from_bytes("Content-Type", reply.ctype).unwrap())
                .with_header(
                    tiny_http::Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap(),
                )
                // pages and data change with every block and every upgrade: always revalidate
                .with_header(tiny_http::Header::from_bytes("Cache-Control", "no-cache").unwrap())
                // the wallet page holds keys: no framing by other sites (clickjacking), no MIME sniffing
                .with_header(tiny_http::Header::from_bytes("X-Frame-Options", "DENY").unwrap())
                .with_header(
                    tiny_http::Header::from_bytes(
                        "Content-Security-Policy",
                        "frame-ancestors 'none'",
                    )
                    .unwrap(),
                )
                .with_header(
                    tiny_http::Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap(),
                );
            let _ = rq.respond(resp);
        }
    });
}
