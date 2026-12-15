//! Node: P2P networking with peer discovery and DoS limits, mempool, proof-of-stake BFT
//! consensus, slashing detection, sync, storage, and the HTTP API / faucet backend.
//!
//! Consensus (per height):
//!   - leader = stake-weighted pick seeded by (prev hash, height, round); rounds time out.
//!   - the leader proposes; each active validator fully validates and votes (ML-DSA sig).
//!   - SAFETY RULE: a validator votes for at most ONE block per height and persists that lock
//!     before voting. Two >2/3-stake quorums must share >1/3 of stake, so a conflicting
//!     finalization requires >1/3 of stake to double-sign, which is provable and gets slashed.
//!   - every node watches votes; a validator signing two blocks at one height is reported
//!     on-chain automatically (Evidence tx) and loses its entire stake.
//!
//! Public-network hardening:
//!   - peer discovery: nodes advertise their listen address and exchange peer lists
//!   - inbound connection cap, bounded per-peer send queues (slow peers get dropped)
//!   - per-peer message rate limit; offenders are disconnected and their identity banned
//!   - per-sender mempool cap

use crate::api::{ApiReply, ApiReq};
use crate::chain::*;
use crate::consensus::{Action, Engine, Snapshot, Timeout, VoteKind, VoteResult, timeout_ms};
use crate::crypto::*;
use crate::p2p::{self, Msg};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BLOCK_TIME: Duration = Duration::from_millis(1000);
/// Votes/proposals for rounds beyond this are ignored (bounds memory; ~1 round per 4 s).
const MAX_ROUND: u32 = 100_000;
/// After this long without finalizing, also re-gossip every vote of the recent rounds.
const STALL_GOSSIP: Duration = Duration::from_millis(6000);
const REBROADCAST: Duration = Duration::from_millis(1500);
const SYNC_GRACE: Duration = Duration::from_millis(3000);
const SYNC_BATCH: usize = 200;
const MEMPOOL_MAX: usize = 10_000;
/// Relay policy, not a consensus rule: the mempool only takes transactions paying at least this fee,
/// so flooding the network costs coins. A block holding a lower-fee tx is still valid. Evidence and
/// unjail are exempt: a reporter or a jailed validator must never be priced out of them.
pub const MIN_RELAY_FEE: u64 = 1;

/// Does this tx meet the relay fee policy?
pub fn pays_relay_fee(tx: &Tx) -> bool {
    tx.body.fee >= MIN_RELAY_FEE
        || matches!(
            tx.body.kind,
            TxKind::Evidence(_) | TxKind::ProposalEvidence(_) | TxKind::Unjail
        )
}
/// How far a proposal's header time may be ahead of this node's clock before it refuses to vote.
const MAX_CLOCK_DRIFT_MS: u64 = 15_000;
const MEMPOOL_PER_SENDER: usize = 64;
/// Local proposer policy (NOT a consensus rule): at most this many transactions in a block we propose.
/// Without it a leader packs the whole mempool; measured on a 2-core box, a ~1450-tx block took longer
/// to verify than the propose timeout and cost 3 rounds. Validators still accept larger blocks.
const MAX_PROPOSE_TXS: usize = 300;
const MAX_INBOUND: usize = 128;
/// Inbound connections (including ones still in the handshake) one IP address may hold, so a
/// single host cannot take every inbound slot or make the node do many handshakes in parallel.
const MAX_INBOUND_PER_IP: usize = 8;
/// Longest list the HTTP API returns (account history, recent transactions).
const API_LIST_MAX: usize = 100;
/// Contract receipts a node keeps for its API (the chain itself only keeps the newest block's).
const MAX_RECEIPTS: usize = 200_000;
/// Inbound handshakes allowed per IP: a burst of HS_BURST, then one per HS_REFILL. The responder
/// does an ML-KEM encapsulation and an ML-DSA signature (~0.3 ms) for every valid first message, so
/// without a rate one host could keep a node busy signing. Loopback is exempt.
const HS_BURST: f64 = 6.0;
const HS_REFILL: Duration = Duration::from_secs(2);
/// At most this many inbound handshakes in progress at once, from all addresses together.
const MAX_CONCURRENT_HANDSHAKES: usize = 32;

/// Token bucket per IP for inbound handshakes.
#[derive(Default)]
struct HsLimiter {
    buckets: HashMap<std::net::IpAddr, (f64, Instant)>,
}
impl HsLimiter {
    fn allow(&mut self, ip: std::net::IpAddr, now: Instant) -> bool {
        if ip.is_loopback() {
            return true;
        }
        if self.buckets.len() > 50_000 {
            // forget hosts whose bucket has refilled anyway
            let full = HS_REFILL.mul_f64(HS_BURST);
            self.buckets
                .retain(|_, (_, t)| now.duration_since(*t) < full);
        }
        let (tokens, last) = self.buckets.entry(ip).or_insert((HS_BURST, now));
        let refill = now.duration_since(*last).as_secs_f64() / HS_REFILL.as_secs_f64();
        *tokens = (*tokens + refill).min(HS_BURST);
        *last = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
const MAX_OUTBOUND: usize = 16;
/// A learned (non-seed) address that fails this many dial attempts in a row gives its outbound slot
/// back. Without this, addresses handed to us by any peer held all MAX_OUTBOUND slots forever, so one
/// early peer could leave a node unable to dial anyone else.
const MAX_DIAL_FAILURES: u32 = 10;
const MAX_KNOWN_PEERS: usize = 1000;
const SEND_QUEUE: usize = 4096;
const BAN_TIME: Duration = Duration::from_secs(60);
/// token bucket: (refill per second, burst)
const RATE_NODE: (f64, f64) = (500.0, 2000.0);
const RATE_CLIENT: (f64, f64) = (50.0, 200.0);
pub const FAUCET_AMOUNT: u64 = 20_000;
pub const FAUCET_COOLDOWN_BLOCKS: u64 = 100;

pub fn load_genesis(dir: &Path) -> Genesis {
    load_genesis_protocol(dir).0
}
/// genesis.bin and the protocol (rule set) it fixes for the chain.
pub fn load_genesis_protocol(dir: &Path) -> (Genesis, u32) {
    let b = fs::read(dir.join("genesis.bin")).expect("read genesis.bin");
    if b.len() > (16 << 20) {
        panic!("genesis.bin is larger than 16 MB");
    }
    crate::chain::genesis_from_bytes(&b).expect("parse genesis")
}

pub fn load_seed(dir: &Path, name: &str) -> [u8; 32] {
    let p = dir.join("keys").join(format!("{name}.seed"));
    let text = fs::read_to_string(&p).unwrap_or_else(|_| panic!("no key file keys/{name}.seed"));
    let pass = if crate::keystore::is_encrypted(&text) {
        crate::keystore::passphrase_from_env()
    } else {
        None
    };
    crate::keystore::decode(&text, pass.as_deref()).unwrap_or_else(|e| {
        eprintln!("cannot load {}: {e}", p.display());
        std::process::exit(2)
    })
}

/// True if keys/<name>.seed is stored in plain text (not encrypted at rest).
pub fn seed_is_plain(dir: &Path, name: &str) -> bool {
    fs::read_to_string(dir.join("keys").join(format!("{name}.seed")))
        .is_ok_and(|t| !crate::keystore::is_encrypted(&t))
}

/// A peer address worth dialing: parses, has a port, isn't 0.0.0.0.
pub fn valid_peer_addr(a: &str) -> bool {
    a.parse::<SocketAddr>()
        .is_ok_and(|s| s.port() != 0 && !s.ip().is_unspecified())
}

pub enum Ev {
    Up {
        pid: u64,
        tx: SyncSender<Msg>,
        pk: Vec<u8>,
        dial: bool,
    },
    In {
        pid: u64,
        msg: Msg,
    },
    Down {
        pid: u64,
    },
    Api {
        req: ApiReq,
        reply: Sender<ApiReply>,
    },
}

static NEXT_PID: AtomicU64 = AtomicU64::new(1);

/// Networking state shared between the node loop and connection/dialer threads.
struct Net {
    key: Arc<Keypair>,
    chain_id: u32,
    ev: Sender<Ev>,
    connected: Mutex<HashSet<String>>,
    dialing: Mutex<HashSet<String>>,
    /// addresses the operator configured (--seeds, peers.txt at start): dialed forever
    seeds: HashSet<String>,
    self_addrs: Mutex<HashSet<String>>,
    banned: Mutex<HashMap<Address, Instant>>,
    inbound: AtomicUsize,
    inbound_by_ip: Mutex<HashMap<std::net::IpAddr, usize>>,
    hs_limiter: Mutex<HsLimiter>,
    handshakes: AtomicUsize,
}

impl Net {
    fn is_banned(&self, a: &Address) -> bool {
        self.banned
            .lock()
            .unwrap()
            .get(a)
            .is_some_and(|t| *t > Instant::now())
    }
    /// Start a persistent dialer for `addr` (reconnects while not connected).
    fn ensure_dialer(self: &Arc<Self>, addr: String) {
        if !valid_peer_addr(&addr) || self.self_addrs.lock().unwrap().contains(&addr) {
            return;
        }
        {
            let mut d = self.dialing.lock().unwrap();
            if d.len() >= MAX_OUTBOUND || !d.insert(addr.clone()) {
                return;
            }
        }
        let net = self.clone();
        thread::spawn(move || {
            let mut failures = 0;
            loop {
                if net.self_addrs.lock().unwrap().contains(&addr) {
                    break;
                }
                if net.connected.lock().unwrap().contains(&addr) {
                    failures = 0;
                } else {
                    let ok =
                        TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_secs(5))
                            .is_ok_and(|s| run_conn(s, Some(addr.clone()), net.clone()));
                    failures = if ok { 0 } else { failures + 1 };
                    if failures >= MAX_DIAL_FAILURES && !net.seeds.contains(&addr) {
                        break; // give the slot back; the address may be learned and tried again later
                    }
                }
                thread::sleep(Duration::from_millis(2000));
            }
            net.dialing.lock().unwrap().remove(&addr);
        });
    }
}

/// Run one connection until it ends. Returns whether the handshake succeeded with another node.
fn run_conn(s: TcpStream, dial_addr: Option<String>, net: Arc<Net>) -> bool {
    let dial = dial_addr.is_some();
    let hs = if dial {
        p2p::connect(s, &net.key, net.chain_id)
    } else {
        if net.handshakes.fetch_add(1, Ordering::Relaxed) >= MAX_CONCURRENT_HANDSHAKES {
            net.handshakes.fetch_sub(1, Ordering::Relaxed);
            return false; // busy: drop the connection before doing any work for it
        }
        let r = p2p::accept(s, &net.key, net.chain_id);
        net.handshakes.fetch_sub(1, Ordering::Relaxed);
        r
    };
    let (mut r, mut w, pk) = match hs {
        Ok(x) => x,
        Err(e) => {
            // log every rejected inbound handshake, and outbound ones that failed a protocol
            // check (bad signature, bad KEM ciphertext, ...), not plain connection drops
            if !dial || e.kind() == std::io::ErrorKind::InvalidData {
                println!(
                    "  handshake rejected{}: {e}",
                    dial_addr
                        .as_deref()
                        .map(|a| format!(" (dialing {a})"))
                        .unwrap_or_default()
                );
            }
            return false;
        }
    };
    let addr = address_of(&pk);
    if addr == net.key.address() {
        if let Some(a) = dial_addr {
            net.self_addrs.lock().unwrap().insert(a); // dialed ourselves; never again
        }
        return false;
    }
    if net.is_banned(&addr) {
        return false;
    }
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = sync_channel::<Msg>(SEND_QUEUE);
    if net.ev.send(Ev::Up { pid, tx, pk, dial }).is_err() {
        return false;
    }
    thread::spawn(move || {
        for m in rx {
            if w.send(&m).is_err() {
                break;
            }
        }
        w.close();
    });
    while let Ok(msg) = r.recv() {
        if net.ev.send(Ev::In { pid, msg }).is_err() {
            break;
        }
    }
    let _ = net.ev.send(Ev::Down { pid });
    true
}

/// A node peer that has sent nothing for PEER_PING is asked for its status (every version answers
/// GetStatus); one silent for PEER_SILENT is dropped so the dialer reconnects. Without this a link
/// that dropped packets for a while stayed "connected" until TCP's own retransmission backoff gave
/// up, which delayed recovery after a partition by tens of seconds (review, v0.19.2).
const PEER_PING: Duration = Duration::from_secs(5);
const PEER_SILENT: Duration = Duration::from_secs(15);

struct Peer {
    tx: SyncSender<Msg>,
    /// when this peer last sent us anything / when we last pinged it
    last_rx: Instant,
    last_ping: Instant,
    addr: Address,
    /// Sent Hello = a node (gets gossip). Otherwise a client (gets Acks).
    node: bool,
    listen: Option<String>,
    tokens: f64,
    refill: Instant,
}

/// Read-only contract calls (`View`, `/api/view`) run on these threads, not on the consensus thread:
/// one 5M-gas view takes about 8 ms, and clients under the per-connection rate limit could
/// otherwise keep the event loop busy enough to stop finality (review finding R1, v0.19.2).
const VIEW_WORKERS: usize = 2;
/// Views waiting for a worker; past this the node answers "busy" at once.
const VIEW_QUEUE: usize = 16;

enum ViewReply {
    Peer(SyncSender<Msg>),
    Api(Sender<ApiReply>),
}

struct ViewJob {
    snap: ViewSnapshot,
    contract: Address,
    method: String,
    input: Vec<u8>,
    caller: Address,
    reply: ViewReply,
}

fn view_api_json(r: Result<crate::vm::Frame, &'static str>, height: u64) -> ApiReply {
    match r {
        Ok(o) => crate::api::ok_json(serde_json::json!({
            "ok": o.ok,
            "return": hex::encode(&o.ret),
            "return_text": crate::api::printable(&o.ret),
            "gas_used": o.gas_used,
            "error": o.error,
            "height": height,
        })),
        Err(w) => crate::api::err(400, w),
    }
}

fn view_msg(r: Result<crate::vm::Frame, &'static str>, height: u64) -> Msg {
    match r {
        Ok(o) => Msg::ViewResult {
            ok: o.ok,
            ret: o.ret,
            gas_used: o.gas_used,
            error: o.error,
            height,
        },
        Err(e) => Msg::ViewResult {
            ok: false,
            ret: vec![],
            gas_used: 0,
            error: e.to_string(),
            height,
        },
    }
}

fn start_view_workers() -> SyncSender<ViewJob> {
    let (tx, rx) = sync_channel::<ViewJob>(VIEW_QUEUE);
    let rx = Arc::new(Mutex::new(rx));
    for i in 0..VIEW_WORKERS {
        let rx = rx.clone();
        thread::Builder::new()
            .name(format!("view{i}"))
            // nested contract calls recurse on the native stack (depth 8, see vm.rs)
            .stack_size(16 << 20)
            .spawn(move || {
                loop {
                    let job = rx.lock().unwrap().recv();
                    let Ok(j) = job else { return };
                    let height = j.snap.height;
                    let r = j.snap.call(&j.contract, &j.method, j.input, j.caller);
                    match j.reply {
                        ViewReply::Peer(p) => {
                            let _ = p.try_send(view_msg(r, height));
                        }
                        ViewReply::Api(a) => {
                            let _ = a.send(view_api_json(r, height));
                        }
                    }
                }
            })
            .expect("start view worker");
    }
    tx
}

struct Node {
    name: String,
    me: Address,
    key: Arc<Keypair>,
    net: Arc<Net>,
    views: SyncSender<ViewJob>,
    advertise: Option<String>,
    chain: Chain,
    genesis_bytes: Vec<u8>,
    data: PathBuf,
    store: File,
    peers: HashMap<u64, Peer>,
    kick: RefCell<Vec<u64>>,
    known_peers: BTreeSet<String>,
    /// pending transactions with their id (hashing a 5 KB tx costs ~20 us; ids are cached so a
    /// 10,000-entry mempool is not re-hashed after every block)
    mempool: Vec<(Hash, Tx)>,
    mempool_ids: HashSet<Hash>,
    /// explorer indexes: tx id -> (height, position), block hash -> height, total transactions
    tx_index: HashMap<Hash, (u64, u32)>,
    /// address -> its transactions (height, position), oldest first: the explorer's account page
    /// used to scan the whole chain on the node's only thread for every request
    acct_index: HashMap<Address, Vec<(u64, u32)>>,
    /// the newest API_LIST_MAX transactions, oldest first
    recent_txs: std::collections::VecDeque<(u64, u32)>,
    block_index: HashMap<Hash, u64>,
    total_txs: u64,
    /// receipts of contract transactions: tx id -> (height, receipt); the newest MAX_RECEIPTS kept
    receipts: HashMap<Hash, (u64, crate::vm::Receipt)>,
    receipt_order: VecDeque<Hash>,
    /// pending transactions per sender (kept in step with `mempool`; avoids an O(mempool) scan per tx)
    pending_by: HashMap<Address, usize>,
    eng: Engine,
    /// engine state last written to disk (skip identical writes)
    persisted: Option<Vec<u8>>,
    timers: Vec<(Instant, Timeout, u32)>,
    /// leader duty waiting for BLOCK_TIME: (round, re-proposal of (hash, pol_round))
    pending_propose: Option<(u32, Option<(Hash, u32)>)>,
    last_commit: Instant,
    last_gossip: Instant,
    /// valid block bodies of this height, by hash
    props: HashMap<Hash, Block>,
    valid_cache: HashMap<Hash, bool>,
    /// post-state of each valid proposal of this height, keyed by block hash, with the tip it was
    /// executed on; lets commit skip re-executing the block
    valid_states: HashMap<Hash, (Hash, State)>,
    /// round -> (block hash, pol_round, leader signature): the first proposal seen per round
    round_props: BTreeMap<u32, (Hash, Option<u32>, Vec<u8>)>,
    /// every verified vote of this height: (kind, round, validator) -> signed votes (1; more = equivocation)
    vstore: BTreeMap<(VoteKind, u32, Address), Vec<SignedVote>>,
    reported: HashSet<Address>,
    /// precommits for the tip block, collected for the next block's last_commit
    late_votes: BTreeMap<Address, Vote>,
    late_round: u32,
    unjail_sent: u64,
    was_active: bool,
    faucet: Option<Keypair>,
    faucet_given: HashMap<String, u64>,
}

/// Blocks to send for a peer's `GetBlocks { from }`: `from` (at least 1) up to SYNC_BATCH blocks
/// plus one extra, whose last_commit is the certificate of the last block wanted. `from` is chosen
/// by the peer: any u64 must be safe here (u64::MAX once overflowed `start + SYNC_BATCH` and the
/// overflow check killed the node).
/// Rate-limit tokens a message costs: requests that make the node do or send much more than they
/// cost the sender count for more (a 5M-gas view, a batch of blocks, the whole validator list).
fn msg_cost(m: &Msg) -> f64 {
    match m {
        Msg::View { .. } => 10.0,
        Msg::GetBlocks { .. } => 20.0,
        Msg::GetValidators => 5.0,
        _ => 1.0,
    }
}

fn sync_range(from: u64, have: usize) -> Option<(usize, usize)> {
    let start = usize::try_from(from.max(1)).ok()?;
    let end = start.saturating_add(SYNC_BATCH + 1).min(have);
    (start < end).then_some((start, end))
}

/// Bytes of blocks in one sync reply. `Msg::Blocks` must fit one frame (p2p MAX_FRAME, 16 MiB);
/// counting blocks alone let a batch of busy blocks (~1 MB each) exceed it, so a node behind a
/// loaded chain could never catch up (review finding R2, v0.19.2).
const SYNC_BYTES: usize = 8 << 20;

/// The blocks to answer `GetBlocks { from }` with: `sync_range`, cut to SYNC_BYTES, but always at
/// least two when there are two (the second carries the first one's certificate). Two blocks of
/// the largest possible size (1,000 transactions plus 1 MiB of contract bytes, about 6.5 MB each)
/// still fit one frame.
fn sync_reply(blocks: &[Block], from: u64) -> Option<Vec<Block>> {
    let (start, end) = sync_range(from, blocks.len())?;
    let mut out = vec![];
    let mut bytes = 0usize;
    for b in &blocks[start..end] {
        let n = crate::codec::to_vec(b)
            .map(|x| x.len())
            .unwrap_or(usize::MAX);
        if out.len() >= 2 && bytes.saturating_add(n) > SYNC_BYTES {
            break;
        }
        bytes = bytes.saturating_add(n);
        out.push(b.clone());
    }
    Some(out)
}

/// Atomically replace tip.bin (newest block, with its votes).
fn write_tip(dir: &Path, b: &Block) {
    let tmp = dir.join("tip.bin.tmp");
    let mut f = File::create(&tmp).unwrap();
    f.write_all(&crate::codec::to_vec(b).unwrap()).unwrap();
    f.sync_all().unwrap();
    fs::rename(&tmp, dir.join("tip.bin")).unwrap();
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

impl Node {
    fn log(&self, s: String) {
        println!("[{} #{}] {}", self.name, self.chain.height(), s);
    }
    fn next_height(&self) -> u64 {
        self.chain.height() + 1
    }
    fn active(&self) -> bool {
        self.chain.state.validators.contains_key(&self.me) && self.chain.state.is_active(&self.me)
    }
    fn push(&self, pid: u64, p: &Peer, m: Msg) {
        if let Err(TrySendError::Full(_)) = p.tx.try_send(m) {
            self.kick.borrow_mut().push(pid); // peer can't keep up: drop it
        }
    }
    fn send(&self, pid: u64, m: Msg) {
        if let Some(p) = self.peers.get(&pid) {
            self.push(pid, p, m);
        }
    }
    fn broadcast(&self, m: Msg, except: Option<u64>) {
        for (pid, p) in &self.peers {
            if Some(*pid) != except && p.node {
                self.push(*pid, p, m.clone());
            }
        }
    }
    fn reply_client(&self, pid: u64, text: String) {
        if let Some(p) = self.peers.get(&pid)
            && !p.node
        {
            self.push(pid, p, Msg::Ack(text));
        }
    }
    fn drop_peer(&mut self, pid: u64) {
        if let Some(p) = self.peers.remove(&pid)
            && let Some(l) = &p.listen
        {
            self.net.connected.lock().unwrap().remove(l);
        }
    }

    fn learn_peer(&mut self, a: String) {
        if Some(&a) == self.advertise.as_ref()
            || !valid_peer_addr(&a)
            || self.known_peers.len() >= MAX_KNOWN_PEERS
        {
            return;
        }
        if self.known_peers.insert(a.clone()) {
            let list: Vec<&str> = self.known_peers.iter().map(|s| s.as_str()).collect();
            let _ = fs::write(self.data.join("peers.txt"), list.join("\n"));
        }
        self.net.ensure_dialer(a);
    }

    // ---------- own transactions (evidence, unjail, faucet) ----------
    fn submit_signed(&mut self, kp_is_faucet: bool, kind: TxKind) -> Tx {
        let (kp, who) = if kp_is_faucet {
            let f = self.faucet.as_ref().unwrap();
            (f, f.address())
        } else {
            (self.key.as_ref(), self.me)
        };
        let pending = self.pending(&who) as u64;
        let nonce = self.chain.state.acct(&who).nonce + pending;
        // faucet payouts pay the relay fee like anyone else; evidence and unjail are exempt
        let fee = if kp_is_faucet { MIN_RELAY_FEE } else { 0 };
        let mut tx = Tx::build(kp, kind, fee, nonce, self.chain.chain_id);
        if self.chain.state.acct(&who).pk.is_some() {
            tx = tx.without_pk();
        }
        let id = tx.id();
        self.mempool_ids.insert(id);
        self.mempool.push((id, tx.clone()));
        *self.pending_by.entry(who).or_default() += 1;
        self.broadcast(Msg::Tx(tx.clone()), None);
        tx
    }
    fn index_receipts(&mut self, height: u64, rs: &[crate::vm::Receipt]) {
        for r in rs {
            if self.receipts.insert(r.tx, (height, r.clone())).is_none() {
                self.receipt_order.push_back(r.tx);
            }
            if self.receipt_order.len() > MAX_RECEIPTS
                && let Some(old) = self.receipt_order.pop_front()
            {
                self.receipts.remove(&old);
            }
        }
    }
    fn index_block(&mut self, b: &Block) {
        self.block_index.insert(b.header.hash(), b.header.height);
        for (i, t) in b.txs.iter().enumerate() {
            let at = (b.header.height, i as u32);
            self.tx_index.insert(t.id(), at);
            let mut who = vec![t.sender()];
            match &t.body.kind {
                TxKind::Transfer { to, .. } => who.push(*to),
                TxKind::Delegate { validator, .. }
                | TxKind::Undelegate { validator, .. }
                | TxKind::ClaimRewards { validator } => who.push(*validator),
                TxKind::Evidence(e) => who.push(e.offender),
                TxKind::ProposalEvidence(e) => who.push(e.offender),
                TxKind::Call { contract, .. } | TxKind::Upgrade { contract, .. } => {
                    who.push(*contract)
                }
                // the new admin sees the hand-over (or the deploy that named it) in its history
                TxKind::SetAdmin { contract, admin } => {
                    who.extend([Some(*contract), *admin].into_iter().flatten())
                }
                TxKind::Deploy { admin, .. } => {
                    who.push(crate::vm::contract_address(&t.body.from, t.body.nonce));
                    who.extend(*admin);
                }
                _ => {}
            }
            who.sort();
            who.dedup();
            for a in who {
                self.acct_index.entry(a).or_default().push(at);
            }
            self.recent_txs.push_back(at);
            if self.recent_txs.len() > API_LIST_MAX {
                self.recent_txs.pop_front();
            }
        }
        self.total_txs += b.txs.len() as u64;
    }
    fn pending(&self, a: &Address) -> usize {
        self.pending_by.get(a).copied().unwrap_or(0)
    }
    fn recount_pending(&mut self) {
        self.pending_by.clear();
        for (_, t) in &self.mempool {
            *self.pending_by.entry(t.sender()).or_default() += 1;
        }
    }
    fn submit_own(&mut self, kind: TxKind) {
        self.submit_signed(false, kind);
    }

    // ---------- consensus (adapter around consensus::Engine) ----------

    fn cons_path(&self) -> PathBuf {
        self.data.join("consensus.bin")
    }

    /// Run an engine call, then make its safety-relevant state durable BEFORE the caller sends
    /// anything it produced: signed votes, lock and valid value, own proposals. A crash between
    /// "vote decided" and "vote sent" then costs liveness at worst, never safety.
    fn call(&mut self, f: impl FnOnce(&mut Engine) -> Vec<Action>) -> Vec<Action> {
        let acts = f(&mut self.eng);
        self.persist();
        acts
    }

    fn persist(&mut self) {
        let snap = self.eng.snapshot();
        let mut blocks: Vec<Block> = vec![];
        for (_, h) in [self.eng.locked(), self.eng.valid()].into_iter().flatten() {
            if let Some(b) = self.props.get(&h)
                && !blocks.iter().any(|x| x.header.hash() == h)
            {
                blocks.push(b.clone());
            }
        }
        let bytes = crate::codec::to_vec(&(snap, blocks)).unwrap();
        if self.persisted.as_ref() == Some(&bytes) {
            return;
        }
        let tmp = self.data.join("consensus.tmp");
        let mut f = File::create(&tmp).expect("write consensus state");
        f.write_all(&bytes).expect("write consensus state");
        f.sync_all().expect("sync consensus state");
        drop(f);
        fs::rename(&tmp, self.cons_path()).expect("rename consensus state");
        if let Ok(d) = File::open(&self.data) {
            let _ = d.sync_all(); // make the rename itself durable
        }
        self.persisted = Some(bytes);
    }

    /// Start consensus for the next height (fresh, or restored from disk after a crash).
    fn new_height(&mut self, restore: bool) {
        let h = self.next_height();
        let vals = self.chain.state.active_set();
        let me = self.active().then_some(self.me);
        let prev = self.chain.tip().header.hash();
        self.last_commit = Instant::now();
        self.timers.clear();
        self.pending_propose = None;
        self.props.clear();
        self.valid_cache.clear();
        self.valid_states.clear();
        self.round_props.clear();
        self.vstore.clear();
        self.reported.clear();
        self.persisted = None;
        let mut restored = None;
        if restore
            && let Some((snap, blocks)) = fs::read(self.cons_path())
                .ok()
                .and_then(|x| de::<(Snapshot, Vec<Block>)>(&x))
            && snap.height == h
        {
            restored = Some((snap, blocks));
        }
        let acts = if let Some((snap, blocks)) = restored {
            self.log(format!(
                "restored consensus state from disk: round {} step {:?} lock {:?}",
                snap.round,
                snap.step,
                snap.locked.map(|l| (l.0, short(&l.1)))
            ));
            let (e, mut acts) = Engine::restore(me, vals, prev, snap);
            self.eng = e;
            for b in blocks {
                let hash = b.header.hash();
                let r = self.chain.validate_proposal(&b);
                let ok = r.is_ok();
                if let Ok(st) = r {
                    let tip = self.chain.tip().header.hash();
                    self.valid_states.insert(hash, (tip, st));
                }
                self.valid_cache.insert(hash, ok);
                if ok {
                    self.props.insert(hash, b);
                }
                acts.extend(self.eng.add_block(hash, ok));
            }
            acts
        } else {
            let (e, acts) = Engine::new(me, h, vals, prev);
            self.eng = e;
            acts
        };
        let acts = self.call(|_| acts);
        self.drive(acts);
    }

    /// Carry out engine actions. Returns early when a block was finalized (a new height began).
    fn drive(&mut self, acts: Vec<Action>) {
        let mut q: VecDeque<Action> = acts.into();
        let h = self.next_height();
        while let Some(a) = q.pop_front() {
            if self.next_height() != h {
                return;
            }
            match a {
                Action::Propose { round, reuse } => {
                    self.pending_propose = Some((round, reuse));
                }
                Action::Schedule { kind, round } => {
                    let at = Instant::now() + Duration::from_millis(timeout_ms(kind, round));
                    self.timers.push((at, kind, round));
                }
                Action::Vote { kind, round, hash } => {
                    if !self.active() {
                        continue;
                    }
                    let sv = SignedVote::sign(&self.key, self.chain.chain_id, kind, h, round, hash);
                    self.vstore
                        .entry((kind, round, self.me))
                        .or_default()
                        .push(sv.clone());
                    self.broadcast(Msg::Vote(sv), None);
                    let me = self.me;
                    let more = self.call(|e| e.on_vote(kind, round, me, hash).1);
                    q.extend(more);
                }
                Action::Decide { round, hash } => {
                    self.finalize(round, hash);
                    return;
                }
            }
        }
    }

    /// > 2/3 precommits for `hash` in `round`: assemble the certificate and commit.
    fn finalize(&mut self, round: u32, hash: Hash) {
        let Some(mut b) = self.props.get(&hash).cloned() else {
            self.log(format!("decided {} but block body missing", short(&hash)));
            return;
        };
        let active: HashSet<Address> = self
            .chain
            .state
            .active_set()
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        let mut votes = vec![];
        for ((k, r, who), svs) in &self.vstore {
            if *k == VoteKind::Precommit
                && *r == round
                && active.contains(who)
                && let Some(sv) = svs.iter().find(|s| s.hash == Some(hash))
            {
                votes.push(sv.as_vote());
            }
        }
        b.votes = votes;
        self.commit_block(b, true, None);
    }

    fn commit_block(&mut self, b: Block, announce: bool, from: Option<u64>) -> bool {
        let hash = b.header.hash();
        let before = self.chain.state.validators.clone();
        let tip = self.chain.tip().header.hash();
        let res = match self.valid_states.remove(&hash) {
            // executed against this very tip already: only re-check bindings + certificate
            Some((t, st)) if t == tip => self.chain.commit_validated(b.clone(), st),
            _ => self.chain.commit(b.clone()),
        };
        if let Err(e) = res {
            self.log(format!("REJECT block {}: {:?}", short(&hash), e));
            if let Some(pid) = from {
                self.reply_client(pid, format!("rejected block: {e:?}"));
            }
            return false;
        }
        self.index_block(&b);
        let rs = self.chain.state.v3.receipts.clone();
        self.index_receipts(b.header.height, &rs);
        // disk layout: blocks.bin = finalized blocks WITHOUT their votes (certificate is in the next block),
        // tip.bin = the newest block with its own votes. Order matters for crash safety.
        let n = self.chain.blocks.len();
        if n >= 3 {
            let bytes = crate::codec::to_vec(&self.chain.blocks[n - 2]).unwrap();
            self.store
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .unwrap();
            self.store.write_all(&bytes).unwrap();
            self.store.sync_data().unwrap();
        }
        write_tip(&self.data, &b);
        let s = &self.chain.state;
        println!(
            "[{}] FINAL #{} {} txs={} votes={} active={} power={} proposer={} round={}",
            self.name,
            b.header.height,
            short(&hash),
            b.txs.len(),
            b.votes.len(),
            s.active_set().len(),
            s.total_power(),
            short(&b.header.proposer),
            b.votes.first().map(|v| v.round).unwrap_or(0)
        );
        for (a, v) in &s.validators {
            let old = before.get(a);
            if v.tombstoned && !old.is_some_and(|o| o.tombstoned) {
                self.log(format!("SLASHED validator {} for double-signing: entire stake burned/rewarded, tombstoned", short(a)));
            } else if v.jailed && !old.is_some_and(|o| o.jailed) {
                self.log(format!(
                    "JAILED validator {} for downtime (1% slashed, release at #{})",
                    short(a),
                    v.jail_release
                ));
            } else if s.is_active(a) && !self.chain.prev_active.iter().any(|(x, _)| x == a) {
                self.log(format!(
                    "validator {} is now ACTIVE with stake {}",
                    short(a),
                    v.stake
                ));
            }
        }
        // re-check the mempool against the new state; keep future-nonce txs
        let included: HashSet<Hash> = b.txs.iter().map(|t| t.id()).collect();
        let mut pool = std::mem::take(&mut self.mempool);
        pool.retain(|(id, _)| !included.contains(id));
        pool.sort_by_key(|(_, t)| t.body.nonce);
        let mut sim = self.chain.state.clone();
        let h = self.next_height();
        for (id, t) in pool {
            // signature was verified when the tx entered the mempool (admit_tx / own txs)
            match apply_tx_envelope(&mut sim, &t, self.chain.chain_id, &[0; 32], h) {
                Ok(()) => self.mempool.push((id, t)),
                Err(Reject::BadNonce { expected, got }) if got > expected => {
                    self.mempool.push((id, t))
                }
                Err(_) => {}
            }
        }
        self.mempool_ids = self.mempool.iter().map(|(id, _)| *id).collect();
        self.recount_pending();
        self.late_votes = b.votes.iter().map(|v| (v.validator, v.clone())).collect();
        self.late_round = b.votes.first().map(|v| v.round).unwrap_or(0);
        let now_active = self.active();
        if now_active != self.was_active {
            self.log(format!(
                "this node is {} a validator",
                if now_active { "now" } else { "no longer" }
            ));
            self.was_active = now_active;
        }
        if announce {
            self.broadcast(Msg::Commit(b), from);
        }
        self.new_height(false);
        true
    }

    fn sign_proposal(&self, round: u32, pol: Option<u32>, hash: Hash) -> Vec<u8> {
        self.key.sign(
            &proposal_bytes(self.chain.chain_id, self.next_height(), round, pol, hash),
            CTX_PROPOSAL,
        )
    }

    /// A leader's proposal (ours, relayed, or from a hostile client).
    fn on_proposal(
        &mut self,
        block: Block,
        round: u32,
        pol: Option<u32>,
        sig: Vec<u8>,
        from: Option<u64>,
    ) {
        let h = self.next_height();
        if block.header.height != h || round > MAX_ROUND || pol.is_some_and(|p| p >= round) {
            return;
        }
        let hash = block.header.hash();
        let leader = self.eng.proposer(round);
        // 1. only the round's leader can propose, and its signature binds block + round + pol_round
        let sig_ok = self
            .chain
            .state
            .validators
            .get(&leader)
            .filter(|_| self.chain.state.is_active(&leader))
            .is_some_and(|v| {
                verify(
                    &v.pk,
                    &proposal_bytes(self.chain.chain_id, h, round, pol, hash),
                    &sig,
                    CTX_PROPOSAL,
                )
            });
        if !sig_ok {
            if let Some(pid) = from {
                self.reply_client(
                    pid,
                    "rejected proposal: not signed by the round's leader".into(),
                );
            }
            return;
        }
        // 2. first proposal per round wins; a second, different one is leader equivocation:
        //    both are signed by the leader, so they are on-chain evidence (slashable)
        match self.round_props.get(&round).cloned() {
            Some((h0, p0, _)) if h0 == hash && p0 == pol => return, // already known: no re-relay
            Some((h0, p0, s0)) => {
                self.log(format!(
                    "LEADER EQUIVOCATION by {} in round {}: {} and {} -> submitting evidence",
                    short(&leader),
                    round,
                    short(&h0),
                    short(&hash)
                ));
                if self.reported.insert(leader) {
                    let e = ProposalEvidence {
                        offender: leader,
                        height: h,
                        round,
                        pol_a: p0,
                        hash_a: h0,
                        sig_a: s0,
                        pol_b: pol,
                        hash_b: hash,
                        sig_b: sig,
                    };
                    self.submit_own(TxKind::ProposalEvidence(Box::new(e)));
                }
                return;
            }
            None => {}
        }
        // 3a. voting policy (not a validity rule): refuse a header time far ahead of our clock,
        //     otherwise one leader could push every later block's time into the future
        //     (times must not decrease). Not cached: the same block may become acceptable later.
        let too_far = block.header.time > now_ms().saturating_add(MAX_CLOCK_DRIFT_MS);
        if too_far {
            self.log(format!(
                "REJECT proposal {}: time {} ms is more than {} s ahead of this node's clock",
                short(&hash),
                block.header.time,
                MAX_CLOCK_DRIFT_MS / 1000
            ));
        }
        // 3. deterministic validation against our own chain state (cached per block)
        let valid = !too_far
            && match self.valid_cache.get(&hash) {
                Some(v) => *v,
                None => {
                    let r = self.chain.validate_proposal(&block);
                    if let Err(e) = &r {
                        self.log(format!("REJECT proposal {}: {:?}", short(&hash), e));
                    }
                    let ok = r.is_ok();
                    if let Ok(st) = r {
                        let tip = self.chain.tip().header.hash();
                        self.valid_states.insert(hash, (tip, st));
                    }
                    self.valid_cache.insert(hash, ok);
                    ok
                }
            };
        if valid {
            self.props.insert(hash, block.clone());
        }
        self.round_props.insert(round, (hash, pol, sig.clone()));
        self.broadcast(
            Msg::Proposal {
                block,
                round,
                pol_round: pol,
                sig,
            },
            from,
        );
        let acts = self.call(|e| e.on_proposal(round, leader, hash, pol, valid));
        self.drive(acts);
    }

    fn on_vote(&mut self, sv: SignedVote, from: u64) {
        let tip_h = self.chain.height();
        // late precommit for the block we just finalized: feeds the next block's last_commit
        if sv.height == tip_h && sv.kind == VoteKind::Precommit {
            if sv.hash == Some(self.chain.tip().header.hash())
                && sv.round == self.late_round
                && !self.late_votes.contains_key(&sv.validator)
                && self
                    .chain
                    .prev_active
                    .iter()
                    .any(|(a, _)| *a == sv.validator)
                && self
                    .chain
                    .state
                    .validators
                    .get(&sv.validator)
                    .is_some_and(|vi| sv.verify_with(&vi.pk, self.chain.chain_id))
            {
                self.late_votes.insert(sv.validator, sv.as_vote());
                self.broadcast(Msg::Vote(sv), Some(from));
            }
            return;
        }
        if sv.height != self.next_height() || sv.round > MAX_ROUND {
            return;
        }
        let key = (sv.kind, sv.round, sv.validator);
        if self
            .vstore
            .get(&key)
            .is_some_and(|l| l.iter().any(|x| x.hash == sv.hash))
        {
            return; // already have exactly this vote
        }
        let Some(vi) = self
            .chain
            .state
            .validators
            .get(&sv.validator)
            .filter(|_| self.chain.state.is_active(&sv.validator))
        else {
            self.reply_client(from, "rejected vote: not an active validator".into());
            return;
        };
        if !sv.verify_with(&vi.pk, self.chain.chain_id) {
            self.log(format!(
                "REJECT forged vote claiming validator {}",
                short(&sv.validator)
            ));
            self.reply_client(from, "rejected vote: bad signature".into());
            return;
        }
        let mut res = VoteResult::Rejected;
        let acts = self.call(|e| {
            let (r, a) = e.on_vote(sv.kind, sv.round, sv.validator, sv.hash);
            res = r;
            a
        });
        match res {
            VoteResult::Rejected | VoteResult::Duplicate => return,
            VoteResult::Conflict => {
                let first = self
                    .vstore
                    .get(&key)
                    .and_then(|l| l.iter().find(|x| x.hash != sv.hash))
                    .cloned();
                if let Some(f) = first
                    && self.reported.insert(sv.validator)
                {
                    self.log(format!(
                        "DOUBLE-SIGN by {} at height {} round {} ({:?}) -> submitting evidence",
                        short(&sv.validator),
                        sv.height,
                        sv.round,
                        sv.kind
                    ));
                    let e = Evidence {
                        offender: sv.validator,
                        kind: sv.kind,
                        height: sv.height,
                        round: sv.round,
                        hash_a: f.hash,
                        sig_a: f.sig.clone(),
                        hash_b: sv.hash,
                        sig_b: sv.sig.clone(),
                    };
                    self.submit_own(TxKind::Evidence(Box::new(e)));
                    self.reply_client(
                        from,
                        "double-sign detected: evidence submitted, you will be slashed".into(),
                    );
                }
            }
            VoteResult::New => {}
        }
        let l = self.vstore.entry(key).or_default();
        if l.len() < 16 {
            l.push(sv.clone());
        }
        self.broadcast(Msg::Vote(sv), Some(from));
        self.drive(acts);
    }

    /// Periodic re-gossip. Our own votes and our proof of lock go out every time; the full vote
    /// set of the recent rounds only when the height has been stuck for a while (bandwidth).
    fn gossip(&mut self) {
        let round = self.eng.round();
        let mut want: Vec<(VoteKind, u32, Address, Option<Hash>)> = self
            .eng
            .my_votes_since(round.saturating_sub(2))
            .into_iter()
            .map(|(k, r, h)| (k, r, self.me, h))
            .collect();
        want.extend(self.eng.proof_votes());
        if self.last_commit.elapsed() > STALL_GOSSIP {
            want.extend(self.eng.votes_since(round.saturating_sub(1)));
        }
        let mut sent = BTreeSet::new();
        for (k, r, who, h) in want {
            if !sent.insert((k, r, who, h)) {
                continue;
            }
            if let Some(sv) = self
                .vstore
                .get(&(k, r, who))
                .and_then(|l| l.iter().find(|x| x.hash == h))
            {
                self.broadcast(Msg::Vote(sv.clone()), None);
            }
        }
        let mut rounds = BTreeSet::from([round]);
        rounds.extend(self.eng.valid().map(|v| v.0));
        for r in rounds {
            if let Some((hash, pol, sig)) = self.round_props.get(&r).cloned()
                && let Some(b) = self.props.get(&hash).cloned()
            {
                self.broadcast(
                    Msg::Proposal {
                        block: b,
                        round: r,
                        pol_round: pol,
                        sig,
                    },
                    None,
                );
            }
        }
    }

    fn tick(&mut self) {
        if let Some(v) = self.chain.state.validators.get(&self.me) {
            let h = self.next_height();
            if v.jailed && !v.tombstoned && h >= v.jail_release && self.unjail_sent + 5 < h {
                self.unjail_sent = h;
                self.log("jail period over, submitting Unjail".into());
                self.submit_own(TxKind::Unjail);
            }
        }
        // timers
        let h = self.next_height();
        let now = Instant::now();
        let mut due: Vec<(Timeout, u32)> = vec![];
        self.timers.retain(|(at, k, r)| {
            if *at <= now {
                due.push((*k, *r));
                false
            } else {
                true
            }
        });
        due.sort_by_key(|(_, r)| *r);
        for (k, r) in due {
            if self.next_height() != h {
                break;
            }
            let before = self.eng.round();
            let acts = self.call(|e| e.on_timeout(k, r));
            if self.eng.round() != before {
                self.log(format!(
                    "round timeout -> round {} (leader {})",
                    self.eng.round(),
                    short(&self.eng.proposer(self.eng.round()))
                ));
            }
            self.drive(acts);
        }
        self.check_peers();
        if self.next_height() != h || !self.active() {
            return;
        }
        if self.last_gossip.elapsed() > REBROADCAST {
            self.last_gossip = Instant::now();
            self.gossip();
        }
        // leader duty (delayed by BLOCK_TIME after the previous commit)
        if let Some((round, reuse)) = self.pending_propose {
            if round != self.eng.round() {
                self.pending_propose = None; // we moved on before we got to propose
            } else if self.last_commit.elapsed() >= BLOCK_TIME {
                self.pending_propose = None;
                let (block, pol) = match reuse {
                    Some((hash, vr)) => match self.props.get(&hash) {
                        Some(b) => (b.clone(), Some(vr)),
                        None => return,
                    },
                    None => {
                        // pick the MAX_PROPOSE_TXS lowest nonces (keeps per-sender order) and clone
                        // only those, not the whole mempool
                        let mut idx: Vec<usize> = (0..self.mempool.len()).collect();
                        idx.sort_by_key(|&i| self.mempool[i].1.body.nonce);
                        idx.truncate(MAX_PROPOSE_TXS);
                        let pool: Vec<Tx> =
                            idx.iter().map(|&i| self.mempool[i].1.clone()).collect();
                        let lc: Vec<Vote> = self.late_votes.values().cloned().collect();
                        let (b, dropped) = self.chain.propose(self.me, round, &pool, lc, now_ms());
                        for (id, e) in dropped {
                            self.log(format!("drop tx {}: {:?}", short(&id), e));
                            self.mempool_ids.remove(&id);
                            self.mempool.retain(|(i, _)| *i != id);
                            self.recount_pending();
                        }
                        (b, None)
                    }
                };
                let hash = block.header.hash();
                let sig = self.sign_proposal(round, pol, hash);
                self.log(format!(
                    "propose {} (round {}, {} txs{})",
                    short(&hash),
                    round,
                    block.txs.len(),
                    if pol.is_some() { ", re-proposal" } else { "" }
                ));
                self.on_proposal(block, round, pol, sig, None);
            }
        }
    }

    /// Heartbeat: ping quiet node peers, drop silent ones (see PEER_SILENT).
    fn check_peers(&mut self) {
        let now = Instant::now();
        let (mut ping, mut dead) = (vec![], vec![]);
        for (pid, p) in self.peers.iter_mut() {
            if !p.node {
                continue;
            }
            let quiet = now.duration_since(p.last_rx);
            if quiet > PEER_SILENT {
                dead.push((*pid, p.addr));
            } else if quiet > PEER_PING && now.duration_since(p.last_ping) > PEER_PING {
                p.last_ping = now;
                ping.push(*pid);
            }
        }
        for pid in ping {
            self.send(pid, Msg::GetStatus);
        }
        for (pid, a) in dead {
            self.log(format!(
                "peer {} silent for {} s: reconnecting",
                short(&a),
                PEER_SILENT.as_secs()
            ));
            self.drop_peer(pid);
        }
    }

    fn on_tx(&mut self, tx: Tx, from: u64) {
        match self.admit_tx(tx, Some(from)) {
            Ok(m) => self.reply_client(from, m),
            Err(w) => self.reply_client(from, format!("rejected: {w}")),
        }
    }

    /// Validate a transaction and put it in the mempool. Ok(message) or Err(reason).
    fn admit_tx(&mut self, tx: Tx, from: Option<u64>) -> Result<String, String> {
        let id = tx.id();
        if self.mempool_ids.contains(&id) {
            return Ok(format!("accepted (already pending) {}", short(&id)));
        }
        let sender = tx.sender();
        let acct = self.chain.state.acct(&sender);
        let why = if tx.body.chain_id != self.chain.chain_id {
            Some("wrong chain id")
        } else if acct.pk.is_none() && tx.pk.is_none() {
            Some("unknown public key: include it in your first transaction")
        } else if !tx.sig_ok_with(acct.pk.as_deref()) {
            Some("bad signature")
        } else if tx.body.nonce < acct.nonce {
            Some("stale nonce (replay)")
        } else if !pays_relay_fee(&tx) {
            Some("fee below the minimum relay fee (1)")
        } else if tx.body.cost().is_none_or(|c| c > acct.balance) {
            Some("insufficient funds")
        } else if self.mempool.len() >= MEMPOOL_MAX {
            Some("mempool full")
        } else if self.pending(&sender) >= MEMPOOL_PER_SENDER {
            Some("too many pending txs from this sender")
        } else if self.pending(&sender) > 0
            && self
                .mempool
                .iter()
                .any(|(_, t)| t.body.nonce == tx.body.nonce && t.sender() == sender)
        {
            // only one transaction per (sender, nonce) can ever be included: a second one would
            // hold a mempool slot (and be relayed to every node) for free
            Some("a transaction with this nonce is already pending")
        } else {
            None
        };
        // staking-type txs: dry-run against current state so the sender gets the real reason at once
        // (transfers are covered by the cheap checks above; the dry run clones state, so it only
        // runs for validly-signed, non-transfer txs)
        let dry = if why.is_none() && !matches!(tx.body.kind, TxKind::Transfer { .. }) {
            let mut sim = self.chain.state.clone();
            // signature checked above; contract code is not run (it cannot make a tx invalid)
            match apply_tx_envelope(
                &mut sim,
                &tx,
                self.chain.chain_id,
                &[0; 32],
                self.next_height(),
            ) {
                Err(Reject::BadNonce { .. }) | Ok(()) => None,
                Err(e) => Some(format!("{e:?}")),
            }
        } else {
            None
        };
        if let Some(w) = why.map(String::from).or(dry) {
            self.log(format!("REJECT tx {}: {}", short(&id), w));
            return Err(w);
        }
        self.mempool_ids.insert(id);
        self.mempool.push((id, tx.clone()));
        *self.pending_by.entry(sender).or_default() += 1;
        self.broadcast(Msg::Tx(tx), from);
        Ok(format!("accepted {}", short(&id)))
    }

    /// Token-bucket rate limit, `cost` tokens for this message. Returns false if the peer was cut off.
    fn rate_ok(&mut self, pid: u64, cost: f64) -> bool {
        let Some(p) = self.peers.get_mut(&pid) else {
            return false;
        };
        let (rate, burst) = if p.node { RATE_NODE } else { RATE_CLIENT };
        p.tokens = (p.tokens + p.refill.elapsed().as_secs_f64() * rate).min(burst);
        p.refill = Instant::now();
        p.tokens -= cost;
        if p.tokens >= 0.0 {
            return true;
        }
        let a = p.addr;
        self.net
            .banned
            .lock()
            .unwrap()
            .insert(a, Instant::now() + BAN_TIME);
        self.log(format!(
            "RATE LIMIT: {} flooding, disconnected and banned {}s",
            short(&a),
            BAN_TIME.as_secs()
        ));
        self.drop_peer(pid);
        false
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Up { pid, tx, pk, dial } => {
                let addr = address_of(&pk);
                // one connection per peer: if both sides dialed, keep the one opened by the lower address
                if let Some((&old, _)) = self.peers.iter().find(|(_, p)| p.addr == addr) {
                    let opener = if dial { self.me } else { addr };
                    if opener == self.me.min(addr) {
                        self.drop_peer(old);
                    } else {
                        return; // dropping `tx` closes the new connection
                    }
                }
                let _ = tx.try_send(Msg::Hello {
                    height: self.chain.height(),
                    listen: self.advertise.clone(),
                });
                let (_, burst) = RATE_CLIENT;
                self.peers.insert(
                    pid,
                    Peer {
                        tx,
                        addr,
                        node: false,
                        listen: None,
                        tokens: burst,
                        refill: Instant::now(),
                        last_rx: Instant::now(),
                        last_ping: Instant::now(),
                    },
                );
            }
            Ev::Down { pid } => {
                if let Some(p) = self.peers.get(&pid)
                    && p.node
                {
                    self.log(format!("peer {} disconnected", short(&p.addr)));
                }
                self.drop_peer(pid);
            }
            Ev::Api {
                req:
                    ApiReq::View {
                        contract,
                        method,
                        input,
                        caller,
                    },
                reply,
            } => {
                let height = self.chain.height();
                let job = ViewJob {
                    snap: ViewSnapshot::of(&self.chain.state, height),
                    contract,
                    method,
                    input,
                    caller,
                    reply: ViewReply::Api(reply.clone()),
                };
                if self.views.try_send(job).is_err() {
                    let _ = reply.send(crate::api::err(503, "node busy: try again"));
                }
            }
            Ev::Api { req, reply } => {
                let r = self.api(req);
                let _ = reply.send(r);
            }
            Ev::In { pid, msg } => {
                if let Some(p) = self.peers.get_mut(&pid) {
                    p.last_rx = Instant::now();
                }
                if !self.rate_ok(pid, msg_cost(&msg)) {
                    return;
                }
                self.on_msg(pid, msg);
            }
        }
        for pid in self.kick.take() {
            self.log("peer send queue full (too slow), disconnecting".into());
            self.drop_peer(pid);
        }
    }

    fn on_msg(&mut self, pid: u64, msg: Msg) {
        match msg {
            Msg::Hello { height, listen } => {
                let Some(p) = self.peers.get_mut(&pid) else {
                    return;
                };
                if !p.node {
                    p.node = true;
                    let (_, burst) = RATE_NODE;
                    p.tokens = burst;
                    let a = p.addr;
                    if let Some(l) = listen.filter(|l| valid_peer_addr(l)) {
                        p.listen = Some(l.clone());
                        self.net.connected.lock().unwrap().insert(l.clone());
                        self.learn_peer(l);
                    }
                    self.log(format!("peer {} connected (PQ handshake ok)", short(&a)));
                    self.send(pid, Msg::GetPeers);
                }
                if height > self.chain.height() {
                    self.send(
                        pid,
                        Msg::GetBlocks {
                            from: self.next_height(),
                        },
                    );
                }
            }
            Msg::GetPeers => {
                let list: Vec<String> = self.known_peers.iter().take(50).cloned().collect();
                self.send(pid, Msg::Peers(list));
            }
            Msg::Peers(list) => {
                for a in list.into_iter().take(50) {
                    self.learn_peer(a);
                }
            }
            Msg::Tx(tx) => self.on_tx(tx, pid),
            Msg::Proposal {
                block,
                round,
                pol_round,
                sig,
            } => self.on_proposal(block, round, pol_round, sig, Some(pid)),
            Msg::Vote(sv) => self.on_vote(sv, pid),
            Msg::Commit(b) => {
                let h = b.header.height;
                if h == self.next_height() {
                    self.commit_block(b, true, Some(pid));
                } else if h > self.next_height() {
                    self.send(
                        pid,
                        Msg::GetBlocks {
                            from: self.next_height(),
                        },
                    );
                }
            }
            Msg::GetBlocks { from } => {
                if let Some(v) = sync_reply(&self.chain.blocks, from) {
                    self.send(pid, Msg::Blocks(v));
                }
            }
            Msg::Blocks(mut v) => {
                let full = v.len() > SYNC_BATCH;
                // restore certificates from the following block; the last one stays stripped unless it is a tip with votes
                for i in 0..v.len().saturating_sub(1) {
                    if v[i].votes.is_empty() {
                        v[i].votes = v[i + 1].last_commit.clone();
                    }
                }
                let mut n = 0;
                for b in v {
                    if b.header.height == self.next_height() {
                        if b.votes.is_empty() {
                            break; // certificate arrives with the next batch
                        }
                        if !self.commit_block(b, false, Some(pid)) {
                            break;
                        }
                        n += 1;
                    }
                }
                if n > 0 {
                    self.log(format!("synced {n} blocks"));
                    self.last_commit = Instant::now() + SYNC_GRACE - BLOCK_TIME;
                }
                // ask for more while we make progress: a reply cut by size (SYNC_BYTES) is not
                // "full" by count; a peer with nothing more simply does not answer
                if full || n > 0 {
                    self.send(
                        pid,
                        Msg::GetBlocks {
                            from: self.next_height(),
                        },
                    );
                }
            }
            Msg::GetAccount(a) => {
                let acct = self.chain.state.acct(&a);
                self.send(
                    pid,
                    Msg::Account {
                        acct,
                        height: self.chain.height(),
                    },
                );
            }
            Msg::GetStatus => {
                let s = &self.chain.state;
                let m = Msg::Status {
                    height: self.chain.height(),
                    tip: self.chain.tip().header.hash(),
                    round: self.eng.round(),
                    mempool: self.mempool.len(),
                    peers: self.peers.values().filter(|p| p.node).count(),
                    active: s.active_set().len(),
                    power: s.total_power(),
                };
                self.send(pid, m)
            }
            Msg::GetValidators => {
                let s = &self.chain.state;
                let m = Msg::Validators {
                    height: self.chain.height(),
                    tip: self.chain.tip().header.hash(),
                    list: s.validators.iter().map(|(a, v)| (*a, v.clone())).collect(),
                    unbonding: s.unbonding.clone(),
                    delegations: s
                        .delegations
                        .iter()
                        .map(|((v, d), a)| (*v, *d, *a))
                        .collect(),
                    minted: s.minted,
                    burned: s.burned,
                };
                self.send(pid, m)
            }
            Msg::GetReceipt(id) => {
                let r = self.receipts.get(&id).cloned();
                self.send(pid, Msg::Receipt(r));
            }
            Msg::View {
                contract,
                method,
                input,
                caller,
            } => {
                let Some(p) = self.peers.get(&pid).map(|p| p.tx.clone()) else {
                    return;
                };
                let height = self.chain.height();
                let job = ViewJob {
                    snap: ViewSnapshot::of(&self.chain.state, height),
                    contract,
                    method,
                    input,
                    caller,
                    reply: ViewReply::Peer(p),
                };
                if self.views.try_send(job).is_err() {
                    self.send(pid, view_msg(Err("node busy: try again"), height));
                }
            }
            Msg::Account { .. }
            | Msg::Status { .. }
            | Msg::Validators { .. }
            | Msg::Ack(_)
            | Msg::Receipt(_)
            | Msg::ViewResult { .. } => {}
        }
    }

    // ---------- HTTP API backend ----------
    fn api(&mut self, req: ApiReq) -> ApiReply {
        use crate::api::*;
        match req {
            ApiReq::Status => {
                let s = &self.chain.state;
                // typical block interval: the MEDIAN gap over the last 100 blocks, so a period when the
                // network was down does not distort it (block 1's parent is genesis, not a wall clock)
                let nb = self.chain.blocks.len();
                let mut gaps: Vec<u64> = (nb.saturating_sub(100).max(2)..nb)
                    .map(|i| {
                        self.chain.blocks[i]
                            .header
                            .time
                            .saturating_sub(self.chain.blocks[i - 1].header.time)
                    })
                    .collect();
                gaps.sort_unstable();
                let avg_block_ms = gaps.get(gaps.len() / 2).copied().unwrap_or(0);
                ok_json(serde_json::json!({
                    "chain_id": self.chain.chain_id,
                    "height": self.chain.height(),
                    "tip": hex::encode(self.chain.tip().header.hash()),
                    "round": self.eng.round(),
                    "peers": self.peers.values().filter(|p| p.node).count(),
                    "known_peers": self.known_peers.len(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "mempool": self.mempool.len(),
                    "validators": s.active_set().len(),
                    "total_stake": s.total_power(),
                    "supply": s.supply(),
                    "minted": s.minted,
                    "burned": s.burned,
                    "total_txs": self.total_txs,
                    "avg_block_ms": avg_block_ms,
                    "faucet": self.faucet.as_ref().map(|f| serde_json::json!({
                        "address": hex::encode(f.address()),
                        "balance": s.acct(&f.address()).balance,
                        "amount": FAUCET_AMOUNT,
                    })),
                    "crypto": {"signatures": "ML-DSA-65 (FIPS 204)", "kem": "ML-KEM-768 (FIPS 203) + X25519", "hash": "SHA3-256"},
                }))
            }
            ApiReq::Blocks { limit, before } => {
                let n = before.map_or(self.chain.blocks.len(), |b| {
                    (b as usize).min(self.chain.blocks.len())
                });
                let list: Vec<_> = (n.saturating_sub(limit.min(100))..n)
                    .rev()
                    .filter_map(|i| self.chain.block_full(i))
                    .map(|b| block_summary(&b))
                    .collect();
                ok_json(serde_json::json!(list))
            }
            ApiReq::TxById(id) => match self.tx_index.get(&id) {
                Some(&(h, i)) => {
                    let b = &self.chain.blocks[h as usize];
                    let t = &b.txs[i as usize];
                    let mut v = tx_row(b, t);
                    v["index"] = serde_json::json!(i);
                    v["block_hash"] = serde_json::json!(hex::encode(b.header.hash()));
                    v["confirmations"] = serde_json::json!(self.chain.height() - h + 1);
                    v["bytes"] =
                        serde_json::json!(crate::codec::to_vec(t).map(|x| x.len()).unwrap_or(0));
                    v["carries_pubkey"] = serde_json::json!(t.pk.is_some());
                    if let Some((rh, r)) = self.receipts.get(&id) {
                        v["receipt"] = crate::api::receipt_json(r, *rh);
                    }
                    ok_json(v)
                }
                None if self.mempool_ids.contains(&id) => {
                    let t = &self.mempool.iter().find(|(i, _)| *i == id).unwrap().1;
                    let mut v = tx_json(t);
                    v["pending"] = serde_json::json!(true);
                    ok_json(v)
                }
                None => err(404, "no transaction with that id"),
            },
            ApiReq::Search(q) => {
                let hit =
                    |kind: &str, id: String| ok_json(serde_json::json!({"kind": kind, "id": id}));
                if let Ok(h) = q.parse::<u64>() {
                    if h <= self.chain.height() {
                        return hit("block", h.to_string());
                    }
                    return err(404, "that block height does not exist yet");
                }
                match parse_addr(&q) {
                    Some(x) if self.tx_index.contains_key(&x) || self.mempool_ids.contains(&x) => {
                        hit("tx", q)
                    }
                    Some(x) if self.block_index.contains_key(&x) => {
                        hit("block", self.block_index[&x].to_string())
                    }
                    Some(_) => hit("address", q),
                    None => err(
                        404,
                        "enter a block number, a block hash, a transaction id or an address (64 hex characters)",
                    ),
                }
            }
            ApiReq::Block(h) => match self.chain.block_full(h as usize) {
                Some(b) => ok_json(block_full(&b)),
                None => err(404, "no such block"),
            },
            ApiReq::Validators => {
                let s = &self.chain.state;
                let window = 1000usize;
                let mut recent: HashMap<Address, u64> = HashMap::new();
                for b in self.chain.blocks.iter().rev().take(window) {
                    if b.header.height > 0 {
                        *recent.entry(b.header.proposer).or_default() += 1;
                    }
                }
                let total = s.total_power();
                let active: HashSet<Address> = s.active_set().into_iter().map(|(a, _)| a).collect();
                let list: Vec<_> = s
                    .validators
                    .iter()
                    .map(|(a, v)| {
                        serde_json::json!({
                            "address": hex::encode(a),
                            "stake": v.stake,
                            "delegated": v.delegated,
                            "commission_bps": v.commission_bps,
                            "pending_commission": v.pending_commission.map(|(b, at)| serde_json::json!({"bps": b, "from_height": at})),
                            "power_pct": if active.contains(a) && total > 0 { v.stake as f64 * 100.0 / total as f64 } else { 0.0 },
                            "missed": v.missed,
                            "status": v.status(),
                            "proposed_recent": recent.get(a).copied().unwrap_or(0),
                        })
                    })
                    .collect();
                let ub: Vec<_> = s.unbonding.iter().map(|u| serde_json::json!({"owner": hex::encode(u.owner), "amount": u.amount, "release": u.release})).collect();
                let dl: Vec<_> = s
                    .delegations
                    .iter()
                    .map(|((v, d), amt)| serde_json::json!({"validator": hex::encode(v), "delegator": hex::encode(d), "amount": amt}))
                    .collect();
                ok_json(
                    serde_json::json!({"height": self.chain.height(), "total_stake": total, "validators": list, "unbonding": ub, "delegations": dl, "recent_window": window.min(self.chain.blocks.len().saturating_sub(1))}),
                )
            }
            ApiReq::AccountTxs(a) => {
                let out: Vec<_> = self
                    .acct_index
                    .get(&a)
                    .map(|v| {
                        v.iter()
                            .rev()
                            .take(API_LIST_MAX)
                            .copied()
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(h, i)| {
                        let b = self.chain.blocks.get(h as usize)?;
                        Some(tx_row(b, b.txs.get(i as usize)?))
                    })
                    .collect();
                ok_json(serde_json::json!(out))
            }
            ApiReq::RecentTxs { limit } => {
                let out: Vec<_> = self
                    .recent_txs
                    .iter()
                    .rev()
                    .take(limit.clamp(1, API_LIST_MAX))
                    .filter_map(|&(h, i)| {
                        let b = self.chain.blocks.get(h as usize)?;
                        Some(tx_row(b, b.txs.get(i as usize)?))
                    })
                    .collect();
                ok_json(serde_json::json!(out))
            }
            ApiReq::Account(a) => {
                let s = &self.chain.state;
                let acct = s.acct(&a);
                let v = s.validators.get(&a);
                ok_json(serde_json::json!({
                    "address": hex::encode(a),
                    "balance": acct.balance,
                    "nonce": acct.nonce,
                    "stake": v.map(|v| v.stake).unwrap_or(0),
                    "validator_status": v.map(|v| v.status()),
                    "has_pubkey": acct.pk.is_some(),
                    "pending": self.pending(&a),
                    "delegations": s.delegations.iter().filter(|((_, d), _)| *d == a).map(|((v, _), amt)| serde_json::json!({"validator": hex::encode(v), "amount": amt, "unclaimed_rewards": s.pending_reward(v, &a)})).collect::<Vec<_>>(),
                    "protocol": s.protocol,
                    "unbonding": s.unbonding.iter().filter(|u| u.owner == a).map(|u| serde_json::json!({"amount": u.amount, "release": u.release})).collect::<Vec<_>>(),
                    "height": self.chain.height(),
                }))
            }
            ApiReq::Receipt(id) => match self.receipts.get(&id) {
                Some((h, r)) => ok_json(crate::api::receipt_json(r, *h)),
                None if self.mempool_ids.contains(&id) => err(404, "transaction is still pending"),
                None => err(
                    404,
                    "no receipt for that transaction (not a contract transaction, or not kept)",
                ),
            },
            ApiReq::Contract(a) => {
                let s = &self.chain.state;
                let Some(info) = s.v3.contracts.get(&a) else {
                    return err(404, "no contract at this address");
                };
                let st = s.v3.storage.get(&a).cloned().unwrap_or_default();
                let code = s.v3.code.get(&info.code_hash).map(|c| c.len()).unwrap_or(0);
                ok_json(serde_json::json!({
                    "address": hex::encode(a),
                    "code_hash": hex::encode(info.code_hash),
                    "code_bytes": code,
                    "deployer": hex::encode(info.deployer),
                    "deployed_at": info.height,
                    "admin": info.admin.map(hex::encode),
                    "upgraded_at": (info.upgraded_at > 0).then_some(info.upgraded_at),
                    "balance": s.acct(&a).balance,
                    "storage_entries": st.len(),
                    "storage_bytes": st.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>(),
                    "storage": st.iter().take(API_LIST_MAX).map(|(k, v)| serde_json::json!({
                        "key": hex::encode(k),
                        "key_text": crate::api::printable(k),
                        "value": hex::encode(v),
                    })).collect::<Vec<_>>(),
                    "height": self.chain.height(),
                }))
            }
            // answered by the view workers (see handle); kept for completeness
            ApiReq::View { .. } => err(503, "views are answered by the view workers"),
            ApiReq::Tx(tx) => match self.admit_tx(tx, None) {
                Ok(m) => ok_json(serde_json::json!({"ok": true, "message": m})),
                Err(w) => err(400, &w),
            },
            ApiReq::Genesis => ApiReply {
                status: 200,
                ctype: "application/octet-stream",
                body: self.genesis_bytes.clone(),
            },
            ApiReq::Faucet { to, ip } => {
                if self.faucet.is_none() {
                    return err(404, "this node runs no faucet");
                }
                let h = self.chain.height();
                let recent = |k: &String, m: &HashMap<String, u64>| {
                    m.get(k)
                        .is_some_and(|last| h < last + FAUCET_COOLDOWN_BLOCKS)
                };
                let akey = hex::encode(to);
                if recent(&akey, &self.faucet_given) || recent(&ip, &self.faucet_given) {
                    return err(
                        429,
                        &format!(
                            "faucet already used by this address or IP; try again in {FAUCET_COOLDOWN_BLOCKS} blocks"
                        ),
                    );
                }
                let fa = self.faucet.as_ref().unwrap().address();
                let each = FAUCET_AMOUNT + MIN_RELAY_FEE;
                let pending: u64 = self.pending(&fa) as u64 * each;
                if self.chain.state.acct(&fa).balance < each + pending {
                    return err(503, "faucet is empty");
                }
                // forget entries whose cooldown has passed, so the map stays bounded by recent use
                self.faucet_given
                    .retain(|_, last| h < *last + FAUCET_COOLDOWN_BLOCKS);
                self.faucet_given.insert(akey.clone(), h);
                self.faucet_given.insert(ip, h);
                let tx = self.submit_signed(
                    true,
                    TxKind::Transfer {
                        to,
                        amount: FAUCET_AMOUNT,
                    },
                );
                self.log(format!("faucet: {FAUCET_AMOUNT} -> {}", short(&to)));
                ok_json(
                    serde_json::json!({"ok": true, "amount": FAUCET_AMOUNT, "to": akey, "tx": hex::encode(tx.id())}),
                )
            }
        }
    }
}

pub struct NodeOpts {
    pub key: String,
    pub listen: String,
    pub external: Option<String>,
    pub seeds: Vec<String>,
    pub http: Option<String>,
    pub faucet: Option<String>,
}

pub fn run(dir: &Path, o: NodeOpts) {
    let genesis_bytes = fs::read(dir.join("genesis.bin")).expect("read genesis.bin");
    let (g, protocol) = load_genesis_protocol(dir);
    if seed_is_plain(dir, &o.key) {
        eprintln!(
            "WARNING: keys/{}.seed is not encrypted at rest; run `qchain encrypt-key --name {}` (see DEPLOY.md)",
            o.key, o.key
        );
    }
    let key = Arc::new(Keypair::from_seed(&load_seed(dir, &o.key)));
    let faucet = o
        .faucet
        .as_ref()
        .map(|f| Keypair::from_seed(&load_seed(dir, f)));
    let data = dir.join(format!("node-{}", o.key));
    fs::create_dir_all(&data).unwrap();

    // replay stored blocks (full re-validation, nothing trusted from disk)
    let mut chain = Chain::from_genesis_protocol(&g, protocol);
    // trusted Bitcoin-anchored checkpoints: "<height> <hex block hash>" per line
    match crate::anchor::parse_checkpoints(
        &fs::read_to_string(dir.join("checkpoints.txt")).unwrap_or_default(),
    ) {
        Ok(m) => chain.checkpoints = m,
        Err(e) => {
            eprintln!(
                "refusing to start: checkpoints.txt is invalid ({e}). A trust anchor must not be silently ignored."
            );
            std::process::exit(2);
        }
    }
    if !chain.checkpoints.is_empty() {
        println!(
            "[{}] {} trusted checkpoints loaded (latest at height {})",
            o.key,
            chain.checkpoints.len(),
            chain.checkpoints.keys().last().unwrap()
        );
    }
    let path = data.join("blocks.bin");
    // blocks.bin: heights 1..h-1 without votes; tip.bin: block h with its votes
    let mut recs: Vec<(Block, usize)> = vec![];
    if let Ok(mut f) = File::open(&path) {
        let mut buf = vec![];
        f.read_to_end(&mut buf).unwrap();
        let mut i = 0;
        while i + 4 <= buf.len() {
            let len = u32::from_be_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
            let Some(b) = buf.get(i + 4..i + 4 + len).and_then(de::<Block>) else {
                break;
            };
            i += 4 + len;
            recs.push((b, i));
        }
    }
    let mut tipb: Option<Block> = fs::read(data.join("tip.bin"))
        .ok()
        .and_then(|x| de::<Block>(&x));
    // drop records the tip already covers (crash between the two writes)
    if let Some(t) = &tipb {
        while recs
            .last()
            .is_some_and(|(b, _)| b.header.height >= t.header.height)
        {
            recs.pop();
        }
        if t.header.height != recs.len() as u64 + 1 {
            tipb = None; // gap: cannot trust it
        }
    }
    if tipb.is_none() {
        recs.pop(); // last stored block has no certificate without a tip
    }
    let mut seq: Vec<Block> = recs.iter().map(|(b, _)| b.clone()).collect();
    if let Some(t) = tipb {
        seq.push(t);
    }
    for i in 0..seq.len().saturating_sub(1) {
        seq[i].votes = seq[i + 1].last_commit.clone();
    }
    let mut replay_receipts: Vec<(u64, Vec<crate::vm::Receipt>)> = vec![];
    for b in seq {
        let h = b.header.height;
        if chain.commit(b).is_err() {
            break;
        }
        if !chain.state.v3.receipts.is_empty() {
            replay_receipts.push((h, chain.state.v3.receipts.clone()));
        }
    }
    // normalize disk to what the chain accepted
    {
        let h = chain.height() as usize;
        let keep = if h >= 2 {
            recs.get(h - 2).map(|r| r.1).unwrap_or(0)
        } else {
            0
        };
        // NOT truncate(true): the verified prefix of blocks.bin is kept; set_len below cuts the rest
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .unwrap();
        if f.metadata().unwrap().len() as usize != keep {
            println!("[{}] truncating store to the verified chain", o.key);
        }
        f.set_len(keep as u64).unwrap();
        if h >= 1 {
            write_tip(&data, chain.tip());
        }
    }
    let store = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    let me = key.address();
    let is_val = chain.state.is_active(&me);
    // address we tell peers to dial: --external, else the listen address if it is concrete
    let advertise = o
        .external
        .clone()
        .or_else(|| Some(o.listen.clone()))
        .filter(|a| valid_peer_addr(a));
    println!(
        "[{}] qchain {} node up  addr={}  chain_id={}  height={}  validator={}  advertise={}  http={}",
        o.key,
        env!("CARGO_PKG_VERSION"),
        short(&me),
        g.chain_id,
        chain.height(),
        is_val,
        advertise.as_deref().unwrap_or("none"),
        o.http.as_deref().unwrap_or("off")
    );

    let mut known = BTreeSet::new();
    for a in fs::read_to_string(data.join("peers.txt"))
        .unwrap_or_default()
        .lines()
        .chain(o.seeds.iter().map(|s| s.as_str()))
    {
        if valid_peer_addr(a.trim()) {
            known.insert(a.trim().to_string());
        }
    }
    let (evtx, evrx) = channel::<Ev>();
    let net = Arc::new(Net {
        key: key.clone(),
        chain_id: g.chain_id,
        ev: evtx.clone(),
        connected: Mutex::new(HashSet::new()),
        dialing: Mutex::new(HashSet::new()),
        seeds: known.iter().cloned().collect(),
        self_addrs: Mutex::new(advertise.iter().cloned().collect()),
        banned: Mutex::new(HashMap::new()),
        inbound: AtomicUsize::new(0),
        inbound_by_ip: Mutex::new(HashMap::new()),
        hs_limiter: Mutex::new(HsLimiter::default()),
        handshakes: AtomicUsize::new(0),
    });

    let listener = TcpListener::bind(&o.listen).expect("bind");
    {
        let net = net.clone();
        thread::spawn(move || {
            for s in listener.incoming().flatten() {
                // reserve the slot HERE, before spawning: counting inside the new thread let a burst
                // of connections all pass the check before any of them was counted
                if net.inbound.fetch_add(1, Ordering::Relaxed) >= MAX_INBOUND {
                    net.inbound.fetch_sub(1, Ordering::Relaxed);
                    continue; // full: drop the socket
                }
                let ip = s.peer_addr().map(|a| crate::api::limit_key(a.ip())).ok();
                if !ip.is_some_and(|ip| net.hs_limiter.lock().unwrap().allow(ip, Instant::now())) {
                    net.inbound.fetch_sub(1, Ordering::Relaxed);
                    continue; // too many handshakes from this address lately
                }
                let admitted = ip.is_some_and(|ip| {
                    if ip.is_loopback() {
                        return true; // local tools and local test networks; not reachable remotely
                    }
                    let mut m = net.inbound_by_ip.lock().unwrap();
                    let n = m.entry(ip).or_insert(0);
                    if *n >= MAX_INBOUND_PER_IP {
                        false
                    } else {
                        *n += 1;
                        true
                    }
                });
                if !admitted {
                    net.inbound.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let ip = ip.unwrap();
                let net = net.clone();
                thread::spawn(move || {
                    run_conn(s, None, net.clone());
                    net.inbound.fetch_sub(1, Ordering::Relaxed);
                    if ip.is_loopback() {
                        return;
                    }
                    let mut m = net.inbound_by_ip.lock().unwrap();
                    if let Some(n) = m.get_mut(&ip) {
                        *n -= 1;
                        if *n == 0 {
                            m.remove(&ip);
                        }
                    }
                });
            }
        });
    }
    if let Some(h) = &o.http {
        crate::api::serve(h, evtx.clone());
    }

    // seeds + remembered peers
    for a in &known {
        net.ensure_dialer(a.clone());
    }

    let chain_tip_votes: BTreeMap<Address, Vote> = chain
        .tip()
        .votes
        .iter()
        .map(|v| (v.validator, v.clone()))
        .collect();
    let chain_tip_round = chain.tip().votes.first().map(|v| v.round).unwrap_or(0);
    let mut n = Node {
        name: o.key.clone(),
        me,
        key,
        net,
        views: start_view_workers(),
        advertise,
        chain,
        genesis_bytes,
        data,
        store,
        peers: HashMap::new(),
        kick: RefCell::new(vec![]),
        known_peers: known,
        mempool: vec![],
        mempool_ids: HashSet::new(),
        tx_index: HashMap::new(),
        acct_index: HashMap::new(),
        recent_txs: std::collections::VecDeque::new(),
        receipts: HashMap::new(),
        receipt_order: VecDeque::new(),
        block_index: HashMap::new(),
        total_txs: 0,
        pending_by: HashMap::new(),
        eng: Engine::new(None, 0, vec![], [0; 32]).0,
        persisted: None,
        timers: vec![],
        pending_propose: None,
        last_commit: Instant::now(),
        last_gossip: Instant::now(),
        props: HashMap::new(),
        valid_cache: HashMap::new(),
        valid_states: HashMap::new(),
        round_props: BTreeMap::new(),
        vstore: BTreeMap::new(),
        reported: HashSet::new(),
        late_votes: chain_tip_votes,
        late_round: chain_tip_round,
        unjail_sent: 0,
        was_active: is_val,
        faucet,
        faucet_given: HashMap::new(),
    };
    for i in 0..n.chain.blocks.len() {
        let b = n.chain.blocks[i].clone();
        n.index_block(&b);
    }
    for (h, rs) in replay_receipts {
        n.index_receipts(h, &rs);
    }
    n.new_height(true);
    loop {
        match evrx.recv_timeout(Duration::from_millis(100)) {
            Ok(ev) => n.handle(ev),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        n.tick();
    }
}

#[cfg(test)]
mod relay_fee_tests {
    use super::*;
    use crate::crypto::Keypair;

    #[test]
    fn handshake_rate_limit_per_ip() {
        let mut l = HsLimiter::default();
        let t0 = Instant::now();
        let a: std::net::IpAddr = "203.0.113.7".parse().unwrap();
        let b: std::net::IpAddr = "203.0.113.8".parse().unwrap();
        let burst = HS_BURST as usize;
        for _ in 0..burst {
            assert!(l.allow(a, t0));
        }
        assert!(!l.allow(a, t0), "burst exhausted");
        assert!(l.allow(b, t0), "another address is not affected");
        assert!(
            l.allow(a, t0 + HS_REFILL),
            "one more after one refill period"
        );
        assert!(!l.allow(a, t0 + HS_REFILL));
        let lo: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        for _ in 0..1000 {
            assert!(l.allow(lo, t0), "loopback exempt");
        }
    }

    /// Regression: GetBlocks { from: u64::MAX } from any peer crashed the node (overflow check).
    #[test]
    fn sync_range_is_safe_for_any_peer_value() {
        for from in [
            0,
            1,
            2,
            199,
            200,
            201,
            1_000,
            u64::MAX / 2,
            u64::MAX - 201,
            u64::MAX,
        ] {
            for have in [0usize, 1, 2, 50, 202, 1_000] {
                if let Some((s, e)) = sync_range(from, have) {
                    assert!(1 <= s && s < e && e <= have && e - s <= SYNC_BATCH + 1);
                }
            }
        }
        assert_eq!(sync_range(1, 1_000), Some((1, SYNC_BATCH + 2)));
        assert_eq!(sync_range(0, 1_000), Some((1, SYNC_BATCH + 2)));
        assert_eq!(sync_range(u64::MAX, 1_000), None);
    }

    /// Review finding R2: a sync reply of busy blocks must fit one frame, and the receiver's loop
    /// (ask again while progress is made) must reach the tip.
    #[test]
    fn sync_replies_fit_one_frame_and_reach_the_tip() {
        let block = |h: u64, tx_bytes: usize| Block {
            header: Header {
                chain_id: 1,
                height: h,
                round: 0,
                prev: [0; 32],
                tx_root: [0; 32],
                last_commit_root: [0; 32],
                state_root: [0; 32],
                proposer: [0; 32],
                time: 0,
            },
            txs: vec![Tx {
                body: TxBody {
                    scheme: SCHEME_MLDSA65,
                    from: [1; 32],
                    kind: TxKind::Unjail,
                    fee: 1,
                    nonce: 0,
                    chain_id: 1,
                },
                sig: vec![7; tx_bytes],
                pk: None,
            }],
            last_commit: vec![],
            votes: vec![],
        };
        // 600 blocks of ~1 MB (what 300 transfers weigh) after a genesis placeholder
        let chain: Vec<Block> = (0..601).map(|h| block(h, 1_000_000)).collect();
        let mut next = 1u64;
        let mut replies = 0;
        while let Some(v) = sync_reply(&chain, next) {
            let frame = crate::codec::to_vec(&Msg::Blocks(v.clone())).unwrap().len();
            assert!(
                frame <= 16 << 20,
                "reply of {} blocks is {frame} bytes",
                v.len()
            );
            assert!(v.len() >= 2 || next as usize == chain.len() - 1);
            assert_eq!(v[0].header.height, next, "starts where we asked");
            // the receiver commits all but the last (whose certificate is in the next batch)
            next += (v.len() as u64 - 1).max(1);
            replies += 1;
            assert!(replies < 1_000, "no progress");
        }
        assert_eq!(next as usize, chain.len(), "reached the tip");
        // two of the largest blocks still fit
        let big: Vec<Block> = (0..3).map(|h| block(h, 6_500_000)).collect();
        let v = sync_reply(&big, 1).unwrap();
        assert_eq!(v.len(), 2);
        assert!(crate::codec::to_vec(&Msg::Blocks(v)).unwrap().len() <= 16 << 20);
        // light blocks still come SYNC_BATCH + 1 at a time
        let light: Vec<Block> = (0..1_000).map(|h| block(h, 100)).collect();
        assert_eq!(sync_reply(&light, 1).unwrap().len(), SYNC_BATCH + 1);
    }

    #[test]
    fn relay_fee_policy() {
        let k = Keypair::generate();
        let to = Keypair::generate().address();
        let t = |kind: TxKind, fee| Tx::build(&k, kind, fee, 0, 7);
        assert!(!pays_relay_fee(&t(TxKind::Transfer { to, amount: 5 }, 0)));
        assert!(pays_relay_fee(&t(
            TxKind::Transfer { to, amount: 5 },
            MIN_RELAY_FEE
        )));
        assert!(!pays_relay_fee(&t(TxKind::Stake { amount: 20_000 }, 0)));
        assert!(!pays_relay_fee(&t(
            TxKind::Delegate {
                validator: to,
                amount: 1
            },
            0
        )));
        // exempt: never price a jailed validator out of returning
        assert!(pays_relay_fee(&t(TxKind::Unjail, 0)));
    }
}
