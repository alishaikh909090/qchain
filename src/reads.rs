//! Answers from stored blocks, on threads of their own. Up to v0.33 the node's one thread read them, and that is the thread that votes: `/api/status` alone read
//! the last 100 blocks, which is 160 MB when they are full and no longer in memory, and an answer to a peer that catches up read 200
//! (AUDIT_PREP F73). Nothing here changes anything.
use crate::api::*;
use crate::blocklog::BlockView;
use crate::chain::{Block, ViewSnapshot};
use crate::crypto::{Address, Hash, short};
use crate::store::{BY_HOLDER, BY_TOKEN, BY_TX, Store};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Longest list the HTTP API returns (account history, recent transactions).
pub const LIST_MAX: usize = 100;
/// Longest list of token movements.
pub const TOKEN_MOVES_MAX: usize = 50;

/// What there is to read, as of one moment.
#[derive(Clone)]
pub struct Reads {
    pub blocks: BlockView,
    pub store: Arc<Store>,
    pub short: Arc<Summaries>,
}

/// Lines of the block list: a final block never changes, so each is made once.
#[derive(Default)]
pub struct Summaries(Mutex<HashMap<usize, Value>>);
impl Summaries {
    const MOST: usize = 5000;
    fn get(&self, v: &BlockView, h: usize) -> Option<Value> {
        // the newest one still gets votes
        let settled = h + 2 < v.len();
        if settled && let Some(x) = self.0.lock().unwrap().get(&h) {
            return Some(x.clone());
        }
        let x = block_summary(&v.full(h)?);
        if settled {
            let mut l = self.0.lock().unwrap();
            if l.len() >= Self::MOST {
                l.clear();
            }
            l.insert(h, x.clone());
        }
        Some(x)
    }
}

/// Blocks one after the other for a list that says heights, newest first: transactions of one block follow each other, and it is read once.
struct OneByOne<'a>(&'a BlockView, Option<(u64, Arc<Block>)>);
impl OneByOne<'_> {
    fn get(&mut self, h: u64) -> Option<Arc<Block>> {
        if self.1.as_ref().is_none_or(|x| x.0 != h) {
            self.1 = Some((h, self.0.get(h as usize)?));
        }
        self.1.as_ref().map(|x| x.1.clone())
    }
}

const NO_INDEX: &str = "is not enabled on this node (--role validator); ask an RPC node";

impl Reads {
    /// None: this question is not one for stored blocks.
    pub fn answer(&self, rq: &ApiReq) -> Option<ApiReply> {
        let index = |what: &str| {
            (!self.store.role.indexes()).then(|| err(404, &format!("{what} {NO_INDEX}")))
        };
        let rows = |l: Vec<(u64, u32)>| {
            let mut b = OneByOne(&self.blocks, None);
            let row = |(h, i): (u64, u32)| {
                let b = b.get(h)?;
                Some(tx_row(&b, b.txs.get(i as usize)?))
            };
            ok_json(json!(l.into_iter().filter_map(row).collect::<Vec<_>>()))
        };
        Some(match rq {
            ApiReq::Blocks { limit, before } => {
                let n = self.blocks.len();
                let n = before.map_or(n, |b| usize::try_from(b).unwrap_or(n).min(n));
                let l = (n.saturating_sub((*limit).min(LIST_MAX))..n).rev();
                let l = l.filter_map(|h| self.short.get(&self.blocks, h));
                ok_json(json!(l.collect::<Vec<_>>()))
            }
            ApiReq::Block(h) => {
                let b = usize::try_from(*h).ok().and_then(|h| self.blocks.full(h));
                b.map_or_else(|| err(404, "no such block"), |b| ok_json(block_full(&b)))
            }
            ApiReq::TxById(id) => self.tx(id),
            ApiReq::AccountTxs(a) => {
                index("account history").unwrap_or_else(|| rows(self.store.addr_txs(a, LIST_MAX)))
            }
            ApiReq::RecentTxs { limit } => rows(self.store.recent_txs((*limit).clamp(1, LIST_MAX))),
            ApiReq::Sent(a) => index("account history").unwrap_or_else(|| {
                let l = self.store.sent(BY_HOLDER, a, TOKEN_MOVES_MAX);
                let mut b = OneByOne(&self.blocks, None);
                let row = |(h, i, from, to, amount): (u64, u32, Address, Address, u64)| {
                    let b = b.get(h)?;
                    let tx = b.txs.get(i as usize)?;
                    Some(json!({
                        "tx": hex::encode(tx.id()), "height": h, "time": b.header.time,
                        "from": hex::encode(from), "to": hex::encode(to), "amount": amount,
                    }))
                };
                let l: Vec<_> = l.into_iter().filter_map(row).collect();
                ok_json(json!({"from_block": self.store.sent_from(), "payments": l}))
            }),
            _ => return None,
        })
    }

    fn tx(&self, id: &Hash) -> ApiReply {
        let Some((h, i)) = self.store.tx_loc(id) else {
            return match self.store.role.indexes() {
                true => err(404, "no transaction with that id"),
                false => err(404, &format!("transaction lookup {NO_INDEX}")),
            };
        };
        let Some(b) = self.blocks.get(h as usize) else {
            return err(404, "block not readable");
        };
        // the index is derived data: check it points at this very transaction
        let Some(t) = b.txs.get(i as usize).filter(|t| t.id() == *id) else {
            println!(
                "index of tx {} points at block {h} position {i}, which holds another transaction: run `qchain db verify`",
                short(id)
            );
            return err(
                500,
                "transaction index is inconsistent; the operator was told",
            );
        };
        let mut v = tx_row(&b, t);
        v["index"] = json!(i);
        v["block_hash"] = json!(hex::encode(b.header.hash()));
        v["confirmations"] = json!(self.blocks.len() as u64 - h);
        v["bytes"] = json!(crate::codec::to_vec(t).map(|x| x.len()).unwrap_or(0));
        v["carries_pubkey"] = json!(t.pk.is_some());
        if let Some((rh, r)) = self.store.receipt(id) {
            v["receipt"] = receipt_json(&r, rh);
            let sent = self.store.sent(BY_TX, id, usize::MAX);
            let row = |x: &(u64, u32, Address, Address, u64)| json!({"from": hex::encode(x.2), "to": hex::encode(x.3), "amount": x.4});
            // in the order they were made; null if this node was not looking then
            v["receipt"]["sent"] = (h >= self.store.sent_from())
                .then(|| sent.iter().rev().map(row).collect::<Vec<_>>())
                .into();
        }
        ok_json(v)
    }

    /// Movements of the tokens of an address, or of one token, with what the tokens say about themselves.
    pub fn token_moves(&self, s: &ViewSnapshot, of: &Address, by_token: bool) -> ApiReply {
        let by = if by_token { BY_TOKEN } else { BY_HOLDER };
        let (mut rows, mut tokens) = (vec![], vec![]);
        let mut blocks = OneByOne(&self.blocks, None);
        for (h, i, e) in self.store.token_moves(by, of, TOKEN_MOVES_MAX) {
            // the index says where; the transaction, its receipt and the block say what
            let mut row = || {
                let b = blocks.get(h)?;
                let id = b.txs.get(i as usize)?.id();
                let (_, r) = self.store.receipt(&id)?;
                let m = crate::tokens::Move::of(r.events.get(e as usize)?)?;
                let row = json!({
                    "tx": hex::encode(id), "height": h, "time": b.header.time,
                    "token": hex::encode(m.token), "from": hex::encode(m.from), "to": hex::encode(m.to),
                    "amount": m.amount.to_string(),
                });
                Some((m.token, row))
            };
            let Some((token, row)) = row() else { continue };
            if !tokens.contains(&token) {
                tokens.push(token);
            }
            rows.push(row);
        }
        let known: serde_json::Map<_, _> = crate::tokens::describe_all(s, &tokens, None)
            .into_iter()
            .map(|x| (x["address"].as_str().unwrap_or("").to_string(), x))
            .collect();
        ok_json(json!({"transfers": rows, "tokens": known}))
    }
}

/// Blocks in one reply to a peer that catches up.
pub const SYNC_BATCH: usize = 200;
/// Bytes of blocks in one; whoever needs more asks again. Counting blocks alone let a batch of busy blocks (~1 MB each) exceed the
/// largest frame (p2p MAX_FRAME, 16 MiB), so a node behind a loaded chain could never catch up (review finding R2, v0.19.2). It was 8 MiB up to v0.33: the
/// node held that much, several times over, for everybody who asked and did not read. To execute what is in 2 MiB takes longer than to ask again.
const SYNC_BYTES: usize = 2 << 20;

/// Heights to send for a peer's `GetBlocks { from }`: `from` (at least 1) up to SYNC_BATCH blocks
/// plus one extra, whose last_commit is the certificate of the last block wanted. `from` is chosen
/// by the peer: any u64 must be safe here (u64::MAX once overflowed `start + SYNC_BATCH` and the
/// overflow check killed the node).
pub fn sync_range(from: u64, have: usize) -> Option<(usize, usize)> {
    let start = usize::try_from(from.max(1)).ok()?;
    let end = start.saturating_add(SYNC_BATCH + 1).min(have);
    (start < end).then_some((start, end))
}

/// The blocks to answer `GetBlocks { from }` with: `sync_range`, cut to SYNC_BYTES, but always at
/// least two when there are two (the second carries the first one's certificate). Two blocks of
/// the largest possible size (1,000 transactions plus 1 MiB of contract bytes, about 6.5 MB each)
/// still fit one frame.
pub fn sync_reply(blocks: &BlockView, from: u64) -> Option<Vec<Block>> {
    let (mut at, end) = sync_range(from, blocks.len())?;
    let (mut out, mut bytes) = (vec![], 0usize);
    // a few at a time, as many more as fit if the next ones are like those before
    let mut few = 2;
    while at < end {
        let l = blocks.range(at, end.min(at + few));
        if l.is_empty() {
            break;
        }
        at += l.len();
        for b in l {
            let n = crate::codec::to_vec(&b).map_or(usize::MAX, |x| x.len());
            if out.len() >= 2 && bytes.saturating_add(n) > SYNC_BYTES {
                return Some(out);
            }
            bytes = bytes.saturating_add(n);
            out.push(b);
        }
        few = (SYNC_BYTES.saturating_sub(bytes) / (bytes / out.len()).max(1)).clamp(1, SYNC_BATCH);
    }
    Some(out)
}
