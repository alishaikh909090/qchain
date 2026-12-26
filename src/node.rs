//! Node: P2P networking with peer discovery and DoS limits, mempool, proof-of-stake BFT
//! consensus, slashing detection, sync, storage, and the HTTP API / faucet backend.
//!
//! Consensus (per height):
//!   - leader = stake-weighted pick seeded by (prev hash, height, round); rounds time out.
//!   - the leader proposes; each active validator fully validates and votes (ML-DSA sig).
//!   - SAFETY RULE (`consensus`): one prevote and one precommit per round, and a validator locked on a block
//!     votes for another only with a proof of lock from a later round. What it signed is on disk before it is sent.
//!     Two >2/3-stake quorums share >1/3 of stake, so two final blocks at one height need >1/3 of stake to break this.
//!   - every node watches votes and proposals; a validator that signs two different ones for the same height and
//!     round is reported on-chain automatically (Evidence, ProposalEvidence) and loses its entire stake.
//!   - a validator restored from a backup signs nothing until that is safe (`backup::Hold`).
//!
//! Public-network hardening:
//!   - peer discovery: nodes advertise their listen address and exchange peer lists
//!   - inbound connection cap, bounded per-peer send queues (slow peers get dropped)
//!   - per-peer message rate limit; offenders are disconnected and their identity banned
//!   - per-sender mempool cap

use crate::api::{ApiReply, ApiReq};
use crate::chain::*;
use crate::compact::{Compact, Partial};
use crate::consensus::{Action, Engine, Snapshot, Timeout, VoteKind, VoteResult, timeout_ms};
use crate::crypto::*;
use crate::here::{Here, Item, Told, VoteId};
use crate::outbox::{Outbox, outbox};
use crate::p2p::{self, Msg};
use crate::pool::Pool;
use crate::relay::Relay;
use crate::routes::{self, Routes};
use crate::rules::Rules;
use rand_core::{OsRng, RngCore};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Least time between blocks (`--block-time-ms`; node policy).
pub const BLOCK_TIME_MS: u64 = 1000;
/// With no pending transactions, a leader waits this long after the last block before it proposes
/// an empty one, and the other validators stretch their round-0 propose timeout to match
/// (`--idle-block-ms`; node policy, not consensus). An empty block per second cost 1.1 GB of disk a
/// day with 4 validators; one per 30 s costs 38 MB. A transaction ends the wait at once.
pub const IDLE_BLOCK_MS: u64 = 30_000;
/// Votes/proposals for rounds beyond this are ignored (bounds memory; ~1 round per 4 s).
const MAX_ROUND: u32 = 100_000;
/// After this long without finalizing, also re-gossip every vote of the recent rounds.
const STALL_GOSSIP: Duration = Duration::from_millis(6000);
const REBROADCAST: Duration = Duration::from_millis(1500);
/// While a block is being decided the peers that ask at once are told this often what this node has.
const SAY_AGAIN: Duration = Duration::from_millis(300);
/// What came in this short ago may be on its way to the others, too: they are not asked yet whether they lack it.
const ON_ITS_WAY: Duration = Duration::from_millis(150);
/// A height that a peer is done with should be done here this much later.
const SOON: Duration = Duration::from_millis(100);
const SYNC_GRACE: Duration = Duration::from_millis(3000);
const SYNC_BATCH: usize = 200;
pub const MEMPOOL_MAX: usize = 10_000;

/// A pending transaction that this node has for this long goes into its block when validators with 2/3 of the
/// stake it is connected to have it; before, when all of them do.
const WAIT_FOR_ALL: Duration = Duration::from_secs(5);
/// A validator that lacked one even then is not waited for during this time.
const SLOW_FOR: Duration = Duration::from_secs(600);

fn vote_id(v: &SignedVote) -> VoteId {
    (v.kind, v.round, v.validator, v.hash)
}

/// Rounds in `Here::proposals`, the latest ones.
const MAX_ROUNDS_TOLD: usize = 64;

/// Does this tx meet the relay fee policy? (Protocol 5 has a lowest fee as a rule; it is the same.)
pub fn pays_relay_fee(tx: &Tx, r: &Rules) -> bool {
    tx.body.fee >= r.relay_fee || free_of_charge(&tx.body.kind)
}
/// How far a proposal's header time may be ahead of this node's clock before it refuses to vote.
pub(crate) const MAX_CLOCK_DRIFT_MS: u64 = 15_000;
const MEMPOOL_PER_SENDER: usize = 64;
/// Lines of one kind that anybody can cause, in a minute.
const LOG_SOME: u64 = 50;
/// Local proposer policy (NOT a consensus rule): at most this many transactions in a block we propose.
/// Without it a leader packs the whole mempool; measured on a 2-core box, a ~1450-tx block took longer
/// to verify than the propose timeout and cost 3 rounds. Validators still accept larger blocks.
const MAX_PROPOSE_TXS: usize = 300;
/// ... and no fewer than this, however slowly blocks reach the others (`Node::set_pace`).
const MIN_PROPOSE_TXS: usize = 20;
/// An own block that took longer than this to become final was too much for the lines between the validators.
const SLOW_BLOCK: Duration = Duration::from_millis(2500);
/// New transactions are announced together this often (at once after a quiet time).
const ANNOUNCE_EVERY: Duration = Duration::from_millis(30);
/// Ids of transactions in blocks to remember.
const DONE_IDS: usize = 20_000;
/// About as many bytes of transactions in one message: a vote may have to wait for one.
const TXS_BYTES: usize = 40_000;
const MAX_INBOUND: usize = 128;
/// Inbound connections (including ones still in the handshake) one IP address may hold, so a
/// single host cannot take every inbound slot or make the node do many handshakes in parallel.
const MAX_INBOUND_PER_IP: usize = 8;
/// Longest list the HTTP API returns (account history, recent transactions).
const API_LIST_MAX: usize = 100;
/// Longest list of token movements.
const TOKEN_MOVES_MAX: usize = 50;
/// Contract receipts a node keeps for its API (the chain itself only keeps the newest block's).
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
const BAN_TIME: Duration = Duration::from_secs(60);
/// token bucket: (refill per second, burst)
const RATE_NODE: (f64, f64) = (500.0, 2000.0);
const RATE_CLIENT: (f64, f64) = (50.0, 200.0);
pub const FAUCET_AMOUNT: u64 = 20_000;
pub const FAUCET_COOLDOWN_BLOCKS: u64 = 100;

/// End the program for a reason the operator can do something about: a sentence, not a panic.
pub fn cannot_start(why: String) -> ! {
    eprintln!("cannot start: {why}");
    std::process::exit(2)
}
/// The same for a port that is taken. Its own code (75, "try again"): what holds the port may be an old process that
/// is just ending, so a service manager should start the node again, as it does not after code 2.
pub fn port_taken(option: &str, addr: &str, why: String) -> ! {
    eprintln!("cannot start: {option} {addr}: {why}. Does another program use this port?");
    std::process::exit(75)
}
fn read_genesis(dir: &Path) -> Vec<u8> {
    let p = dir.join("genesis.bin");
    fs::read(&p).unwrap_or_else(|e| cannot_start(format!("{} cannot be read ({e})", p.display())))
}

pub fn load_genesis(dir: &Path) -> Genesis {
    load_genesis_protocol(dir).0
}
/// genesis.bin and the protocol (rule set) it fixes for the chain.
pub fn load_genesis_protocol(dir: &Path) -> (Genesis, u32) {
    let b = read_genesis(dir);
    if b.len() > (16 << 20) {
        cannot_start("genesis.bin is larger than 16 MB".into());
    }
    crate::chain::genesis_from_bytes(&b)
        .unwrap_or_else(|| cannot_start("genesis.bin is not a valid genesis file".into()))
}

pub fn load_seed(dir: &Path, name: &str) -> [u8; 32] {
    let p = dir.join("keys").join(format!("{name}.seed"));
    let text = fs::read_to_string(&p)
        .unwrap_or_else(|e| cannot_start(format!("{} cannot be read ({e})", p.display())));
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
        tx: Outbox,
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
    /// Who this node says it is to its peers: its key, but a key made for the occasion while it holds back after a restore.
    /// Peers keep one connection per identity. If the old machine still ran with this node's key, the two would push
    /// each other out, and this one would see too little of what the other signs.
    id: Mutex<Arc<Keypair>>,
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
    fn id(&self) -> Arc<Keypair> {
        self.id.lock().unwrap().clone()
    }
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
    let id = net.id();
    let hs = if dial {
        p2p::connect(s, &id, net.chain_id)
    } else {
        if net.handshakes.fetch_add(1, Ordering::Relaxed) >= MAX_CONCURRENT_HANDSHAKES {
            net.handshakes.fetch_sub(1, Ordering::Relaxed);
            return false; // busy: drop the connection before doing any work for it
        }
        let r = p2p::accept(s, &id, net.chain_id);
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
    if addr == id.address() {
        if let Some(a) = dial_addr {
            net.self_addrs.lock().unwrap().insert(a); // dialed ourselves; never again
        }
        return false;
    }
    if net.is_banned(&addr) {
        return false;
    }
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = outbox();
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

/// A round's proposal: pol_round, the leader's signature, and the peer it came from.
type Offer = (u32, Option<u32>, Vec<u8>, Option<u64>);

/// A proposed block that misses transactions.
struct Waiting {
    p: Partial,
    /// the rounds it is proposed in, to go on with once it is whole
    offers: Vec<Offer>,
    /// peers that sent it, so have it; the last one was asked at `asked`
    from: Vec<u64>,
    asked: Instant,
}

/// Transactions of a block asked for: how long until another peer that has them is asked. Long enough
/// for a full block on a slow line, or the same megabytes would be sent twice when there is least room.
const ASK_AGAIN: Duration = Duration::from_secs(5);
/// ... and this much longer for each transaction asked for: what 5.4 KB take at 1 Mbit/s.
const PER_TX: Duration = Duration::from_millis(45);

/// Blocks waiting for transactions at once. One leader's signature can start one per round it leads.
const MAX_WAITING: usize = 64;

enum Body {
    Full(Block),
    Compact(Compact),
}

struct Peer {
    tx: Outbox,
    /// takes blocks without their transactions (`compact`) and ids of pending ones (`relay`)
    compact: bool,
    /// asks at once for what it lacks, so it need not be sent what it gets from others (`routes`)
    asks: bool,
    routes: Routes,
    /// ids to tell it of at the next `announce`
    news: Vec<Hash>,
    /// what it was sent of this height, also what it was sent when it said it lacks it (`here`)
    told: Told,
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
    Peer(Outbox),
    Api(Sender<ApiReply>),
}

struct ViewJob {
    snap: ViewSnapshot,
    contract: Address,
    method: String,
    input: Vec<u8>,
    caller: Address,
    /// Some: a trial of a call that sends so many units along
    trial: Option<u64>,
    reply: ViewReply,
}

/// Questions to several tokens for one API answer (tokens.rs).
struct TokenJob {
    snap: ViewSnapshot,
    ask: TokenAsk,
    reply: Sender<ApiReply>,
}
enum TokenAsk {
    /// one contract, and what `holder` has of it
    One(Address, Option<Address>),
    /// all tokens the index knows for an address
    Of(Address, Arc<crate::store::Store>),
    /// rows of movements, with the tokens that occur in them
    In(Vec<serde_json::Value>, Vec<Address>),
}

enum Work {
    View(ViewJob),
    Tokens(TokenJob),
}

fn token_reply(s: &ViewSnapshot, ask: TokenAsk) -> ApiReply {
    use crate::{api::*, tokens::*};
    let mut v = match ask {
        TokenAsk::One(t, holder) => match describe(s, &t, holder.as_ref()) {
            Some(x) => serde_json::json!({"token": x}),
            None => return err(404, "no contract at this address"),
        },
        TokenAsk::Of(a, store) => {
            let all = store.tokens_of(&a);
            let first: Vec<Address> = all.iter().take(MOST).map(|x| x.0).collect();
            let mut list = describe_all(s, &first, Some(&a));
            for x in &mut list {
                let row = all.iter().find(|(t, ..)| x["address"] == hex::encode(t));
                if let Some((_, h, own)) = row {
                    x["last_moved"] = serde_json::json!(h);
                    x["used_by_holder"] = serde_json::json!(own);
                }
            }
            serde_json::json!({"tokens": list, "total": all.len()})
        }
        TokenAsk::In(rows, tokens) => {
            let known: serde_json::Map<_, _> = describe_all(s, &tokens, None)
                .into_iter()
                .map(|x| (x["address"].as_str().unwrap_or("").to_string(), x))
                .collect();
            serde_json::json!({"transfers": rows, "tokens": known})
        }
    };
    v["height"] = serde_json::json!(s.height());
    ok_json(v)
}

fn view_api_json(
    r: Result<crate::vm::Frame, &'static str>,
    deposit: Option<i64>,
    height: u64,
) -> ApiReply {
    match r {
        Ok(o) => crate::api::ok_json(serde_json::json!({
            "ok": o.ok,
            "return": hex::encode(&o.ret),
            "return_text": crate::api::printable(&o.ret),
            "gas_used": o.gas_used,
            "deposit": deposit,
            "error": o.error,
            "height": height,
        })),
        Err(w) => crate::api::err(400, w),
    }
}

/// `v` with the end of a wait: `<name>_height` for one that ends with a block (`release` alone for coins on their way back), `<name>_ms` for one
/// that ends at a time.
fn with_wait(r: &Rules, mut v: serde_json::Value, name: &str, at: u64) -> serde_json::Value {
    let key = match (r.knows_time, name) {
        (true, _) => format!("{name}_ms"),
        (false, "release") => name.into(),
        (false, _) => format!("{name}_height"),
    };
    v[key] = at.into();
    v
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

fn start_view_workers() -> SyncSender<Work> {
    let (tx, rx) = sync_channel::<Work>(VIEW_QUEUE);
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
                    let j = match job {
                        Ok(Work::View(j)) => j,
                        Ok(Work::Tokens(t)) => {
                            let _ = t.reply.send(token_reply(&t.snap, t.ask));
                            continue;
                        }
                        Err(_) => return,
                    };
                    let height = j.snap.height();
                    let mut deposit = None;
                    let r = match j.trial {
                        None => j.snap.call(&j.contract, &j.method, j.input, j.caller),
                        Some(n) => (j.snap)
                            .trial(&j.contract, &j.method, j.input, j.caller, n)
                            .map(|(f, d)| {
                                deposit = Some(d as i64);
                                f
                            }),
                    };
                    match j.reply {
                        ViewReply::Peer(p) => {
                            let _ = p.send(view_msg(r, height));
                        }
                        ViewReply::Api(a) => {
                            let _ = a.send(view_api_json(r, deposit, height));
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
    views: SyncSender<Work>,
    advertise: Option<String>,
    chain: Chain,
    genesis_bytes: Vec<u8>,
    data: PathBuf,
    /// block log + database (store.rs)
    store: Arc<crate::store::Store>,
    /// state also kept on disk (`--state-db`, mirror.rs)
    mirror: Option<crate::mirror::Mirror>,
    space: crate::space::Watch,
    /// accounts, contract storage and code on disk only (`--low-memory`)
    low_memory: bool,
    snapshot_every: u64,
    block_time: Duration,
    idle_block: Duration,
    peers: HashMap<u64, Peer>,
    kick: RefCell<Vec<u64>>,
    known_peers: BTreeSet<String>,
    /// pending transactions
    mempool: Pool,
    /// ids of those that had to go or were not taken because there are too many: not fetched again before the next block
    passed: HashSet<Hash>,
    /// lines of `log_some` since when, by kind
    some: HashMap<&'static str, (Instant, u64)>,
    /// `Pool::price_for` a block, as of when
    price: Option<(Instant, u64)>,
    eng: Engine,
    /// engine state last written to disk (skip identical writes)
    persisted: Option<Vec<u8>>,
    timers: Vec<(Instant, Timeout, u32)>,
    /// leader duty waiting for the block time (or the idle wait): (round, re-proposal of (hash, pol_round))
    pending_propose: Option<(u32, Option<(Hash, u32)>)>,
    last_commit: Instant,
    last_gossip: Instant,
    /// when the peers that ask at once were last told what this node has
    last_here: Instant,
    /// when each vote and proposal of this height came in
    heard: HashMap<Item, Instant>,
    /// rounds in which somebody signed for two blocks, or seems to (`look_for_two`)
    unusual: HashSet<u32>,
    /// peers that work on a later height than this node, and since when; one after the other is asked for the block (`catch_up`)
    ahead: (Instant, VecDeque<u64>),
    /// valid block bodies of this height, by hash
    props: HashMap<Hash, Block>,
    valid_cache: HashMap<Hash, bool>,
    /// post-state of each valid proposal of this height, keyed by block hash, with the tip it was
    /// executed on; lets commit skip re-executing the block
    valid_states: HashMap<Hash, (Hash, State)>,
    /// round -> (block hash, pol_round, leader signature): the first proposal seen per round
    round_props: BTreeMap<u32, (Hash, Option<u32>, Vec<u8>)>,
    /// rounds whose proposal the engine was told of (it needs the whole block; `round_props` the header only)
    proposed: BTreeSet<u32>,
    /// proposed blocks that miss transactions, by hash; the round's leader signed each
    partial: HashMap<Hash, Waiting>,
    /// peers that have the next block, final, while this node lacks transactions of it; the first was asked then
    behind: Vec<(u64, Instant)>,
    relay: Relay,
    /// since when a pending transaction is here, and the peers that have it, by its id
    holders: HashMap<Hash, (Instant, Vec<u64>)>,
    /// validators that leaders do not wait for, since when (`pick`)
    slow: HashMap<Address, Instant>,
    /// ids of transactions in the newest blocks, oldest first: a peer may still announce them
    done: (HashSet<Hash>, VecDeque<Hash>),
    /// last time the peers were told of new transactions / the relay gave up on late ones
    announced: Instant,
    gave_up: Instant,
    /// most transactions in the next block this node proposes (see `Node::set_pace`)
    pace: usize,
    /// when this node proposed at this height
    proposed_at: Option<Instant>,
    /// every verified vote of this height: (kind, round, validator) -> signed votes (1; more = equivocation)
    vstore: BTreeMap<(VoteKind, u32, Address), Vec<SignedVote>>,
    reported: HashSet<Address>,
    /// precommits for the tip block, collected for the next block's last_commit
    late_votes: BTreeMap<Address, Vote>,
    late_round: u32,
    unjail_sent: u64,
    was_active: bool,
    /// damaged blocks found on disk (scrub.rs), when a peer was last asked for one, and whom
    scrub: Option<crate::scrub::Shared>,
    asked_for_bad: (Instant, usize),
    /// addresses whose public keys the genesis has
    genesis_keys: HashSet<Address>,
    /// restored from a backup and not signing yet
    hold: Option<crate::backup::Hold>,
    /// the newest height another node was seen to sign for with this node's key, while this one held back
    key_elsewhere: Option<u64>,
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
        Msg::GetBlocks { .. } | Msg::GetBlockTxs { .. } => 20.0,
        // as many as single `Tx` messages would cost; ids and requests for a few are cheap
        Msg::Txs(t, _) => t.len().max(1) as f64,
        Msg::HaveTxs(ids) => 1.0 + ids.len() as f64 / 100.0,
        Msg::GetTxs(ids) => 1.0 + ids.len() as f64 / 10.0,
        Msg::Here(_) => 3.0,
        Msg::GetValidators => 5.0,
        _ => 1.0,
    }
}

/// `QCHAIN_NO_COMPACT=1`: neither send nor take blocks as lists, like a version before v0.23 (for tests).
fn takes_lists() -> bool {
    static YES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *YES.get_or_init(|| std::env::var("QCHAIN_NO_COMPACT").map_or(true, |v| v != "1"))
}

/// `QCHAIN_SEND_ALL=1`: every vote and proposal to every peer, as up to v0.29 (`routes`; for measurements and tests).
fn send_all() -> bool {
    static YES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *YES.get_or_init(|| std::env::var("QCHAIN_SEND_ALL").is_ok_and(|v| v == "1"))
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
fn sync_reply(blocks: &crate::blocklog::BlockLog, from: u64) -> Option<Vec<Block>> {
    let (start, end) = sync_range(from, blocks.len())?;
    let mut out = vec![];
    let mut bytes = 0usize;
    for b in blocks.range(start, end) {
        let n = crate::codec::to_vec(&b)
            .map(|x| x.len())
            .unwrap_or(usize::MAX);
        if out.len() >= 2 && bytes.saturating_add(n) > SYNC_BYTES {
            break;
        }
        bytes = bytes.saturating_add(n);
        out.push(b);
    }
    Some(out)
}

/// Atomically replace tip.bin (newest block, with its votes): temporary file, fsync, rename, then
/// fsync the directory so the rename itself survives a power cut.
pub(crate) fn write_tip(dir: &Path, b: &Block) -> std::io::Result<()> {
    let tmp = dir.join("tip.bin.tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(&crate::codec::to_vec(b).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, dir.join("tip.bin"))?;
    sync_dir(dir)
}

/// Make renames and new files in `dir` durable (a no-op where directories cannot be opened).
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    match File::open(dir) {
        Ok(d) => match d.sync_all() {
            // Windows cannot fsync a directory handle; its renames are journaled by NTFS
            Err(_) if cfg!(windows) => Ok(()),
            r => r,
        },
        Err(_) if cfg!(windows) => Ok(()),
        Err(e) => Err(e),
    }
}

/// A write to the node's own files failed (disk full, I/O error, permissions). The node stops at
/// once, before it sends anything that depends on the write; the files on disk are left in a state
/// the restart recovers from (every write is ordered for that, see `commit_block`). Panicking here
/// used to leave the cause buried in a backtrace.
fn storage_fatal(what: &str, e: impl std::fmt::Display) -> ! {
    eprintln!(
        "FATAL: storage write failed: {what}: {e}\n\
         The node stopped so that nothing is sent or decided on top of an incomplete write. Stored \
         blocks are intact up to the last completed write; fix the cause (e.g. free disk space) and \
         start the node again."
    );
    std::process::exit(74)
}

/// Milliseconds since the Unix epoch (file names in quarantine/ and layout copies).
pub(crate) fn now_ms_pub() -> u64 {
    now_ms()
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
    /// What anybody can cause as often as he likes: `LOG_SOME` lines of each kind in a minute, then only how many more there were.
    fn log_some(&mut self, kind: &'static str, s: String) {
        self.log_more();
        let n = &mut self.some.entry(kind).or_insert((Instant::now(), 0)).1;
        *n += 1;
        if *n <= LOG_SOME {
            self.log(s);
        }
    }
    fn log_more(&mut self) {
        let old = |at: Instant| at.elapsed() >= Duration::from_secs(60);
        for (kind, (_, n)) in self.some.iter().filter(|(_, (at, _))| old(*at)) {
            if *n > LOG_SOME {
                self.log(format!("{} more {kind} in a minute", *n - LOG_SOME));
            }
        }
        self.some.retain(|_, (at, _)| !old(*at));
    }
    /// Consensus trace, only with QCHAIN_TRACE_CONSENSUS=1 (diagnostics for tests; off by default,
    /// changes nothing else). Each line carries milliseconds since the Unix epoch.
    fn trace(&self, s: impl FnOnce() -> String) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *ON.get_or_init(|| std::env::var("QCHAIN_TRACE_CONSENSUS").is_ok_and(|v| v == "1")) {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            println!(
                "[{} #{}] TRACE t={ms} {}",
                self.name,
                self.chain.height(),
                s()
            );
        }
    }
    fn next_height(&self) -> u64 {
        self.chain.height() + 1
    }
    /// Whether this node signs: it is an active validator and not held back after a restore (backup.rs).
    fn active(&self) -> bool {
        self.hold.is_none()
            && self.chain.state.validators.contains_key(&self.me)
            && self.chain.state.is_active(&self.me)
    }
    fn push(&self, pid: u64, p: &Peer, m: Msg) {
        if p.tx.send(m).is_err() {
            self.kick.borrow_mut().push(pid); // peer can't keep up: drop it
        }
    }
    fn send(&self, pid: u64, m: Msg) {
        if let Some(p) = self.peers.get(&pid) {
            self.push(pid, p, m);
        }
    }
    /// A proposal to every node but the one it came from: as a list to those that take it if `list` (then this
    /// node must hold the block in `props`, to answer for its transactions), else whole.
    fn broadcast_proposal(&mut self, b: &Block, offer: &Offer, list: bool) {
        let (round, pol_round, sig, except) = offer;
        let (round, pol_round) = (*round, *pol_round);
        let (mut c, mut to) = (None, vec![]);
        for (pid, p) in &self.peers {
            if Some(*pid) == *except || !p.node {
                continue;
            }
            // ours goes to all; another leader's to those that do not get it from others anyway
            if except.is_some() && self.holds_back(p, round, &b.header.proposer) {
                continue;
            }
            to.push(*pid);
            let m = if list && p.compact {
                Msg::CompactProposal {
                    c: c.get_or_insert_with(|| Compact::of(b)).clone(),
                    round,
                    pol_round,
                    sig: sig.clone(),
                }
            } else {
                Msg::Proposal {
                    block: b.clone(),
                    round,
                    pol_round,
                    sig: sig.clone(),
                }
            };
            self.push(*pid, p, m);
        }
        let i = Item::Proposal(round);
        self.heard.entry(i).or_insert_with(Instant::now);
        self.mark_sent(i, &to);
    }
    /// These peers were sent this.
    fn mark_sent(&mut self, i: Item, to: &[u64]) {
        let now = Instant::now();
        for pid in to {
            if let Some(p) = self.peers.get_mut(pid).filter(|p| p.compact) {
                p.told.sent(i, now);
            }
        }
    }
    /// Is what `who` signed for this round not sent to this peer until it says that it lacks it (`routes`)? Only in round 0: when that did not
    /// do, nothing is saved any more.
    fn holds_back(&self, p: &Peer, round: u32, who: &Address) -> bool {
        p.asks
            && round == 0
            && !self.unusual.contains(&round)
            && !p.routes.wanted(who, self.next_height())
    }
    fn broadcast_vote(&mut self, sv: SignedVote, except: Option<u64>) {
        let ours = except.is_none();
        let to: Vec<u64> = (self.peers.iter())
            .filter(|(pid, p)| p.node && Some(**pid) != except)
            // a vote for no block is rare, and may be the other half of a double-sign
            .filter(|(_, p)| {
                ours || sv.hash.is_none() || !self.holds_back(p, sv.round, &sv.validator)
            })
            .map(|(pid, _)| *pid)
            .collect();
        let i = Item::Vote(vote_id(&sv));
        if sv.height == self.next_height() {
            self.heard.entry(i).or_insert_with(Instant::now);
        }
        self.mark_sent(i, &to);
        for pid in to {
            self.send(pid, Msg::Vote(sv.clone()));
        }
    }
    /// Somebody signed for another block than the one this node knows of this round: either the round has two, or that validator tells others
    /// something else. Everything of such a round goes to everybody at once, so that whoever has the other half sees both.
    fn look_for_two(&mut self, round: u32) {
        let Some((known, pol_round, sig)) = self.round_props.get(&round).cloned() else {
            return;
        };
        let votes = |s: &Self| -> Vec<SignedVote> {
            let of_round = s.vstore.iter().filter(|((_, r, _), _)| *r == round);
            of_round.flat_map(|(_, l)| l.clone()).collect()
        };
        let other = |v: &SignedVote| v.hash.is_some_and(|h| h != known);
        if self.unusual.contains(&round) || !votes(self).iter().any(other) {
            return;
        }
        self.unusual.insert(round);
        let peers: Vec<u64> = (self.peers.iter())
            .filter(|(_, p)| p.node && p.asks)
            .map(|(pid, _)| *pid)
            .collect();
        let new = |s: &Self, pid: &u64, i: &Item| s.peers[pid].told.never(i);
        for sv in votes(self) {
            let i = Item::Vote(vote_id(&sv));
            let to: Vec<u64> = peers.iter().copied().filter(|p| new(self, p, &i)).collect();
            self.mark_sent(i, &to);
            for pid in to {
                self.send(pid, Msg::Vote(sv.clone()));
            }
        }
        if let Some(b) = self.props.get(&known).cloned() {
            let i = Item::Proposal(round);
            let to: Vec<u64> = peers.iter().copied().filter(|p| new(self, p, &i)).collect();
            self.mark_sent(i, &to);
            for pid in to {
                let (c, sig) = (Compact::of(&b), sig.clone());
                let m = Msg::CompactProposal {
                    c,
                    round,
                    pol_round,
                    sig,
                };
                self.send(pid, m);
            }
        }
    }
    fn broadcast_commit(&mut self, b: Block, except: Option<u64>) {
        let (mut c, mut to) = (None, vec![]);
        for (pid, p) in &self.peers {
            if Some(*pid) != except && p.node {
                if p.asks {
                    // it has the votes itself, or asks when it hears that this height is done (`new_height`)
                    continue;
                }
                to.push(*pid);
                let m = match p.compact {
                    true => Msg::CompactCommit(c.get_or_insert_with(|| Compact::of(&b)).clone()),
                    false => Msg::Commit(b.clone()),
                };
                self.push(*pid, p, m);
            }
        }
        self.mark_sent(Item::Final(b.header.height), &to);
    }
    fn reply_client(&self, pid: u64, text: String) {
        if let Some(p) = self.peers.get(&pid)
            && !p.node
        {
            self.push(pid, p, Msg::Ack(text));
        }
    }
    fn drop_peer(&mut self, pid: u64) {
        self.relay.gone(pid);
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
        let who = match &self.faucet {
            Some(f) if kp_is_faucet => f.address(),
            _ => self.me,
        };
        let acct = self.chain.state.acct(&who);
        let nonce = acct.nonce + self.mempool.count(&who) as u64;
        // faucet payouts pay the relay fee like anyone else; evidence and unjail are exempt
        let fee = if kp_is_faucet {
            crate::pool::fee_at(self.price_now(), self.chain.state.rules().relay_fee)
        } else {
            0
        };
        let kp = match &self.faucet {
            Some(f) if kp_is_faucet => f,
            _ => self.key.as_ref(),
        };
        let mut tx = Tx::build(kp, kind, fee, nonce, self.chain.chain_id);
        if acct.pk.is_some() {
            tx = tx.without_pk();
        }
        let id = tx.id();
        let price = crate::pool::price(&tx, self.chain.state.rules());
        (self.mempool).insert(tx.clone(), price, acct.nonce, acct.balance);
        self.spread(id, &tx, &[]);
        tx
    }
    /// Tell the peers of a transaction that is new here. Those that have it (`has`) are told the id all the same:
    /// so they know that this node has it too (`holders`).
    fn spread(&mut self, id: Hash, tx: &Tx, has: &[u64]) {
        for p in self.peers.values_mut() {
            if p.node && p.compact {
                p.news.push(id);
            }
        }
        self.holders.insert(id, (Instant::now(), has.to_vec()));
        for (pid, p) in &self.peers {
            if p.node && !p.compact && !has.contains(pid) {
                self.push(*pid, p, Msg::Tx(tx.clone()));
            }
        }
    }
    /// Send the ids collected for each peer, and ask for announced transactions this node lacks.
    fn announce(&mut self) {
        let now = Instant::now();
        if now - self.announced >= ANNOUNCE_EVERY {
            let mut out = vec![];
            for (pid, p) in &mut self.peers {
                if !p.news.is_empty() {
                    let n = p.news.len().min(crate::relay::IDS);
                    out.push((*pid, p.news.drain(..n).collect()));
                }
            }
            if !out.is_empty() {
                self.announced = now;
            }
            for (pid, ids) in out {
                self.send(pid, Msg::HaveTxs(ids));
            }
        }
        if now - self.gave_up > Duration::from_secs(1) {
            self.gave_up = now;
            self.relay.give_up(now);
        }
        for (pid, ids) in self.relay.asks(now) {
            self.send(pid, Msg::GetTxs(ids));
        }
    }
    /// Pending transactions a peer asks for, a few to a message.
    fn on_get_txs(&self, pid: u64, ids: Vec<Hash>) {
        let (mut some, mut gone, mut bytes) = (vec![], vec![], 0);
        // each once, however often it was asked for
        let ids: BTreeSet<Hash> = ids.into_iter().take(crate::relay::IDS).collect();
        for id in ids {
            let Some(t) = self.mempool.get(&id) else {
                gone.push(id);
                continue;
            };
            bytes += crate::codec::to_vec(t).map_or(0, |b| b.len());
            some.push(t.clone());
            if bytes >= TXS_BYTES {
                self.send(pid, Msg::Txs(std::mem::take(&mut some), vec![]));
                bytes = 0;
            }
        }
        if !some.is_empty() || !gone.is_empty() {
            self.send(pid, Msg::Txs(some, gone));
        }
    }
    /// What a transaction has to pay to be in the next block, as a price (`crate::pool`).
    fn price_now(&mut self) -> u64 {
        match self.price {
            Some((at, p)) if at.elapsed() < Duration::from_secs(1) => p,
            _ => {
                let p = self.mempool.price_for(self.pace);
                self.price = Some((Instant::now(), p));
                p
            }
        }
    }

    /// At most `n` pending transactions for a block of this node, preferably those that the validators it is
    /// connected to have already (`Pool::choose`). Only validators count, by their stake: other peers can
    /// connect freely, and must not be able to hold transactions back by keeping silent. A validator can, once
    /// for `WAIT_FOR_ALL`; after that nobody waits for it for `SLOW_FOR`.
    fn pick(&mut self, n: usize) -> Vec<Tx> {
        let near: HashMap<u64, Address> = (self.peers.iter())
            .filter(|(_, p)| p.node && p.compact)
            .map(|(pid, p)| (*pid, p.addr))
            .collect();
        let mut stake: HashMap<Address, u64> = self.chain.state.active_set().into_iter().collect();
        stake.retain(|a, _| near.values().any(|n| n == a));
        let all: u128 = stake.values().map(|s| *s as u128).sum();
        self.slow.retain(|_, at| at.elapsed() < SLOW_FOR);
        let (mut spread, mut late) = (HashSet::new(), HashSet::new());
        for (id, _) in self.mempool.iter() {
            let ok = self.holders.get(id).is_none_or(|(since, has)| {
                let has: HashSet<&Address> = has.iter().filter_map(|p| near.get(p)).collect();
                let lack = || stake.iter().filter(|(a, _)| !has.contains(a));
                let waited = since.elapsed() > WAIT_FOR_ALL;
                if waited {
                    late.extend(lack().map(|(a, _)| *a));
                }
                let without: u128 = lack().map(|(_, s)| *s as u128).sum();
                without * 3 <= all && (waited || lack().all(|(a, _)| self.slow.contains_key(a)))
            });
            if ok {
                spread.insert(*id);
            }
        }
        for a in late {
            self.slow.entry(a).or_insert_with(Instant::now);
        }
        (self.mempool).choose(n, MIN_PROPOSE_TXS, |id| spread.contains(id))
    }

    /// How many transactions to put in the next own block, after a height ended. Half as many when the lines
    /// between the validators could not carry the last ones: a proposal was seen that did not become the
    /// block, or an own block took long. A quarter more after each well filled block that went through. Without this,
    /// leaders on slow lines propose what cannot arrive before the round times out, again and again.
    fn set_pace(&mut self) {
        let tip = self.chain.tip();
        let round = tip.votes.first().map_or(0, |v| v.round);
        let lost = self.round_props.keys().any(|r| *r < round);
        let slow = self.proposed_at.is_some_and(|t| {
            tip.header.proposer == self.me && !tip.txs.is_empty() && t.elapsed() > SLOW_BLOCK
        });
        if lost || slow {
            self.pace = (self.pace / 2).max(MIN_PROPOSE_TXS);
        } else if tip.txs.len() * 4 >= self.pace * 3 {
            self.pace = (self.pace + self.pace / 4).min(MAX_PROPOSE_TXS);
        }
        self.proposed_at = None;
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
        // a vote is sent only after this returns, so a failure must stop the node, not be skipped
        let res = File::create(&tmp)
            .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()))
            .and_then(|_| fs::rename(&tmp, self.cons_path()))
            .and_then(|_| sync_dir(&self.data));
        if let Err(e) = res {
            storage_fatal("consensus.bin", e);
        }
        self.persisted = Some(bytes);
    }

    /// Start consensus for the next height (fresh, or restored from disk after a crash).
    fn new_height(&mut self, restore: bool) {
        let h = self.next_height();
        let vals = self.chain.state.active_set();
        let me = self.active().then_some(self.me);
        let first = self.chain.proposer_for(h, 0);
        self.set_pace();
        self.last_commit = Instant::now();
        self.timers.clear();
        self.pending_propose = None;
        self.props.clear();
        self.valid_cache.clear();
        self.valid_states.clear();
        self.round_props.clear();
        self.heard.clear();
        self.unusual.clear();
        self.ahead.1.clear();
        let state = &self.chain.state;
        for p in self.peers.values_mut() {
            p.told.new_height(h);
            if h.is_multiple_of(64) {
                p.routes.keep(|a| state.is_active(a));
            }
        }
        self.proposed.clear();
        self.partial.clear();
        self.behind.clear();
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
            let (e, mut acts) = Engine::restore(me, vals, first, snap);
            self.eng = e;
            // The engine counts the votes we signed before the stop. The node must hold them too, or it
            // would neither send them again nor have them for the certificate. Each is signed again with the
            // same content (kind, height, round, hash): that is the same vote, not a second one.
            if me.is_some() {
                for (kind, round, hash) in self.eng.my_votes_since(0) {
                    let sv = SignedVote::sign(&self.key, self.chain.chain_id, kind, h, round, hash);
                    let l = self.vstore.entry((kind, round, self.me)).or_default();
                    l.push(sv);
                }
            }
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
            let (e, acts) = Engine::new(me, h, vals, first);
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
                    self.trace(|| {
                        format!("timer {kind:?} r{round} {} ms", timeout_ms(kind, round))
                    });
                    let at = Instant::now() + Duration::from_millis(timeout_ms(kind, round));
                    self.timers.push((at, kind, round));
                }
                Action::Vote { kind, round, hash } => {
                    if !self.active() {
                        continue;
                    }
                    self.trace(|| {
                        format!(
                            "send {kind:?} r{round} {}",
                            hash.map(|x| short(&x)).unwrap_or("nil".into())
                        )
                    });
                    if kind == VoteKind::Precommit && hash.is_some() {
                        crate::failpoint::hit("before_precommit_sent", || {});
                    }
                    let sv = SignedVote::sign(&self.key, self.chain.chain_id, kind, h, round, hash);
                    self.vstore
                        .entry((kind, round, self.me))
                        .or_default()
                        .push(sv.clone());
                    self.broadcast_vote(sv, None);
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

    /// Ask one peer after the other for the blocks that have gone bad on disk (scrub.rs).
    fn ask_for_bad_blocks(&mut self) {
        const EVERY: Duration = Duration::from_secs(5);
        let Some(s) = &self.scrub else { return };
        if self.asked_for_bad.0.elapsed() < EVERY {
            return;
        }
        self.asked_for_bad.0 = Instant::now();
        let Some(from) = s.lock().unwrap().damaged.keys().next().copied() else {
            return;
        };
        let mut ids: Vec<u64> = (self.peers.iter())
            .filter(|(_, p)| p.node)
            .map(|(pid, _)| *pid)
            .collect();
        ids.sort_unstable();
        if !ids.is_empty() {
            self.asked_for_bad.1 = self.asked_for_bad.1.wrapping_add(1);
            let pid = ids[self.asked_for_bad.1 % ids.len()];
            self.send(pid, Msg::GetBlocks { from });
        }
    }

    /// Put blocks from a peer in the place of damaged ones, if they are what was there.
    fn mend(&mut self, v: &[Block]) {
        let Some(s) = self.scrub.clone() else { return };
        for b in v {
            let h = b.header.height;
            if !s.lock().unwrap().damaged.contains_key(&h) {
                continue;
            }
            let Some(loc) = self.store.loc(h) else {
                continue;
            };
            let Some(b) = crate::scrub::replacement(b.clone(), &loc, &self.genesis_keys) else {
                self.log(format!(
                    "IGNORE a copy of block {h} that is not the one stored here"
                ));
                continue;
            };
            let keep = (self.data.join("quarantine")).join(format!("block-{h}-{}.bad", now_ms()));
            match self.store.mend(&b, &keep) {
                Ok(()) => {
                    let mut f = s.lock().unwrap();
                    f.damaged.remove(&h);
                    f.repaired += 1;
                    drop(f);
                    self.log(format!(
                        "stored block {h} is right again: written from another node's copy. What was there is in {}",
                        keep.display()
                    ));
                }
                Err(e) => self.log(format!("stored block {h} could not be written again: {e}")),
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

    fn commit_block(&mut self, mut b: Block, announce: bool, from: Option<u64>) -> bool {
        let hash = b.header.hash();
        // The body this node executed, not the one that came with the certificate: the header does not cover
        // the public keys transactions carry, and `commit_validated` does not execute again (AUDIT_PREP F55).
        if let Some(own) = self.props.get(&hash) {
            b.txs = own.txs.clone();
        }
        // a snapshot of this height carries the state before it too (StateSnapshot.parent);
        // copying the state is O(1)
        let parent = (self.snapshot_every > 0
            && b.header.height.is_multiple_of(self.snapshot_every))
        .then(|| self.chain.state.clone());
        let before = self.chain.state.validators.clone();
        let old = (self.mirror.is_some()).then(|| self.chain.state.clone());
        let tip = self.chain.tip().header.hash();
        let before_ms = self.chain.tip().header.time;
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
        let ran = self.chain.state.v3.ran();
        // on disk, in this order (crash-safe at every step, docs/STORAGE.md): (1) the block before
        // the tip is appended to the block log WITHOUT its votes (its certificate is this block's
        // last_commit) and synced; (2) tip.bin = this block with its votes; (3) one database
        // transaction records (1)'s location, this block as committed, and the indexes.
        let n = self.chain.blocks.len();
        let mut stored = None;
        if n >= 3 {
            let prev = self
                .chain
                .blocks
                .get_ref(n - 2)
                .expect("block before the tip is in memory");
            match self.store.append(prev) {
                Ok(loc) => stored = Some(((n - 2) as u64, loc)),
                Err(e) => storage_fatal("block log", e),
            }
        }
        crate::failpoint::hit("after_append", || {});
        if let Err(e) = write_tip(&self.data, &b) {
            storage_fatal("tip.bin", e);
        }
        crate::failpoint::hit("after_tip", || {});
        let item = crate::store::Item {
            stored,
            block: &b,
            receipts: &ran.0,
            sent: &ran.1,
        };
        if let Err(e) = self.store.commit(&[item]) {
            storage_fatal("state.redb", e);
        }
        crate::failpoint::hit("after_db_commit", || {});
        if n >= 3 {
            // the block is in the log and the database now: memory may drop the oldest one
            self.chain.blocks.note_written(n - 2);
        }
        if let Some(old) = old {
            self.mirror_step(&old);
            if self.low_memory {
                self.state_to_disk();
            }
        }
        if let Some(parent) = parent {
            self.write_snapshot(parent);
        }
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
                    "JAILED validator {} for downtime (1% slashed, release at {})",
                    short(a),
                    s.rules().when(v.jail_release)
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
        for id in &included {
            if self.done.0.insert(*id) {
                self.done.1.push_back(*id);
            }
        }
        while self.done.1.len() > DONE_IDS
            && let Some(id) = self.done.1.pop_front()
        {
            self.done.0.remove(&id);
        }
        let mut sim = self.chain.state.clone();
        let (h, chain_id) = (self.next_height(), self.chain.chain_id);
        self.mempool.after_block(
            Instant::now(),
            |id, t| {
                // signature was verified when the tx entered the mempool (admit_tx / own txs)
                !included.contains(id)
                    && match apply_tx_envelope(&mut sim, t, chain_id, &[0; 32], h) {
                        Ok(()) => true,
                        Err(Reject::BadNonce { expected, got }) => got > expected,
                        Err(_) => false,
                    }
            },
            |a| {
                let a = self.chain.state.acct(a);
                (a.nonce, a.balance)
            },
        );
        self.holders.retain(|id, _| self.mempool.contains(id));
        self.passed.clear();
        self.price = None;
        self.late_votes = b.votes.iter().map(|v| (v.validator, v.clone())).collect();
        self.late_round = b.votes.first().map(|v| v.round).unwrap_or(0);
        if let Some(mut hold) = self.hold {
            use crate::backup::{Hold, Step};
            let me = self.me;
            let signed = |v: &[Vote]| v.iter().any(|v| v.validator == me);
            if (signed(&b.votes) && hold.from_elsewhere(b.header.time))
                || (signed(&b.last_commit) && hold.from_elsewhere(before_ms))
            {
                self.key_used_elsewhere(b.header.height);
                hold = self.hold.unwrap_or(hold);
            }
            let r = match hold.on_block(before_ms, b.header.time, now_ms()) {
                Step::Wait => Ok(()),
                Step::ClockSlow => {
                    self.log(format!(
                        "WARNING: this computer's clock is slow: block {} is {} s ahead of it. Set it right: until \
                         then this restored node does not sign",
                        b.header.height,
                        b.header.time.saturating_sub(now_ms()) / 1000
                    ));
                    self.hold = Some(hold);
                    hold.save(&self.data)
                }
                Step::End => {
                    self.hold = None;
                    self.key_elsewhere = None;
                    // from now on this node is itself to its peers: they connect again
                    *self.net.id.lock().unwrap() = self.key.clone();
                    for pid in self.peers.keys().copied().collect::<Vec<_>>() {
                        self.drop_peer(pid);
                    }
                    self.log(format!(
                        "block {} was made after this node was restored from a backup: it may sign again from the \
                         next one on",
                        b.header.height
                    ));
                    Hold::end(&self.data)
                }
            };
            if let Err(e) = r {
                storage_fatal(Hold::FILE, e);
            }
        }
        let now_active = self.active();
        if now_active != self.was_active {
            self.log(format!(
                "this node is {} a validator",
                if now_active { "now" } else { "no longer" }
            ));
            self.was_active = now_active;
        }
        if announce {
            self.broadcast_commit(b, from);
        }
        self.new_height(false);
        if announce {
            self.say_here(from);
        }
        true
    }

    /// Take what the tip changed into the state on disk (`--state-db`), after the block itself is on disk.
    /// Nothing the node decides depends on it: if it cannot be right, say so, stop keeping it, and go on.
    /// With `--low-memory` the accounts are nowhere else, so then the node stops.
    fn mirror_step(&mut self, old: &State) {
        let tip = &self.chain.tip().header;
        let Some(m) = &mut self.mirror else { return };
        let waited = m.times.waited;
        if let Err(e) = m.step(old, &self.chain.state, tip.height, &tip.state_root) {
            if self.low_memory {
                crate::treebase::stop(&self.data, &e);
            }
            let (h, on) = (tip.height, m.written);
            self.log(format!(
                "ERROR: STATE-DB OFF at block {h}: {e}. The node goes on with the state in memory; the \
                 state on disk stays at block {on} or a little after and is checked at the next start. \
                 Please report this"
            ));
            self.mirror = None;
            return;
        }
        let waited = m.times.waited - waited;
        if waited > Duration::from_millis(100) {
            let what = format!(
                "state-db: the disk cannot keep up, block {} waited {} ms for it",
                tip.height,
                waited.as_millis()
            );
            self.log(what);
        }
    }

    /// `--low-memory`: go on with the state read from disk, dropping what the block changed from memory.
    fn state_to_disk(&mut self) {
        let m = self.mirror.as_ref().expect("the node stops when it is off");
        if let Err(e) = m.put_on_disk(&mut self.chain.state) {
            crate::treebase::stop(&self.data, &e);
        }
    }

    /// Save the state after the tip, and the state before it (`parent`), as `snapshot.bin`, on
    /// another thread: copying a state is O(1) (persistent maps), encoding it is not. Written to a
    /// temporary file, synced, renamed. A failure here costs only restart speed: it is logged.
    fn write_snapshot(&self, parent: State) {
        let snap = StateSnapshot {
            version: SNAPSHOT_VERSION,
            chain_id: self.chain.chain_id,
            genesis: self.chain.blocks.get_ref(0).expect("genesis").header.hash(),
            height: self.chain.height(),
            hash: self.chain.tip().header.hash(),
            parent,
            state: self.chain.state.clone(),
        };
        let data = self.data.clone();
        thread::spawn(move || {
            let Ok(bytes) = crate::codec::to_vec(&snap) else {
                return;
            };
            // one temporary file per height: two snapshots written at once never share one
            let tmp = data.join(format!("snapshot-{}.tmp", snap.height));
            let ok = File::create(&tmp)
                .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()))
                .and_then(|_| fs::rename(&tmp, data.join("snapshot.bin")))
                .and_then(|_| sync_dir(&data));
            if let Err(e) = ok {
                let _ = fs::remove_file(&tmp);
                eprintln!("state snapshot at height {} not written: {e}", snap.height);
            }
        });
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
        body: Body,
        round: u32,
        pol: Option<u32>,
        sig: Vec<u8>,
        from: Option<u64>,
    ) {
        let h = self.next_height();
        let header = match &body {
            Body::Full(b) => &b.header,
            Body::Compact(c) => &c.block.header,
        };
        if header.height != h || round > MAX_ROUND || pol.is_some_and(|p| p >= round) {
            return;
        }
        let hash = header.hash();
        let leader = self.eng.proposer(round);
        self.trace(|| {
            format!(
                "proposal r{round} {} pol {pol:?} via peer {from:?}",
                short(&hash)
            )
        });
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
            Some((h0, p0, _)) if h0 == hash && p0 == pol => {}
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
            None => {
                self.round_props.insert(round, (hash, pol, sig.clone()));
                (self.heard).insert(Item::Proposal(round), Instant::now());
                self.look_for_two(round);
            }
        }
        if self.proposed.contains(&round) {
            return; // already known: no re-relay
        }
        // 3. the block itself
        let offer = (round, pol, sig, from);
        if self.valid_cache.get(&hash) == Some(&false) {
            self.tell_engine(round, hash, pol, false);
        } else if let Some(b) = self.props.get(&hash) {
            let b = b.clone();
            self.on_block(b, offer);
        } else {
            match body {
                // changed on the way, so it says nothing about the block: the right one may still come
                Body::Full(b) if !self.body_fits(&b) => self.log(format!(
                    "IGNORE a copy of proposal {} whose transactions or votes are not the header's",
                    short(&hash)
                )),
                Body::Full(b) => {
                    self.partial.remove(&hash);
                    self.on_block(b, offer);
                }
                Body::Compact(c) => self.on_list(c, hash, offer),
            }
        }
    }

    fn body_fits(&self, b: &Block) -> bool {
        crate::compact::body_fits(b, |a| self.chain.state.acct(a).pk.is_some())
    }

    fn tell_engine(&mut self, round: u32, hash: Hash, pol: Option<u32>, valid: bool) {
        self.proposed.insert(round);
        let leader = self.eng.proposer(round);
        let acts = self.call(|e| e.on_proposal(round, leader, hash, pol, valid));
        self.drive(acts);
    }

    /// A proposal, signed by its round's leader, as a list of transactions. The block is not here yet.
    fn on_list(&mut self, c: Compact, hash: Hash, offer: Offer) {
        let from = offer.3;
        if let Some(w) = self.partial.get_mut(&hash) {
            if !w.offers.iter().any(|o| o.0 == offer.0) {
                w.offers.push(offer);
            }
            if let Some(pid) = from.filter(|p| !w.from.contains(p)) {
                w.from.insert(0, pid);
                if w.from.len() == 1 {
                    self.whole_or_ask(hash); // whoever sent it first is gone
                }
            }
            return;
        }
        if self.partial.len() >= MAX_WAITING {
            return; // it is sent again every REBROADCAST
        }
        if !c.fits_header() {
            return self.log(format!(
                "IGNORE a list for proposal {} that is not the header's",
                short(&hash)
            ));
        }
        let mut p = Partial::new(c);
        p.fill(self.mempool.iter(), |a| self.chain.state.acct(a).pk);
        let w = Waiting {
            p,
            offers: vec![offer],
            from: from.into_iter().collect(),
            asked: Instant::now(),
        };
        self.partial.insert(hash, w);
        self.whole_or_ask(hash);
    }

    /// Go on with a block that has all its transactions now, or ask the newest peer that has it for the rest.
    fn whole_or_ask(&mut self, hash: Hash) {
        let Some(mut w) = self.partial.remove(&hash) else {
            return;
        };
        match w.p.finish() {
            // the header does not cover which transactions carry a key: that may have been changed on the way
            Ok(b) if !self.body_fits(&b) => self.log(format!(
                "IGNORE a list for proposal {} that leaves out a public key",
                short(&hash)
            )),
            Ok(b) => {
                for o in w.offers {
                    // the first one may have decided the height
                    if b.header.height == self.next_height() && !self.proposed.contains(&o.0) {
                        self.on_block(b.clone(), o);
                    }
                }
            }
            Err(p) => {
                w.p = *p;
                w.asked = Instant::now();
                w.from.retain(|p| self.peers.contains_key(p));
                if let Some(pid) = w.from.last() {
                    let want = w.p.missing();
                    self.trace(|| {
                        format!("ask for {} transactions of {}", want.len(), short(&hash))
                    });
                    self.send(*pid, Msg::GetBlockTxs { block: hash, want });
                }
                self.partial.insert(hash, w);
            }
        }
    }

    /// The transactions a peer asks for, of a proposal of this height or of the newest block.
    fn on_get_block_txs(&self, pid: u64, block: Hash, want: Vec<u32>) {
        let tip = self.chain.tip();
        let b = match self.props.get(&block) {
            Some(b) => b,
            None if tip.header.hash() == block => tip,
            None => return,
        };
        let want: BTreeSet<u32> = want.into_iter().collect();
        let txs: Vec<(u32, Tx)> = (want.into_iter())
            .filter_map(|i| Some((i, b.txs.get(i as usize)?.clone())))
            .collect();
        self.send(pid, Msg::BlockTxs { block, txs });
    }

    /// The next block, final, as a list. This node usually has the block: it voted for it.
    fn on_commit_list(&mut self, c: Compact, pid: u64) {
        let (h, hash) = (c.block.header.height, c.hash());
        if h < self.next_height() {
            return;
        }
        if h == self.next_height() {
            let votes = c.block.votes.clone();
            let whole = match self.props.get(&hash) {
                Some(b) => Some(b.clone()),
                None if c.fits_header() => {
                    let mut p = Partial::new(c);
                    p.fill(self.mempool.iter(), |a| self.chain.state.acct(a).pk);
                    p.finish().ok().filter(|b| self.body_fits(b))
                }
                None => return,
            };
            if let Some(mut b) = whole {
                b.votes = votes;
                self.commit_block(b, true, Some(pid));
                return;
            }
        }
        // fetch it whole, from one peer at a time
        if self.behind.iter().any(|b| b.0 == pid) {
            return;
        }
        self.behind.push((pid, Instant::now()));
        if self.behind.len() == 1 {
            let from = self.next_height();
            self.send(pid, Msg::GetBlocks { from });
        }
    }

    /// Ask someone else for what was asked and did not come.
    fn ask_again(&mut self) {
        let late: Vec<Hash> = (self.partial.iter())
            .filter(|(_, w)| {
                let gone = w.from.last().is_none_or(|p| !self.peers.contains_key(p));
                gone && !w.from.is_empty()
                    || w.asked.elapsed() > ASK_AGAIN + PER_TX * w.p.missing().len() as u32
            })
            .map(|(h, _)| *h)
            .collect();
        for h in late {
            if let Some(w) = self.partial.get_mut(&h).filter(|w| !w.from.is_empty()) {
                w.from.rotate_right(1);
            }
            self.whole_or_ask(h);
        }
        if let Some((_, at)) = self.behind.first()
            && at.elapsed() > ASK_AGAIN
        {
            self.behind.remove(0);
            self.behind.retain(|(p, _)| self.peers.contains_key(p));
            if let Some((pid, at)) = self.behind.first_mut() {
                *at = Instant::now();
                let (pid, from) = (*pid, self.chain.height() + 1);
                self.send(pid, Msg::GetBlocks { from });
            }
        }
    }

    /// A proposed block, whole and with the body its header was made for.
    fn on_block(&mut self, block: Block, offer: Offer) {
        let hash = block.header.hash();
        let (round, pol) = (offer.0, offer.1);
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
        // 3b. deterministic validation against our own chain state (cached per block)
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
        } else {
            self.unusual.insert(round); // the leader may have sent others a good one
        }
        self.broadcast_proposal(&block, &offer, valid);
        self.tell_engine(round, hash, pol, valid);
    }

    /// This node holds back after a restore, and yet its key signs for blocks made since: another node runs with it. Say so, and
    /// wait again from here: this node must not become the second one that signs.
    fn key_used_elsewhere(&mut self, h: u64) {
        let Some(mut hold) = self.hold else { return };
        hold.again(self.chain.tip().header.time);
        self.hold = Some(hold);
        self.key_elsewhere = Some(h);
        self.log(format!(
            "ERROR: ANOTHER NODE RUNS WITH THIS KEY: it signed for block {h}, and this node, restored from a backup, has signed \
             nothing. Turn one of the two off, for good: two nodes with one key lose the whole stake. This one goes on \
             waiting for as long as it sees the other"
        ));
        if let Err(e) = hold.save(&self.data) {
            storage_fatal(crate::backup::Hold::FILE, e);
        }
    }

    fn on_vote(&mut self, sv: SignedVote, from: u64) {
        let tip_h = self.chain.height();
        if let Some(hold) = self.hold
            && sv.validator == self.me
            && (sv.height == tip_h || sv.height == tip_h + 1)
            && hold.from_elsewhere(self.chain.tip().header.time)
            && (self.chain.state.validators.get(&self.me))
                .is_some_and(|vi| sv.verify_with(&vi.pk, self.chain.chain_id))
        {
            self.key_used_elsewhere(sv.height);
        }
        if sv.height == tip_h || sv.height == tip_h + 1 {
            // whoever sends this has it from somebody else, and will have the next ones
            if let Some(p) = self.peers.get_mut(&from).filter(|p| p.asks) {
                p.routes.elsewhere(sv.validator);
            }
        }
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
                self.broadcast_vote(sv, Some(from));
            }
            return;
        }
        if sv.height != self.next_height() || sv.round > MAX_ROUND {
            return;
        }
        self.trace(|| {
            format!(
                "recv {:?} r{} {} from {}",
                sv.kind,
                sv.round,
                sv.hash.map(|x| short(&x)).unwrap_or("nil".into()),
                short(&sv.validator)
            )
        });
        let key = (sv.kind, sv.round, sv.validator);
        if self
            .vstore
            .get(&key)
            .is_some_and(|l| l.iter().any(|x| x.hash == sv.hash))
        {
            // already have exactly this vote. Say so, once: with the vote itself, since whoever sends it has no need of it
            let i = Item::Vote(vote_id(&sv));
            if let Some(p) = self.peers.get_mut(&from).filter(|p| p.asks)
                && p.routes.tell(sv.validator)
                && p.told.never(&i)
            {
                p.told.sent(i, Instant::now());
                self.send(from, Msg::Vote(sv));
            }
            return;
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
            let line = format!(
                "REJECT forged vote claiming validator {}",
                short(&sv.validator)
            );
            self.log_some("votes refused", line);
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
        let round = sv.round;
        self.broadcast_vote(sv, Some(from));
        self.look_for_two(round);
        self.drive(acts);
    }

    /// What a peer in `round` may need of this height: our own votes and our proof of lock; every vote of the
    /// recent rounds only when the height has been stuck for a while (bandwidth).
    fn to_repeat(&self, round: u32) -> BTreeSet<VoteId> {
        let mut want: BTreeSet<VoteId> = (self.eng.my_votes_since(round.saturating_sub(2)))
            .into_iter()
            .map(|(k, r, h)| (k, r, self.me, h))
            .collect();
        want.extend(self.eng.proof_votes());
        if self.last_commit.elapsed() > STALL_GOSSIP {
            want.extend(self.eng.votes_since(round.saturating_sub(1)));
        }
        want
    }
    /// The proposals to repeat: of the round, and of our proof of lock.
    fn rounds_to_repeat(&self) -> BTreeSet<u32> {
        let mut rounds = BTreeSet::from([self.eng.round()]);
        rounds.extend(self.eng.valid().map(|v| v.0));
        rounds
    }
    fn stored_vote(&self, (k, r, who, h): &VoteId) -> Option<&SignedVote> {
        let l = self.vstore.get(&(*k, *r, *who))?;
        l.iter().find(|x| x.hash == *h)
    }

    /// Periodic re-gossip: peers are told what this node has (`here`). Those of before v0.23 are sent all of it.
    fn gossip(&mut self) {
        let m = Msg::Here(self.here());
        for (pid, p) in &self.peers {
            if p.node && p.compact && p.tx.waiting() == 0 {
                self.push(*pid, p, m.clone());
            }
        }
        let old = |p: &Peer| p.node && !p.compact && p.tx.waiting() == 0;
        let old: Vec<u64> = (self.peers.iter())
            .filter(|(_, p)| old(p))
            .map(|(pid, _)| *pid)
            .collect();
        if old.is_empty() || !self.active() {
            return;
        }
        for v in self.to_repeat(self.eng.round()) {
            if let Some(sv) = self.stored_vote(&v) {
                for pid in &old {
                    self.send(*pid, Msg::Vote(sv.clone()));
                }
            }
        }
        for r in self.rounds_to_repeat() {
            if let Some((hash, pol_round, sig)) = self.round_props.get(&r)
                && let Some(block) = self.props.get(hash)
            {
                for pid in &old {
                    let m = Msg::Proposal {
                        block: block.clone(),
                        round: r,
                        pol_round: *pol_round,
                        sig: sig.clone(),
                    };
                    self.send(*pid, m);
                }
            }
        }
    }

    /// Tell the peers that ask at once what this node has now, all but `except`.
    fn say_here(&mut self, except: Option<u64>) {
        self.last_here = Instant::now();
        let to = |(pid, p): &(&u64, &Peer)| {
            p.node && p.asks && Some(**pid) != except && p.tx.waiting() == 0
        };
        if self.peers.iter().any(|x| to(&x)) {
            let m = Msg::Here(self.here());
            for (pid, p) in self.peers.iter().filter(to) {
                self.push(*pid, p, m.clone());
            }
        }
    }
    /// A peer is done with this height. If this node is not soon, too, it asks that peer: a `Here` that names nothing is answered with the block.
    fn catch_up(&mut self, now: Instant) {
        if now.duration_since(self.ahead.0) < SOON {
            return;
        }
        if let Some(pid) = self.ahead.1.pop_front() {
            self.ahead.0 = now;
            let height = self.next_height();
            let (votes, proposals) = (vec![], vec![]);
            let m = Msg::Here(Here {
                height,
                round: 0,
                votes,
                proposals,
            });
            self.send(pid, m);
        }
    }

    fn here(&self) -> Here {
        let active: Vec<Address> = self.active_order();
        let votes = self.vstore.values().flatten().map(vote_id);
        let fetching = |r: &u32| {
            let hash = self.round_props.get(r).map(|p| p.0);
            hash.is_some_and(|h| self.partial.contains_key(&h))
        };
        Here {
            height: self.next_height(),
            round: self.eng.round(),
            votes: crate::here::held(votes, &active),
            proposals: (self.round_props.keys().rev().take(MAX_ROUNDS_TOLD))
                .filter(|r| self.proposed.contains(r) || fetching(r))
                .copied()
                .collect(),
        }
    }
    fn active_order(&self) -> Vec<Address> {
        let l = self.chain.state.active_set();
        l.into_iter().map(|(a, _)| a).collect()
    }

    /// Send a peer what it lacks of this height, or the final block it has not seen.
    fn on_here(&mut self, pid: u64, w: Here) {
        let Some(p) = self.peers.get(&pid).filter(|p| p.node && p.compact) else {
            return;
        };
        let (h, now) = (self.next_height(), Instant::now());
        // asked first: a message is built only when it goes out
        let due = |i: &Item| p.told.due(i, now);
        let (mut out, tip) = (vec![], self.chain.tip());
        let (mut knows, mut lacked) = (vec![], vec![]);
        // what others signed goes to a peer that asks for it at once from some of those that have it, not from all
        let others = self.peers.values().filter(|p| p.node && p.asks).count() - p.asks as usize;
        let mine = |i: &Item| {
            let long = |at: &Instant| now.duration_since(*at) >= ON_ITS_WAY;
            self.heard.get(i).is_some_and(long) && routes::answers(others, OsRng.next_u64())
        };
        if w.height > h && p.asks {
            if self.ahead.1.is_empty() {
                self.ahead.0 = now;
            }
            if self.ahead.1.len() < 8 && !self.ahead.1.contains(&pid) {
                self.ahead.1.push_back(pid);
            }
        }
        if w.height < h {
            let i = Item::Final(tip.header.height);
            // one that has nothing of its height asks this node for the block (`catch_up`); else it told everybody what it has, and some answer
            let asks_us = w.votes.is_empty() && w.proposals.is_empty();
            let some = || {
                self.last_commit.elapsed() >= ON_ITS_WAY
                    && routes::answers(others, OsRng.next_u64())
            };
            if tip.header.height > 0 && due(&i) && (!p.asks || asks_us || some()) {
                out.push((i, Msg::CompactCommit(Compact::of(tip))));
            }
        } else if w.height == h {
            let active = self.active_order();
            for v in self.to_repeat(self.eng.round().min(w.round)) {
                if due(&Item::Vote(v))
                    && !w.has(&v, &active)
                    && let Some(sv) = self.stored_vote(&v)
                {
                    out.push((Item::Vote(v), Msg::Vote(sv.clone())));
                }
            }
            for (v, sv) in self.vstore.values().flatten().map(|sv| (vote_id(sv), sv)) {
                let i = Item::Vote(v);
                if !p.asks || sv.validator == self.me || out.iter().any(|o| o.0 == i) {
                    continue;
                }
                if w.has(&v, &active) {
                    if p.told.never(&i) {
                        knows.push(sv.validator);
                    }
                } else if sv.round + 1 >= w.round && due(&i) && mine(&i) {
                    lacked.push(sv.validator);
                    out.push((i, Msg::Vote(sv.clone())));
                }
            }
            for r in self.rounds_to_repeat() {
                let i = Item::Proposal(r);
                let leader = self.eng.proposer(r);
                if due(&i)
                    && !w.proposals.contains(&r)
                    && (!p.asks || leader == self.me || mine(&i))
                    && let Some((hash, pol, sig)) = self.round_props.get(&r)
                    && let Some(b) = self.props.get(hash)
                {
                    let m = Msg::CompactProposal {
                        c: Compact::of(b),
                        round: r,
                        pol_round: *pol,
                        sig: sig.clone(),
                    };
                    lacked.push(leader);
                    out.push((i, m));
                }
            }
        }
        if let Some(p) = self.peers.get_mut(&pid) {
            for a in knows {
                p.routes.elsewhere(a);
            }
            for a in lacked {
                p.routes.lacked(&a, h);
            }
        }
        for (i, m) in out {
            self.send(pid, m);
            if let Some(p) = self.peers.get_mut(&pid) {
                p.told.sent(i, now);
            }
        }
    }

    fn tick(&mut self) {
        if let Some(v) = self.chain.state.validators.get(&self.me) {
            let h = self.next_height();
            let over = self.chain.state.clock(h) >= v.jail_release;
            if v.jailed && !v.tombstoned && over && self.unjail_sent + 5 < h {
                self.unjail_sent = h;
                self.log("jail period over, submitting Unjail".into());
                self.submit_own(TxKind::Unjail);
            }
        }
        let now = Instant::now();
        if let Some(w) = self.space.look(now) {
            self.log(w);
        }
        // timers
        let h = self.next_height();
        // there is something to propose now: the leader no longer has the idle wait, only the usual time from here on. If it is off,
        // the next one takes over after that, not at the end of a wait that has lost its reason
        if self.mempool.any_ready() {
            let usual = now + Duration::from_millis(timeout_ms(Timeout::Propose, 0));
            for (at, k, r) in &mut self.timers {
                if *k == Timeout::Propose && *r == 0 {
                    *at = (*at).min(usual);
                }
            }
        }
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
            // while idle the round-0 leader waits `idle_block` before proposing: give it that time
            // plus the usual propose timeout, instead of moving to round 1 after 3 s
            if k == Timeout::Propose && r == 0 && !self.mempool.any_ready() {
                let until = self.last_commit
                    + self.idle_block.saturating_sub(self.block_time)
                    + Duration::from_millis(timeout_ms(k, 0));
                if Instant::now() < until {
                    self.timers.push((until, k, r));
                    continue;
                }
            }
            self.trace(|| {
                format!(
                    "timeout {k:?} r{r} fired (engine round {})",
                    self.eng.round()
                )
            });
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
        self.ask_for_bad_blocks();
        self.ask_again();
        self.announce();
        if self.next_height() != h {
            return;
        }
        if self.last_gossip.elapsed() > REBROADCAST {
            self.last_gossip = Instant::now();
            self.gossip();
        }
        if !self.heard.is_empty() && self.last_here.elapsed() > SAY_AGAIN {
            self.say_here(None);
        }
        self.catch_up(Instant::now());
        if !self.active() {
            return;
        }
        // leader duty: at least the block time after the previous commit; in round 0 with nothing
        // to include, the idle wait (a transaction arriving ends it; later rounds never wait)
        if let Some((round, reuse)) = self.pending_propose {
            let since = self.last_commit.elapsed();
            let waited = since >= self.block_time
                && (round > 0
                    || reuse.is_some()
                    || self.mempool.any_ready()
                    || since >= self.idle_block);
            if round != self.eng.round() {
                self.pending_propose = None; // we moved on before we got to propose
            } else if waited {
                self.pending_propose = None;
                let (block, pol) = match reuse {
                    Some((hash, vr)) => match self.props.get(&hash) {
                        Some(b) => (b.clone(), Some(vr)),
                        None => return,
                    },
                    None => {
                        // a later round: the block of the one before did not get through in time
                        let pool = self.pick((self.pace >> round.min(4)).max(MIN_PROPOSE_TXS));
                        let lc: Vec<Vote> = self.late_votes.values().cloned().collect();
                        let (b, dropped) = self.chain.propose(self.me, round, &pool, lc, now_ms());
                        for (id, e) in dropped {
                            self.log_some(
                                "transactions dropped",
                                format!("drop tx {}: {:?}", short(&id), e),
                            );
                            self.mempool.remove(&id);
                        }
                        (b, None)
                    }
                };
                let hash = block.header.hash();
                // on disk before the signature exists: after a crash from here on this round is not proposed in again
                self.eng.about_to_propose(round);
                self.persist();
                crate::failpoint::hit("before_proposal_signed", || {});
                let sig = self.sign_proposal(round, pol, hash);
                self.proposed_at = Some(Instant::now());
                self.log(format!(
                    "propose {} (round {}, {} txs{})",
                    short(&hash),
                    round,
                    block.txs.len(),
                    if pol.is_some() { ", re-proposal" } else { "" }
                ));
                self.on_proposal(Body::Full(block), round, pol, sig, None);
            } else if since >= self.block_time && !self.eng.waits_to_propose() {
                // nothing to propose: the wait can be long. Nothing is signed yet, and if the node is stopped now it may still take its turn.
                self.eng.wait_to_propose(round);
                self.persist();
            }
        }
    }

    /// Heartbeat: ping quiet node peers, drop silent ones (see PEER_SILENT).
    fn check_peers(&mut self) {
        self.log_more();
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
        let mut sources = self.relay.arrived(&id, Instant::now());
        if self.mempool.contains(&id) {
            return Ok(format!("accepted (already pending) {}", short(&id)));
        }
        let sender = tx.sender();
        let acct = self.chain.state.acct(&sender);
        let r = self.chain.state.rules();
        let (price, lowest) = (crate::pool::price(&tx, r), crate::pool::lowest_fee(&tx, r));
        let full = |least: u64| {
            match price > least {
            false => format!(
                "mempool full: many transactions are waiting, and this one needs a fee of {} now",
                r.show(crate::pool::fee_at(least.saturating_add(1), lowest))
            ),
            true => "mempool full, and this one cannot be next: one before it is missing, or the coins do not reach for all of them".into(),
        }
        };
        // only one transaction per (sender, nonce) can ever be included, so a second one is not kept beside the first, but in
        // its place if it pays a tenth more: each costs every node a message, and the sender's coins end after a few
        let instead = self.mempool.at(&sender, tx.body.nonce);
        let tenth = instead.map(|(_, p)| p.saturating_add((p / 10).max(1)));
        let least = self.mempool.least().filter(|l| price <= *l);
        let why = if tx.body.chain_id != self.chain.chain_id {
            Some("wrong chain id".into())
        } else if acct.pk.is_none() && tx.pk.is_none() {
            Some("unknown public key: include it in your first transaction".into())
        } else if let Some(l) = least
            && instead.is_none()
        {
            // before the signature is checked: what is turned away should cost little
            self.passed.insert(id);
            Some(full(l))
        } else if !tx.sig_ok_with(acct.pk.as_deref()) {
            Some("bad signature".into())
        } else if tx.body.nonce < acct.nonce {
            Some("stale nonce (replay)".into())
        } else if !pays_relay_fee(&tx, r) {
            Some("fee below the minimum relay fee (1)".into())
        } else if tx.body.cost().is_none_or(|c| c > acct.balance) {
            Some("insufficient funds".into())
        } else if let Some(t) = tenth {
            (price < t).then(|| {
                format!(
                    "a transaction with this nonce is already pending; one in its place needs a fee of {}",
                    r.show(crate::pool::fee_at(t, lowest))
                )
            })
        } else if self.mempool.count(&sender) >= MEMPOOL_PER_SENDER {
            Some("too many pending txs from this sender".into())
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
        let why = why.or(dry);
        let room = match &why {
            None => (self.mempool.make_room(&tx, price, acct.nonce, acct.balance)).map_err(|l| {
                self.passed.insert(id);
                full(l)
            }),
            Some(w) => Err(w.clone()),
        };
        let gone = match room {
            Ok(gone) => gone,
            Err(w) => {
                self.log_some(
                    "transactions refused",
                    format!("REJECT tx {}: {}", short(&id), w),
                );
                return Err(w);
            }
        };
        for x in gone.into_iter().chain(instead.map(|(x, _)| x)) {
            let line = format!("tx {} goes for {}, which pays more", short(&x), short(&id));
            self.log_some("transactions that had to go", line);
            self.holders.remove(&x);
            self.passed.insert(x);
        }
        (self.mempool).insert(tx.clone(), price, acct.nonce, acct.balance);
        sources.extend(from);
        self.spread(id, &tx, &sources);
        // a proposed block may be waiting for just this one
        let mut whole = vec![];
        for (h, w) in &mut self.partial {
            w.p.fill([(&id, &tx)].into_iter(), |a| self.chain.state.acct(a).pk);
            if w.p.missing().is_empty() {
                whole.push(*h);
            }
        }
        for h in whole {
            self.whole_or_ask(h);
        }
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
                    let me = self.net.id().address();
                    let opener = if dial { me } else { addr };
                    if opener == me.min(addr) {
                        self.drop_peer(old);
                    } else {
                        return; // dropping `tx` closes the new connection
                    }
                }
                let _ = tx.send(Msg::Hello {
                    height: self.chain.height(),
                    listen: self.advertise.clone(),
                });
                let (_, burst) = RATE_CLIENT;
                self.peers.insert(
                    pid,
                    Peer {
                        tx,
                        compact: false,
                        asks: false,
                        routes: Routes::default(),
                        news: vec![],
                        told: Told::default(),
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
                        trial,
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
                    trial,
                    reply: ViewReply::Api(reply.clone()),
                };
                if self.views.try_send(Work::View(job)).is_err() {
                    let _ = reply.send(crate::api::err(503, "node busy: try again"));
                }
            }
            Ev::Api {
                req: req @ (ApiReq::Token { .. } | ApiReq::Tokens(_) | ApiReq::TokenMoves { .. }),
                reply,
            } => match self.token_ask(req) {
                Err(r) => {
                    let _ = reply.send(r);
                }
                Ok(ask) => {
                    let job = TokenJob {
                        snap: ViewSnapshot::of(&self.chain.state, self.chain.height()),
                        ask,
                        reply: reply.clone(),
                    };
                    if self.views.try_send(Work::Tokens(job)).is_err() {
                        let _ = reply.send(crate::api::err(503, "node busy: try again"));
                    }
                }
            },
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
                    if takes_lists() {
                        let mut can = vec![crate::compact::FEATURE.to_string()];
                        can.extend((!send_all()).then(|| routes::FEATURE.into()));
                        self.send(pid, Msg::Peers(can));
                    }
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
                if list.iter().any(|a| a == crate::compact::FEATURE)
                    && takes_lists()
                    && let Some(p) = self.peers.get_mut(&pid)
                {
                    p.compact = true;
                    p.asks = !send_all() && list.iter().any(|a| a == routes::FEATURE);
                    // what is pending already, for a peer that just started or was cut off
                    p.news = self.mempool.ids();
                }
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
            } => self.on_proposal(Body::Full(block), round, pol_round, sig, Some(pid)),
            Msg::CompactProposal {
                c,
                round,
                pol_round,
                sig,
            } => self.on_proposal(Body::Compact(c), round, pol_round, sig, Some(pid)),
            Msg::CompactCommit(c) => self.on_commit_list(c, pid),
            Msg::HaveTxs(ids) => {
                let (pool, done, passed) = (&self.mempool, &self.done.0, &self.passed);
                for id in ids.iter().filter(|i| pool.contains(i)) {
                    let l = &mut (self.holders.entry(*id))
                        .or_insert_with(|| (Instant::now(), vec![]))
                        .1;
                    if !l.contains(&pid) {
                        l.push(pid);
                    }
                }
                let have = |i: &Hash| pool.contains(i) || done.contains(i) || passed.contains(i);
                self.relay.announced(pid, ids, have, Instant::now());
            }
            Msg::GetTxs(ids) => self.on_get_txs(pid, ids),
            Msg::Txs(txs, gone) => {
                self.relay.refused(pid, &gone);
                for tx in txs {
                    self.on_tx(tx, pid);
                }
            }
            Msg::GetBlockTxs { block, want } => self.on_get_block_txs(pid, block, want),
            Msg::BlockTxs { block, txs } => {
                if let Some(w) = self.partial.get_mut(&block) {
                    w.p.take(txs);
                    if w.p.missing().is_empty() {
                        self.whole_or_ask(block);
                    }
                }
            }
            Msg::Vote(sv) => self.on_vote(sv, pid),
            Msg::Here(w) => self.on_here(pid, w),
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
                self.mend(&v);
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
                    self.last_commit = Instant::now() + SYNC_GRACE - self.block_time;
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
                let r = self.store.receipt(&id);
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
                    trial: None,
                    reply: ViewReply::Peer(p),
                };
                if self.views.try_send(Work::View(job)).is_err() {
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
    /// What the view workers need to answer a question about tokens; or the answer, if they are not needed.
    fn token_ask(&self, req: ApiReq) -> Result<TokenAsk, ApiReply> {
        use crate::{api::err, store::*};
        const NO_INDEX: &str =
            "token lists are not enabled on this node (--role validator); ask an RPC node";
        match req {
            ApiReq::Token { token, holder } => Ok(TokenAsk::One(token, holder)),
            _ if !self.store.role.indexes() => Err(err(404, NO_INDEX)),
            ApiReq::Tokens(a) => Ok(TokenAsk::Of(a, self.store.clone())),
            ApiReq::TokenMoves { of, by_token } => {
                let by = if by_token { BY_TOKEN } else { BY_HOLDER };
                let (mut rows, mut tokens) = (vec![], vec![]);
                for (h, i, e) in self.store.token_moves(by, &of, TOKEN_MOVES_MAX) {
                    // the index says where; the transaction, its receipt and the block say what
                    let row = (|| {
                        let b = self.chain.blocks.get(h as usize)?;
                        let id = b.txs.get(i as usize)?.id();
                        let (_, r) = self.store.receipt(&id)?;
                        let m = crate::tokens::Move::of(r.events.get(e as usize)?)?;
                        let row = serde_json::json!({
                            "tx": hex::encode(id), "height": h, "time": b.header.time,
                            "token": hex::encode(m.token), "from": hex::encode(m.from), "to": hex::encode(m.to),
                            "amount": m.amount.to_string(),
                        });
                        Some((m.token, row))
                    })();
                    let Some((token, row)) = row else { continue };
                    if !tokens.contains(&token) {
                        tokens.push(token);
                    }
                    rows.push(row);
                }
                Ok(TokenAsk::In(rows, tokens))
            }
            _ => Err(err(404, "not found")),
        }
    }

    fn api(&mut self, req: ApiReq) -> ApiReply {
        use crate::api::*;
        match req {
            ApiReq::Status => {
                let price = self.price_now();
                let s = &self.chain.state;
                let r = s.rules();
                // typical block interval: the MEDIAN gap over the last 100 blocks, so a period when the
                // network was down does not distort it (block 1's parent is genesis, not a wall clock)
                let nb = self.chain.blocks.len();
                let times: Vec<u64> = self
                    .chain
                    .blocks
                    .range(nb.saturating_sub(101).max(1), nb)
                    .iter()
                    .map(|b| b.header.time)
                    .collect();
                let mut gaps: Vec<u64> = times
                    .windows(2)
                    .map(|w| w[1].saturating_sub(w[0]))
                    .collect();
                gaps.sort_unstable();
                let avg_block_ms = gaps.get(gaps.len() / 2).copied().unwrap_or(0);
                let ms = |t: Duration| t.as_secs_f64() * 1e3;
                ok_json(serde_json::json!({
                    "chain_id": self.chain.chain_id,
                    "protocol": s.protocol,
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
                    "total_txs": self.store.role.indexes().then(|| self.store.tx_count()),
                    "storage_role": self.store.role.name(),
                    "state_db": self.mirror.as_ref().map(|m| serde_json::json!({
                        "height": m.height,
                        "written": m.written,
                        "last_ms": ms(m.times.last),
                        "slowest_ms": ms(m.times.slowest),
                        "write_last_ms": ms(m.times.write_last),
                        "write_slowest_ms": ms(m.times.write_slowest),
                        "waited_ms": ms(m.times.waited),
                    })),
                    "restored_waiting": self.hold.is_some(),
                    "key_used_elsewhere": self.key_elsewhere,
                    "stored_blocks": self.scrub.as_ref().map(|s| {
                        let s = s.lock().unwrap();
                        serde_json::json!({
                            "checking": s.at,
                            "passes": s.passes,
                            "last_check_ms": s.last_done_ms,
                            "damaged": s.damaged.len(),
                            "first_damaged": s.damaged.keys().next(),
                            "repaired": s.repaired,
                        })
                    }),
                    "disk_free_mb": self.space.free.map(|b| b >> 20),
                    "avg_block_ms": avg_block_ms,
                    "faucet": self.faucet.as_ref().map(|f| serde_json::json!({
                        "address": hex::encode(f.address()),
                        "balance": s.acct(&f.address()).balance,
                        "amount": FAUCET_AMOUNT * r.coin,
                    })),
                    // every amount in this API counts units; a coin is `coin` of them
                    "coin": r.coin,
                    "decimals": r.decimals,
                    "min_fee": r.relay_fee,
                    // what a transaction has to pay to be in the next block, in thousandths of the lowest fee it can have
                    "price": price,
                    "gas_per_unit": r.gas_per_unit,
                    "unbonding": r.unbonding(),
                    "deposit_per_byte": r.deposit_per_byte,
                    "deposits": s.v5.deposits,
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
            ApiReq::TxById(id) => match self.store.tx_loc(&id) {
                Some((h, i)) => {
                    let Some(b) = self.chain.blocks.get(h as usize) else {
                        return err(404, "block not readable");
                    };
                    let b = &b;
                    // the index is derived data: check it points at this very transaction
                    let Some(t) = b.txs.get(i as usize).filter(|t| t.id() == id) else {
                        self.log(format!(
                            "index of tx {} points at block {h} position {i}, which holds another \
                             transaction: run `qchain db verify`",
                            short(&id)
                        ));
                        return err(
                            500,
                            "transaction index is inconsistent; the operator was told",
                        );
                    };
                    let mut v = tx_row(b, t);
                    v["index"] = serde_json::json!(i);
                    v["block_hash"] = serde_json::json!(hex::encode(b.header.hash()));
                    v["confirmations"] = serde_json::json!(self.chain.height() - h + 1);
                    v["bytes"] =
                        serde_json::json!(crate::codec::to_vec(t).map(|x| x.len()).unwrap_or(0));
                    v["carries_pubkey"] = serde_json::json!(t.pk.is_some());
                    if let Some((rh, r)) = self.store.receipt(&id) {
                        v["receipt"] = crate::api::receipt_json(&r, rh);
                        let sent = self.store.sent(crate::store::BY_TX, &id, usize::MAX);
                        let row = |x: &(u64, u32, Address, Address, u64)| serde_json::json!({"from": hex::encode(x.2), "to": hex::encode(x.3), "amount": x.4});
                        // in the order they were made; null if this node was not looking then
                        v["receipt"]["sent"] = (h >= self.store.sent_from())
                            .then(|| sent.iter().rev().map(row).collect::<Vec<_>>())
                            .into();
                    }
                    ok_json(v)
                }
                None if self.mempool.contains(&id) => {
                    let mut v = tx_json(self.mempool.get(&id).expect("just seen"));
                    v["pending"] = serde_json::json!(true);
                    ok_json(v)
                }
                None if !self.store.role.indexes() => err(
                    404,
                    "transaction lookup is not enabled on this node (--role validator); ask an RPC node",
                ),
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
                    Some(x) if self.store.tx_loc(&x).is_some() || self.mempool.contains(&x) => {
                        hit("tx", q)
                    }
                    Some(x) if self.store.height_of(&x).is_some() => {
                        hit("block", self.store.height_of(&x).unwrap_or(0).to_string())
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
                for b in self.chain.blocks.recent().take(window) {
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
                            "pending_commission": v.pending_commission.map(|(b, at)| with_wait(s.rules(), serde_json::json!({"bps": b}), "from", at)),
                            "power_pct": if active.contains(a) && total > 0 { v.stake as f64 * 100.0 / total as f64 } else { 0.0 },
                            "missed": v.missed,
                            "status": v.status(s.rules()),
                            "proposed_recent": recent.get(a).copied().unwrap_or(0),
                        })
                    })
                    .collect();
                let ub: Vec<_> = s
                    .unbonding
                    .iter()
                    .take(API_LIST_MAX)
                    .map(|u| {
                        with_wait(
                            s.rules(),
                            serde_json::json!({"owner": hex::encode(u.owner), "amount": u.amount}),
                            "release",
                            u.release,
                        )
                    })
                    .collect();
                let dl: Vec<_> = s
                    .delegations
                    .iter()
                    .map(|((v, d), amt)| serde_json::json!({"validator": hex::encode(v), "delegator": hex::encode(d), "amount": amt}))
                    .collect();
                ok_json(
                    serde_json::json!({"height": self.chain.height(), "total_stake": total, "validators": list, "unbonding": ub, "unbonding_entries": s.unbonding.len(), "delegations": dl, "recent_window": window.min(self.chain.blocks.len().saturating_sub(1))}),
                )
            }
            ApiReq::AccountTxs(a) => {
                if !self.store.role.indexes() {
                    return err(
                        404,
                        "account history is not enabled on this node (--role validator); ask an RPC node",
                    );
                }
                let out: Vec<_> = self
                    .store
                    .addr_txs(&a, API_LIST_MAX)
                    .into_iter()
                    .filter_map(|(h, i)| {
                        let b = self.chain.blocks.get(h as usize)?;
                        Some(tx_row(&b, b.txs.get(i as usize)?))
                    })
                    .collect();
                ok_json(serde_json::json!(out))
            }
            ApiReq::Sent(a) => {
                if !self.store.role.indexes() {
                    return err(
                        404,
                        "account history is not enabled on this node (--role validator); ask an RPC node",
                    );
                }
                let rows = self
                    .store
                    .sent(crate::store::BY_HOLDER, &a, TOKEN_MOVES_MAX);
                let rows: Vec<_> = (rows.into_iter())
                    .filter_map(|(h, i, from, to, amount)| {
                        let b = self.chain.blocks.get(h as usize)?;
                        Some(serde_json::json!({
                            "tx": hex::encode(b.txs.get(i as usize)?.id()), "height": h, "time": b.header.time,
                            "from": hex::encode(from), "to": hex::encode(to), "amount": amount,
                        }))
                    })
                    .collect();
                ok_json(serde_json::json!({"from_block": self.store.sent_from(), "payments": rows}))
            }
            ApiReq::RecentTxs { limit } => {
                let out: Vec<_> = self
                    .store
                    .recent_txs(limit.clamp(1, API_LIST_MAX))
                    .into_iter()
                    .filter_map(|(h, i)| {
                        let b = self.chain.blocks.get(h as usize)?;
                        Some(tx_row(&b, b.txs.get(i as usize)?))
                    })
                    .collect();
                ok_json(serde_json::json!(out))
            }
            ApiReq::Account(a) => {
                let price = self.price_now();
                let s = &self.chain.state;
                let acct = s.acct(&a);
                let v = s.validators.get(&a);
                ok_json(serde_json::json!({
                    "address": hex::encode(a),
                    "balance": acct.balance,
                    "nonce": acct.nonce,
                    "stake": v.map(|v| v.stake).unwrap_or(0),
                    "validator_status": v.map(|v| v.status(s.rules())),
                    "has_pubkey": acct.pk.is_some(),
                    "pending": self.mempool.count(&a),
                    "price": price,
                    "delegations": s.delegations.iter().filter(|((_, d), _)| *d == a).map(|((v, _), amt)| serde_json::json!({"validator": hex::encode(v), "amount": amt, "unclaimed_rewards": s.pending_reward(v, &a)})).collect::<Vec<_>>(),
                    "protocol": s.protocol,
                    "unbonding": s.unbonding.iter().filter(|u| u.owner == a).take(API_LIST_MAX).map(|u| with_wait(s.rules(), serde_json::json!({"amount": u.amount}), "release", u.release)).collect::<Vec<_>>(),
                    "height": self.chain.height(),
                }))
            }
            ApiReq::PublicKey(a) => match self.chain.state.acct(&a).pk {
                Some(pk) => ok_json(serde_json::json!({
                    "address": hex::encode(a),
                    "scheme": "ML-DSA-65",
                    "public_key": hex::encode(pk),
                })),
                None => err(
                    404,
                    "the chain does not know a public key for this address (it comes with the first transaction sent; contracts have none)",
                ),
            },
            ApiReq::Receipt(id) => match self.store.receipt(&id) {
                Some((h, r)) => ok_json(crate::api::receipt_json(&r, h)),
                None if self.mempool.contains(&id) => err(404, "transaction is still pending"),
                None if !self.store.role.indexes() => err(
                    404,
                    "receipts are not kept on this node (--role validator); ask an RPC node",
                ),
                None => err(
                    404,
                    "no receipt for that transaction (not a contract transaction)",
                ),
            },
            ApiReq::Contract(a) => {
                let s = &self.chain.state;
                let Some(info) = s.v3.contracts.get(&a) else {
                    return err(404, "no contract at this address");
                };
                // on disk (--low-memory) entries are stored by hash and cannot be listed by contract
                let listed = !s.v3.storage.is_on_disk();
                let st = (listed.then(|| s.v3.storage.get(&a)).flatten()).unwrap_or_default();
                let r = s.rules();
                let code = s.v3.code.get(&info.code_hash);
                let about = code.as_ref().and_then(|c| crate::about::of(c));
                let code = code.map(|c| c.len()).unwrap_or(0);
                ok_json(serde_json::json!({
                    "address": hex::encode(a),
                    "code_hash": hex::encode(info.code_hash),
                    "code_bytes": code,
                    "deployer": hex::encode(info.deployer),
                    "deployed_at": info.height,
                    "admin": info.admin.map(hex::encode),
                    "upgraded_at": (info.upgraded_at > 0).then_some(info.upgraded_at),
                    "balance": s.acct(&a).balance,
                    "about": about.map(|a| a.json()),
                    "known": crate::about::known(&info.code_hash).map(|(name, version)| serde_json::json!({"name": name, "version": version})),
                    "storage_listed": listed,
                    "storage_entries": listed.then(|| st.len()),
                    "storage_bytes": listed.then(|| st.iter().map(|(k, v)| k.len() + crate::vm::kept(r, v).1.len()).sum::<usize>()),
                    "deposit": listed.then(|| st.iter().map(|(k, v)| crate::vm::deposit(r, k.len(), crate::vm::kept(r, v).1.len())).sum::<u64>()),
                    "storage": st.iter().take(API_LIST_MAX).map(|(k, v)| {
                        let (payer, value) = crate::vm::kept(r, v);
                        serde_json::json!({
                            "key": hex::encode(k),
                            "key_text": crate::api::printable(k),
                            "value": hex::encode(value),
                            "deposit_of": payer.map(hex::encode),
                        })
                    }).collect::<Vec<_>>(),
                    "height": self.chain.height(),
                }))
            }
            // answered by the view workers (see handle); kept for completeness
            ApiReq::View { .. }
            | ApiReq::Token { .. }
            | ApiReq::Tokens(_)
            | ApiReq::TokenMoves { .. } => err(503, "answered by the view workers"),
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
                let price = self.price_now();
                let r = self.chain.state.rules();
                let amount = FAUCET_AMOUNT * r.coin;
                let each = amount + crate::pool::fee_at(price, r.relay_fee);
                let pending = self.mempool.count(&fa) as u64 * each;
                if self.chain.state.acct(&fa).balance < each + pending {
                    return err(503, "faucet is empty");
                }
                // forget entries whose cooldown has passed, so the map stays bounded by recent use
                self.faucet_given
                    .retain(|_, last| h < *last + FAUCET_COOLDOWN_BLOCKS);
                self.faucet_given.insert(akey.clone(), h);
                self.faucet_given.insert(ip, h);
                let tx = self.submit_signed(true, TxKind::Transfer { to, amount });
                self.log(format!("faucet: {FAUCET_AMOUNT} -> {}", short(&to)));
                ok_json(
                    serde_json::json!({"ok": true, "amount": amount, "to": akey, "tx": hex::encode(tx.id())}),
                )
            }
        }
    }
}

/// Default memory budget for blocks kept in RAM (`--block-cache-mb`); older blocks are read back
/// from the block log (blocklog.rs, store.rs). 64 MiB holds about 5,000 idle blocks or about 50 full ones.
pub const BLOCK_CACHE_MB: usize = 64;
/// A state snapshot every this many blocks lets a restart skip re-executing the chain before it.
pub const SNAPSHOT_EVERY: u64 = 1000;
/// 2: the snapshot carries the parent state (v1, never released, carried an unchecked validator set).
const SNAPSHOT_VERSION: u32 = 2;
/// Unreadable bytes after the last good record of a v0.20 blocks.bin that `db migrate` accepts:
/// one torn write leaves at most one partial record (a block is at most a few MiB). More means
/// damage inside the file, and the node refuses to start without `--repair-store`.
pub(crate) const MAX_TORN_TAIL: u64 = 16 << 20;
/// Largest v0.20 blocks.bin record read back (a damaged length must not allocate gigabytes).
const MAX_RECORD: usize = 64 << 20;

/// The node's own copy of the state after block `height` (`snapshot.bin`), and of the state after
/// block `height - 1` (`parent`). Nothing in it is trusted: a restart uses it only if both states'
/// roots equal the state roots in the headers of those two blocks as stored in the block log /
/// `tip.bin` (`load_snapshot`). The parent state is what proves the validator set that certified
/// block `height` (`Chain::prev_active`), which execution of the next block depends on; it is
/// computed from the verified parent state, never stored. Every later block is re-executed.
#[derive(serde::Serialize, serde::Deserialize)]
struct StateSnapshot {
    version: u32,
    chain_id: u32,
    /// hash of the genesis block (the chain the snapshot belongs to)
    genesis: Hash,
    height: u64,
    hash: Hash,
    parent: State,
    state: State,
}

/// Read one length-prefixed record (u32 big-endian length, then the bytes).
pub(crate) fn read_record(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_RECORD {
        return None;
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// One pass over a v0.20 blocks.bin (for `db migrate`): (start, end) of each good record, heights 1, 2, … in order, stopping
/// at the first damaged one. Blocks are decoded to check them but not kept: the file can be large.
pub(crate) fn scan_blocks(path: &Path) -> (Vec<(u64, u64)>, bool) {
    let Ok(f) = File::open(path) else {
        return (vec![], false);
    };
    let mut r = std::io::BufReader::new(f);
    let (mut out, mut at) = (vec![], 0u64);
    let mut damaged = false;
    loop {
        let mut len = [0u8; 4];
        if r.read_exact(&mut len).is_err() {
            break; // end of file, or a torn length field
        }
        let n = u32::from_be_bytes(len) as usize;
        let mut buf = vec![0u8; n.min(MAX_RECORD)];
        if n > MAX_RECORD || r.read_exact(&mut buf).is_err() {
            break; // a record cut short by a crash (or garbage after the last record)
        }
        match de::<Block>(&buf) {
            Some(b) if b.header.height == out.len() as u64 + 1 => {}
            // a complete record that is not the next block: unless it and all that follows are
            // zero bytes (a file extended by a crash before its data reached the disk), this is
            // damage inside the file, not a torn write
            _ => {
                let mut rest = vec![];
                let _ = r.read_to_end(&mut rest);
                damaged = !(len == [0; 4] && buf.iter().chain(&rest).all(|&x| x == 0));
                break;
            }
        }
        out.push((at, at + 4 + n as u64));
        at += 4 + n as u64;
    }
    (out, damaged)
}

/// One length-prefixed record in a single write (a crash cannot leave the length without its bytes
/// in a separate write; a torn record is still possible and is cut off at the next start).
pub(crate) fn append_record(f: &mut File, bytes: &[u8]) -> std::io::Result<()> {
    let mut rec = Vec::with_capacity(4 + bytes.len());
    rec.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    rec.extend_from_slice(bytes);
    f.write_all(&rec)
}

/// `<node dir>/quarantine/`: what a start cut off or would not use is moved or copied here, never
/// just deleted (finalized blocks are never discarded silently; an operator can inspect them).
fn quarantine_path(data: &Path, name: &str) -> PathBuf {
    let dir = data.join("quarantine");
    if let Err(e) = fs::create_dir_all(&dir) {
        storage_fatal("quarantine/", e);
    }
    dir.join(format!("{}-{name}", now_ms()))
}

/// Copy bytes `from..` of `path` into the quarantine (streamed: the tail may be large), synced.
pub(crate) fn set_aside_tail(data: &Path, path: &Path, from: u64, name: &str) {
    let to = quarantine_path(data, name);
    let res = (|| -> std::io::Result<u64> {
        let mut src = File::open(path)?;
        std::io::Seek::seek(&mut src, std::io::SeekFrom::Start(from))?;
        let mut dst = File::create(&to)?;
        let n = std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        sync_dir(to.parent().unwrap())?;
        Ok(n)
    })();
    match res {
        Ok(n) => println!("set aside {n} bytes cut from {name} in {}", to.display()),
        Err(e) => {
            // the part that was written is a copy, and what it is of is still in place; left there, every
            // start on a full disk would take the space that was freed for it
            let _ = fs::remove_file(&to);
            storage_fatal("copying to quarantine/ (nothing was cut)", e)
        }
    }
}

/// Move `data/name` into the quarantine, if it exists.
pub(crate) fn set_aside_file(data: &Path, name: &str) {
    let from = data.join(name);
    if !from.exists() {
        return;
    }
    let to = quarantine_path(data, name);
    if let Err(e) = fs::rename(&from, &to).and_then(|_| sync_dir(&data.join("quarantine"))) {
        storage_fatal("moving to quarantine/", e);
    }
    println!("set aside {name} in {}", to.display());
}

/// Re-execute stored blocks `start..=on_log` (from the block log), then `tipb`, on `chain`, and
/// record them in the database in batches (committed height, and the indexes the role keeps).
/// Returns the first height that did not apply and why; `None` when every stored block from `start`
/// on applied. `before` becomes the state before the last block that applied.
fn replay_stored(
    chain: &mut Chain,
    store: &crate::store::Store,
    on_log: u64,
    tipb: &Option<Block>,
    start: u64,
    stored: u64,
    before: &mut Option<State>,
) -> Option<(u64, String)> {
    const BATCH: u64 = 256;
    let mut done: Vec<(Block, crate::chain::Ran)> = vec![];
    let flush = |done: &mut Vec<(Block, crate::chain::Ran)>| {
        let items: Vec<crate::store::Item> = done
            .iter()
            .map(|(b, r)| crate::store::Item {
                stored: None,
                block: b,
                receipts: &r.0,
                sent: &r.1,
            })
            .collect();
        if let Err(e) = store.commit(&items) {
            storage_fatal("state.redb", e);
        }
        done.clear();
    };
    let mut h = start;
    let mut pending: VecDeque<Block> = VecDeque::new();
    let mut tip_queued = false;
    let mut read_err: Option<(u64, String)> = None;
    loop {
        // keep two blocks ahead: the next block's last_commit is this block's certificate
        while pending.len() < 2 && read_err.is_none() {
            if h <= on_log {
                let end = (h + BATCH).min(on_log + 1);
                match store.read_blocks(h, end) {
                    Ok(v) => {
                        pending.extend(v);
                        h = end;
                    }
                    Err(_) => {
                        // find the first unreadable block; the ones before it still apply
                        while h < end {
                            match store.read_block(h) {
                                Ok(b) => pending.push_back(b),
                                Err(e) => {
                                    read_err = Some((h, format!("{e}")));
                                    break;
                                }
                            }
                            h += 1;
                        }
                    }
                }
            } else if !tip_queued {
                tip_queued = true;
                if let Some(t) = tipb
                    && t.header.height >= start
                {
                    pending.push_back(t.clone());
                }
            } else {
                break;
            }
        }
        let Some(mut b) = pending.pop_front() else {
            if let Some(e) = read_err {
                flush(&mut done);
                return Some(e);
            }
            break;
        };
        if b.votes.is_empty()
            && let Some(n) = pending.front()
        {
            b.votes = n.last_commit.clone();
        }
        let bh = b.header.height;
        if b.votes.is_empty()
            && pending.is_empty()
            && let Some((eh, e)) = &read_err
        {
            // its certificate is in the unreadable block: it cannot be applied either
            flush(&mut done);
            return Some((
                bh,
                format!("its certificate is in block {eh}, which cannot be read: {e}"),
            ));
        }
        let old = chain.state.clone();
        if let Err(e) = chain.commit(b.clone()) {
            flush(&mut done);
            return Some((bh, format!("{e:?}")));
        }
        *before = Some(old);
        // keeps blocks in memory within the cache budget (they are all in the log already)
        chain.blocks.note_written(bh as usize);
        done.push((b, chain.state.v3.ran()));
        if done.len() as u64 >= BATCH {
            flush(&mut done);
        }
        if bh >= stored {
            break;
        }
    }
    flush(&mut done);
    (chain.height() < stored).then(|| {
        (
            chain.height() + 1,
            "the record could not be read back".to_string(),
        )
    })
}

/// Open the node's store and bring `chain` (fresh from genesis, checkpoints loaded) to the stored
/// tip: from a verified state snapshot if there is one, re-executing every stored block after it.
/// Exits with a message when the directory needs the operator (legacy layout, damage, another
/// process). See docs/STORAGE.md.
fn restore(
    data: &Path,
    g: &Genesis,
    protocol: u32,
    mut chain: Chain,
    o: &NodeOpts,
) -> (
    Chain,
    Arc<crate::store::Store>,
    Option<crate::mirror::Mirror>,
) {
    let genesis_block = chain.tip().clone();
    let store = match crate::store::Store::open(
        data,
        g.chain_id,
        genesis_block.header.hash(),
        o.role,
        true,
    ) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("refusing to start: {e}");
            std::process::exit(3);
        }
    };
    let state_file = std::cell::RefCell::new(open_state_file(data, protocol, o));
    let on = store.on_disk();
    let refuse = |what: String| -> ! {
        eprintln!(
            "refusing to start: {what}. Cutting it could discard finalized blocks: this means disk \
             damage or a software bug, not a crash. Copy the node directory for inspection, then \
             run `qchain db verify` or start with --repair-store to set the damaged part aside in \
             quarantine/ and re-sync those blocks from peers."
        );
        std::process::exit(3);
    };
    // the newest referenced record must read back (each read checks its CRC); older damage is found
    // when a block is read (replay, sync, explorer) and by `qchain db verify`
    let mut damaged_from: Option<u64> = None;
    if on > 0
        && let Err(e) = store.read_block(on)
    {
        if !o.repair_store {
            refuse(format!("stored block {on} cannot be read ({e})"));
        }
        damaged_from = Some(on);
    }
    // records after the last referenced one (a crash between append and database commit)
    let (tail, tail_state, _) = if damaged_from.is_none() {
        store.scan_tail()
    } else {
        (vec![], crate::store::Tail::Clean, (0, 0))
    };
    if tail_state == crate::store::Tail::Damaged && !o.repair_store {
        refuse(format!(
            "the block log has a damaged record after block {}",
            on + tail.len() as u64
        ));
    }
    let mut recs_n = damaged_from.map_or(on + tail.len() as u64, |h| h - 1);
    let tip_raw = fs::read(data.join("tip.bin")).ok();
    let mut tipb: Option<Block> = tip_raw.as_ref().and_then(|x| de::<Block>(x));
    if let Some(t) = &tipb {
        // records the tip already covers (crash between the two writes) are not used
        recs_n = recs_n.min(t.header.height.saturating_sub(1));
        let links = recs_n == 0
            || (if recs_n <= on {
                store.loc(recs_n).map(|l| l.hash)
            } else {
                tail.get((recs_n - on - 1) as usize).map(|(_, l)| l.hash)
            }) == Some(t.header.prev);
        if t.header.height != recs_n + 1 || !links {
            tipb = None; // gap or another fork: cannot trust it
        }
    }
    if tipb.is_none() {
        recs_n = recs_n.saturating_sub(1); // last stored block has no certificate without a tip
    }
    // the log is cut back to what will be used; what is cut is copied to quarantine/ first
    let cut_to = |store: &crate::store::Store, h: u64| {
        let at = if h == 0 {
            (store.segments().first().copied().unwrap_or(0), 0)
        } else {
            match store.loc(h) {
                Some(l) => (l.seg, l.end()),
                None => {
                    let l = tail[(h - on - 1) as usize].1;
                    (l.seg, l.end())
                }
            }
        };
        if store.bytes_after(at) > 0 {
            println!("[{}] cutting the block log back to block {h}", o.key);
            let mut keep = |p: &Path, from: u64| set_aside_tail(data, p, from, "block-log");
            if let Err(e) = store.cut(at, h, &mut keep) {
                storage_fatal("block log", e);
            }
        }
    };
    cut_to(&store, recs_n);
    // adopt verified tail records into the database before anything reads them by height
    let adopt: Vec<(u64, crate::store::Loc)> = tail
        .iter()
        .filter(|(b, _)| b.header.height <= recs_n)
        .map(|(b, l)| (b.header.height, *l))
        .collect();
    if let Err(e) = store.add_locs(&adopt) {
        storage_fatal("state.redb", e);
    }
    let stored = recs_n + u64::from(tipb.is_some());
    let block_at = |h: u64| -> Option<Block> {
        if h == 0 {
            return Some(genesis_block.clone());
        }
        match &tipb {
            Some(t) if t.header.height == h => Some(t.clone()),
            _ if h <= recs_n => store.read_block(h).ok(),
            _ => None,
        }
    };
    let index_height = store.index_height();
    if store.role.indexes() && store.token_height() != index_height {
        let t = Instant::now();
        match store.fill_tokens(&block_at) {
            Ok(n) => println!(
                "[{}] token index made from the stored receipts of {index_height} blocks: {n} movements, {:.1} s",
                o.key,
                t.elapsed().as_secs_f64()
            ),
            Err(e) => storage_fatal("state.redb", e),
        }
    }
    if store.role.indexes() {
        match store.begin_sent() {
            Ok(Some(h)) if h > 1 => println!(
                "[{}] coins that contracts pay are listed from block {h} on; `qchain db rebuild` makes the list complete",
                o.key
            ),
            Ok(_) => {}
            Err(e) => storage_fatal("state.redb", e),
        }
    }
    let usable = stored.saturating_sub(u64::from(tipb.is_none()));
    // the state on disk (--state-db), if it is of block `least` or later
    let from_disk = |least: u64| -> Option<crate::mirror::Loaded> {
        if o.verify_all {
            return None;
        }
        let file = state_file.borrow().clone()?;
        let start_again = |why: String| {
            println!(
                "[{}] state on disk not used to start: {why}. It is set aside and written again from the \
                 blocks",
                o.key
            );
            state_file.replace(None);
            set_aside_file(data, crate::statefile::FILE);
            set_aside_file(data, crate::mirror::KEY_FILE);
            state_file.replace(open_state_file(data, protocol, o));
        };
        let height = match file.meta() {
            Ok(m) => m?.height,
            Err(e) => {
                file.give_up();
                drop(file);
                start_again(e.to_string());
                return None;
            }
        };
        if height < least {
            return None;
        }
        let t = Instant::now();
        if store.role.indexes() && height > index_height {
            println!(
                "[{}] state on disk not used to start: the indexes end at block {index_height}",
                o.key
            );
            return None;
        }
        let l = if o.low_memory {
            crate::mirror::load_small(&file)
        } else {
            crate::mirror::load(&file)
        };
        let l = match l {
            Err(e) => {
                file.give_up();
                drop(file);
                start_again(e.to_string());
                return None;
            }
            Ok(None) => Err("none".into()),
            Ok(Some(l)) => check_loaded(&l, block_at, usable, &chain.checkpoints).map(|()| l),
        };
        match l {
            Ok(l) => {
                println!(
                    "[{}] state on disk at block {} matches the stored blocks (loaded and checked in \
                     {:.1} s); re-executing the {} blocks after it",
                    o.key,
                    l.height,
                    t.elapsed().as_secs_f64(),
                    stored - l.height
                );
                Some(l)
            }
            Err(why) => {
                // set aside, not emptied: `Mirror::open`, which compares roots only, could keep it, and what does not fit its own root may be
                // broken in ways that emptying it would run into
                file.give_up();
                drop(file);
                start_again(why);
                None
            }
        }
    };
    // normally it is of one of the newest blocks (they are written together, a few at a time): then the
    // snapshot is not needed
    let mut loaded = from_disk(stored.saturating_sub(crate::mirror::MAX_LAG + 1).max(1));
    let snap = if o.verify_all || loaded.is_some() || !data.join("snapshot.bin").exists() {
        None
    } else {
        let s = fs::read(data.join("snapshot.bin"))
            .ok()
            .and_then(|b| de::<StateSnapshot>(&b));
        let checked = match &s {
            None => Err("it cannot be decoded".to_string()),
            Some(s) => check_snapshot(
                s,
                g.chain_id,
                protocol,
                block_at,
                usable,
                &chain.checkpoints,
            ),
        };
        match (checked, s) {
            (Ok(()), Some(s)) if store.role.indexes() && s.height > index_height => {
                println!(
                    "[{}] the indexes end at block {index_height}, the snapshot is at {}: re-executing \
                     from genesis to build them",
                    o.key, s.height
                );
                None
            }
            (Ok(()), s) => s,
            (Err(why), _) => {
                println!("[{}] state snapshot not used: {why}", o.key);
                set_aside_file(data, "snapshot.bin");
                None
            }
        }
    };
    if loaded.is_none() {
        loaded = from_disk(snap.as_ref().map_or(0, |s| s.height) + 1);
    }
    let cache = o.block_cache_mb << 20;
    let checkpoints = chain.checkpoints.clone();
    let reader: Arc<dyn crate::blocklog::BlockReader> = store.clone();
    let fresh = || {
        let mut c = Chain::from_genesis_protocol(g, protocol);
        c.checkpoints = checkpoints.clone();
        c.blocks.attach_disk(reader.clone(), recs_n as usize, cache);
        c
    };
    let mut start = 1u64;
    // height, the state after that block, the validators that certified it (from the state before it)
    let base = match (&loaded, snap) {
        (Some(l), _) => Some((l.height, l.state.clone(), l.parent_active.clone())),
        (None, Some(s)) => {
            println!(
                "[{}] state snapshot at height {} matches the stored blocks; re-executing the {} blocks after it",
                o.key,
                s.height,
                stored - s.height
            );
            Some((s.height, s.state, s.parent.active_set()))
        }
        (None, None) => None,
    };
    let used_base = base.is_some();
    if let Some((height, state, prev_active)) = base {
        let mut b = block_at(height).expect("checked by check_snapshot or check_loaded");
        if b.votes.is_empty() {
            b.votes = block_at(height + 1)
                .map(|n| n.last_commit)
                .unwrap_or_default();
        }
        chain.prev_active = prev_active;
        chain.state = state;
        chain
            .blocks
            .attach_disk(reader.clone(), recs_n as usize, cache);
        chain.blocks.push(b);
        start = height + 1;
    } else {
        chain
            .blocks
            .attach_disk(reader.clone(), recs_n as usize, cache);
    }
    let t0 = Instant::now();
    let mut before = None;
    let mut failed = replay_stored(
        &mut chain,
        &store,
        recs_n,
        &tipb,
        start,
        stored,
        &mut before,
    );
    if used_base && let Some((h, why)) = &failed {
        // the stored blocks are the record, not the snapshot: never cut blocks because of it
        println!(
            "[{}] stored block {h} did not apply on top of the {} ({why}); setting it aside and \
             re-executing from genesis",
            o.key,
            if loaded.is_some() {
                "state on disk"
            } else {
                "state snapshot"
            }
        );
        if loaded.take().is_some() {
            if let Some(Err(e)) = state_file.borrow().as_ref().map(|f| f.reset()) {
                storage_fatal(crate::statefile::FILE, e);
            }
        } else {
            set_aside_file(data, "snapshot.bin");
        }
        chain = fresh();
        start = 1;
        failed = replay_stored(&mut chain, &store, recs_n, &tipb, 1, stored, &mut before);
    }
    if chain.height() >= start {
        println!(
            "[{}] replayed {} blocks in {:?}",
            o.key,
            chain.height() + 1 - start,
            t0.elapsed()
        );
    }
    if let Some((h, why)) = failed {
        // only the tip may fail without the operator's say (its certificate can be lost in a crash)
        if h != stored && !o.repair_store {
            refuse(format!(
                "stored block {h} failed verification ({why}); the {} stored blocks from it on would be cut",
                stored - h + 1
            ));
        }
        println!("[{}] stored block {h} not used ({why})", o.key);
    }
    let h = chain.height();
    if damaged_from.is_some() || h.saturating_sub(1) < recs_n {
        cut_to(&store, h.saturating_sub(1));
        chain.blocks.truncate_disk(h.saturating_sub(1) as usize);
    }
    if h >= 1 {
        let new_tip = crate::codec::to_vec(chain.tip()).unwrap();
        if let Some(old) = &tip_raw
            && *old != new_tip
        {
            set_aside_file(data, "tip.bin");
        }
        if let Err(e) = write_tip(data, chain.tip()) {
            storage_fatal("tip.bin", e);
        }
    }
    match store.set_committed(h) {
        Err(e) => storage_fatal("state.redb", e),
        Ok(true) => {
            // blocks that were indexed were cut: the indexes were dropped; build them again now by
            // re-executing from genesis (the directory is consistent at this point)
            println!(
                "[{}] indexes covered blocks that were cut: rebuilding them from genesis",
                o.key
            );
            drop(chain);
            drop(reader);
            drop(store);
            drop(state_file);
            let mut c = Chain::from_genesis_protocol(g, protocol);
            c.checkpoints = checkpoints;
            return restore(data, g, protocol, c, o);
        }
        Ok(false) => {}
    }
    let mirror = open_mirror(
        o,
        state_file.borrow().as_ref(),
        loaded.as_ref(),
        before.as_ref(),
        &chain,
    );
    if o.low_memory {
        let r = match &mirror {
            Some(m) => m.put_on_disk(&mut chain.state),
            None => Err(crate::statedb::StateErr::Io("it is not available".into())),
        };
        if let Err(e) = r {
            crate::treebase::stop(data, &e);
        }
    }
    (chain, store, mirror)
}

/// The state on disk, if this node keeps one. It holds nothing that is not in the blocks: a broken file is
/// set aside and started again.
fn open_state_file(
    data: &Path,
    protocol: u32,
    o: &NodeOpts,
) -> Option<Arc<crate::statefile::StateFile>> {
    use crate::statefile::{FILE, StateFile};
    if !o.state_db {
        return None;
    }
    if protocol < 3 {
        println!(
            "[{}] --state-db ignored: this chain is protocol {protocol}, state on disk needs protocol 3",
            o.key
        );
        return None;
    }
    let marked = data.join(crate::treebase::DAMAGED);
    if let Ok(why) = fs::read_to_string(&marked) {
        println!(
            "[{}] state on disk not used to start: found damaged while the node ran ({why}). It is \
             written again from the blocks",
            o.key
        );
        set_aside_file(data, FILE);
        set_aside_file(data, crate::mirror::KEY_FILE);
        if let Err(e) = fs::remove_file(&marked) {
            storage_fatal(crate::treebase::DAMAGED, e);
        }
    }
    let mut r = StateFile::open(data);
    if let Err(e @ crate::statedb::StateErr::Damaged(_)) = &r {
        println!(
            "[{}] state on disk not used to start: {e}. It is written again from the blocks",
            o.key
        );
        set_aside_file(data, FILE);
        r = StateFile::open(data);
    }
    match r {
        Ok(f) => Some(Arc::new(f)),
        Err(e) => storage_fatal(FILE, e),
    }
}

/// Bring the state on disk to the chain's tip (`--state-db`). `loaded`: the stored state the chain was
/// started from, if it was; `before`: the state before the tip, if known.
fn open_mirror(
    o: &NodeOpts,
    file: Option<&Arc<crate::statefile::StateFile>>,
    loaded: Option<&crate::mirror::Loaded>,
    before: Option<&State>,
    chain: &Chain,
) -> Option<crate::mirror::Mirror> {
    use crate::mirror::Mirror;
    let file = file?;
    let (s, h) = (&chain.state, chain.height());
    let r = match loaded.map(|l| Mirror::resume(file, l, before, s, h)) {
        Some(Ok(m)) => Ok(m),
        Some(Err(e)) if s.accounts.base().is_some() => crate::treebase::stop(file.dir(), &e),
        Some(Err(e)) => {
            println!("[{}] state-db: {e}; writing all of it again", o.key);
            Mirror::open(file, before, s, h)
        }
        None => Mirror::open(file, before, s, h),
    };
    match r {
        Ok((m, what)) => {
            println!("[{}] state-db at block {}: {what}", o.key, m.height);
            Some(m)
        }
        Err(e) => {
            eprintln!(
                "[{}] ERROR: STATE-DB OFF: {e}. The node runs with the state in memory. Please report \
                 this",
                o.key
            );
            None
        }
    }
}

/// Whether a state loaded from disk is this chain's: the same checks as `check_snapshot`. Its records
/// were checked when it was read, and its root computed from what was read; here that root must be the
/// one in the header of the stored, certified block it is of, the root before it the one in the header
/// that block links to, and trusted checkpoints must match.
fn check_loaded(
    l: &crate::mirror::Loaded,
    block_at: impl Fn(u64) -> Option<Block>,
    usable_up_to: u64,
    checkpoints: &BTreeMap<u64, Hash>,
) -> Result<(), String> {
    let h = l.height;
    if h == 0 || h > usable_up_to {
        return Err(format!(
            "it is of block {h}, not a stored, certified block (stored up to {usable_up_to})"
        ));
    }
    let b = block_at(h).ok_or("its block cannot be read")?;
    let p = block_at(h - 1).ok_or("the block before it cannot be read")?;
    if b.header.prev != p.header.hash() {
        return Err(format!("stored blocks {} and {h} do not link", h - 1));
    }
    if b.header.state_root != l.root {
        return Err(format!("it does not match block {h}'s state root"));
    }
    if p.header.state_root != l.parent_root {
        return Err(format!(
            "its record of the state before does not match block {}'s state root",
            h - 1
        ));
    }
    for (c, want) in checkpoints.range(1..=h) {
        if block_at(*c).map(|b| b.header.hash()) != Some(*want) {
            return Err(format!("trusted checkpoint at height {c} does not match"));
        }
    }
    Ok(())
}

/// The snapshot in `data`, if it checks out against this chain's stored blocks; otherwise why not.
/// `block_at(h)` reads stored block `h` (0 = genesis). Checks, all required:
/// - format version, chain id and genesis block hash are this chain's;
/// - `1 <= height <= usable_up_to` (a stored, certified block the node can resume from);
/// - stored block `height` has the snapshot's hash, and its header's state root is the root of
///   `state`; stored block `height - 1` is the one block `height` links to (`prev`), and its
///   header's state root is the root of `parent`;
/// - both states are of this chain's protocol;
/// - every trusted checkpoint at or below `height` matches the stored block it names.
fn check_snapshot(
    s: &StateSnapshot,
    chain_id: u32,
    protocol: u32,
    block_at: impl Fn(u64) -> Option<Block>,
    usable_up_to: u64,
    checkpoints: &BTreeMap<u64, Hash>,
) -> Result<(), String> {
    if s.version != SNAPSHOT_VERSION {
        return Err(format!(
            "format {} (this node reads {SNAPSHOT_VERSION})",
            s.version
        ));
    }
    if s.chain_id != chain_id || block_at(0).map(|b| b.header.hash()) != Some(s.genesis) {
        return Err("it belongs to another chain".into());
    }
    if s.height == 0 || s.height > usable_up_to {
        return Err(format!(
            "height {} is not a stored, certified block (stored up to {usable_up_to})",
            s.height
        ));
    }
    if s.state.protocol != protocol || s.parent.protocol != protocol {
        return Err("protocol does not match the genesis".into());
    }
    let b = block_at(s.height).ok_or("its block cannot be read")?;
    let p = block_at(s.height - 1).ok_or("the block before it cannot be read")?;
    if b.header.hash() != s.hash {
        return Err(format!("stored block {} has another hash", s.height));
    }
    if b.header.prev != p.header.hash() {
        return Err(format!(
            "stored blocks {} and {} do not link",
            s.height - 1,
            s.height
        ));
    }
    if b.header.state_root != state_root(&s.state) {
        return Err(format!(
            "its state does not match block {}'s state root",
            s.height
        ));
    }
    if p.header.state_root != state_root(&s.parent) {
        return Err(format!(
            "its parent state does not match block {}'s state root",
            s.height - 1
        ));
    }
    for (h, want) in checkpoints.range(1..=s.height) {
        if block_at(*h).map(|b| b.header.hash()) != Some(*want) {
            return Err(format!("trusted checkpoint at height {h} does not match"));
        }
    }
    Ok(())
}

pub struct NodeOpts {
    pub key: String,
    pub listen: String,
    pub external: Option<String>,
    pub seeds: Vec<String>,
    pub http: Option<String>,
    pub faucet: Option<String>,
    /// ignore the state snapshot and re-execute every stored block from genesis
    pub verify_all: bool,
    /// write snapshot.bin every this many blocks (0 = never)
    pub snapshot_every: u64,
    /// most MiB of blocks kept in memory (older ones are read from the block log)
    pub block_cache_mb: usize,
    /// set aside (in quarantine/) stored blocks that fail verification instead of refusing to start
    pub repair_store: bool,
    /// least time between blocks, and the time an idle leader (empty mempool) waits before an
    /// empty block (node policy, not consensus)
    pub block_time_ms: u64,
    pub idle_block_ms: u64,
    /// most pending transactions kept; then the one that pays least goes
    pub mempool: usize,
    /// storage role (None = the one recorded in STORAGE, `rpc` for a new directory)
    pub role: Option<crate::store::Role>,
    /// also keep the state on disk and compare its root at every block (mirror.rs)
    pub state_db: bool,
    /// keep accounts, contract storage and code on disk only (treebase.rs); needs `state_db`
    pub low_memory: bool,
    /// read all stored blocks this often to find damage (scrub.rs), at this many MB per second; none = never
    pub scrub: Option<(Duration, f64)>,
}

pub fn run(dir: &Path, mut o: NodeOpts) {
    let genesis_bytes = read_genesis(dir);
    let (g, protocol) = load_genesis_protocol(dir);
    if o.low_memory && protocol < 3 {
        println!("[{}] --low-memory ignored: it needs protocol 3", o.key);
        o.low_memory = false;
    }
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
    if let Err(e) = fs::create_dir_all(&data) {
        storage_fatal("node directory", e);
    }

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
    let (chain_restored, store, mirror) = restore(&data, &g, protocol, chain, &o);
    if o.low_memory {
        crate::treebase::release_memory(); // the genesis state was built in memory
    }
    let chain = chain_restored;
    let me = key.address();
    let is_val = chain.state.is_active(&me);
    let hold = match crate::backup::Hold::read(&data) {
        Ok(h) => h,
        Err(e) => {
            eprintln!(
                "refusing to start: {e}. It says that this node was restored from a backup and must not sign yet \
                 (docs/STORAGE.md, \"Backup and restore\")"
            );
            std::process::exit(3);
        }
    };
    // written again: whatever keeps older versions off this directory is in place
    if let Some(Err(e)) = hold.map(|h| h.save(&data)) {
        storage_fatal(crate::backup::Hold::FILE, e);
    }
    if hold.is_some() && is_val {
        println!(
            "[{}] restored from a backup: following the chain and signing nothing until a block made after \
             the restore is final",
            o.key
        );
    }
    if o.low_memory && is_val {
        println!(
            "[{}] WARNING: --low-memory on a validator: a block full of contract storage reads can take \
             seconds from disk (docs/STORAGE.md). Use it where nobody hostile can deploy contracts",
            o.key
        );
    }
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
    println!(
        "[{}] caches: blocks {} MiB, database {} MiB (steady-state memory is about both plus \
         network queues)",
        o.key,
        o.block_cache_mb,
        crate::store::Store::db_cache_bytes() >> 20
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
        id: Mutex::new(if hold.is_some() {
            Arc::new(Keypair::generate())
        } else {
            key.clone()
        }),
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

    let listener = TcpListener::bind(&o.listen)
        .unwrap_or_else(|e| port_taken("--listen", &o.listen, e.to_string()));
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
    let space = crate::space::Watch::new(&data);
    let scrub = (o.scrub).map(|(every, mb_s)| {
        crate::scrub::start(o.key.clone(), data.clone(), store.clone(), every, mb_s)
    });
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
        mirror,
        space,
        // a snapshot is the whole state in one piece; the state on disk takes its place
        snapshot_every: if o.low_memory { 0 } else { o.snapshot_every },
        low_memory: o.low_memory,
        block_time: Duration::from_millis(o.block_time_ms),
        idle_block: Duration::from_millis(o.idle_block_ms.max(o.block_time_ms)),
        peers: HashMap::new(),
        kick: RefCell::new(vec![]),
        known_peers: known,
        mempool: Pool::new(o.mempool),
        passed: HashSet::new(),
        some: HashMap::new(),
        price: None,
        eng: Engine::new(None, 0, vec![], [0; 32]).0,
        persisted: None,
        timers: vec![],
        pending_propose: None,
        last_commit: Instant::now(),
        last_gossip: Instant::now(),
        last_here: Instant::now(),
        heard: HashMap::new(),
        unusual: HashSet::new(),
        ahead: (Instant::now(), VecDeque::new()),
        props: HashMap::new(),
        valid_cache: HashMap::new(),
        valid_states: HashMap::new(),
        round_props: BTreeMap::new(),
        proposed: BTreeSet::new(),
        partial: HashMap::new(),
        behind: vec![],
        relay: Relay::new(u64::from_le_bytes(me[..8].try_into().unwrap())),
        holders: HashMap::new(),
        slow: HashMap::new(),
        done: Default::default(),
        announced: Instant::now(),
        gave_up: Instant::now(),
        pace: MAX_PROPOSE_TXS,
        proposed_at: None,
        vstore: BTreeMap::new(),
        reported: HashSet::new(),
        late_votes: chain_tip_votes,
        late_round: chain_tip_round,
        unjail_sent: 0,
        was_active: is_val && hold.is_none(),
        scrub,
        asked_for_bad: (Instant::now(), 0),
        genesis_keys: (g.validators.iter())
            .map(|(pk, _)| crate::crypto::address_of(pk))
            .collect(),
        hold,
        key_elsewhere: None,
        faucet,
        faucet_given: HashMap::new(),
    };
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
        let log = |v: Vec<Block>| {
            let mut it = v.into_iter();
            let mut l = crate::blocklog::BlockLog::new(it.next().unwrap());
            for b in it {
                l.push(b);
            }
            l
        };
        // 600 blocks of ~1 MB (what 300 transfers weigh) after a genesis placeholder
        let chain = log((0..601).map(|h| block(h, 1_000_000)).collect());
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
        let big = log((0..3).map(|h| block(h, 6_500_000)).collect());
        let v = sync_reply(&big, 1).unwrap();
        assert_eq!(v.len(), 2);
        assert!(crate::codec::to_vec(&Msg::Blocks(v)).unwrap().len() <= 16 << 20);
        // light blocks still come SYNC_BATCH + 1 at a time
        let light = log((0..1_000).map(|h| block(h, 100)).collect());
        assert_eq!(sync_reply(&light, 1).unwrap().len(), SYNC_BATCH + 1);
    }

    #[test]
    fn relay_fee_policy() {
        let k = Keypair::generate();
        let to = Keypair::generate().address();
        let r = crate::rules::rules(3);
        let pays_relay_fee = |t: &Tx| pays_relay_fee(t, r);
        let t = |kind: TxKind, fee| Tx::build(&k, kind, fee, 0, 7);
        assert!(!pays_relay_fee(&t(TxKind::Transfer { to, amount: 5 }, 0)));
        assert!(pays_relay_fee(&t(TxKind::Transfer { to, amount: 5 }, 1)));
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

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use crate::chain::{Genesis, Tx, TxKind};
    use crate::crypto::Keypair;
    use crate::demo::{CID, next};

    /// A protocol-`p` chain of 16 blocks with transfers and, at block 10, a delegation (so the
    /// validator set's power changes between blocks 9 and 10). Returns the chain, every stored block
    /// as the node keeps them (votes only on the tip; the others' are in the next block's
    /// last_commit), and the state after every height.
    fn chain(p: u32) -> (Chain, Vec<Block>, Vec<State>) {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let user = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![(user.address(), 1_000_000)],
        };
        let mut c = Chain::from_genesis_protocol(&g, p);
        let mut states = vec![c.state.clone()];
        for h in 1..=16u64 {
            let nonce = c.state.acct(&user.address()).nonce;
            let kind = if h == 10 {
                TxKind::Delegate {
                    validator: vals[1].address(),
                    amount: 50_000,
                }
            } else {
                TxKind::Transfer {
                    to: vals[0].address(),
                    amount: h,
                }
            };
            let tx = Tx::build(&user, kind, 10, nonce, CID);
            let (b, d) = next(&c, &vals, &[tx], &[0, 1, 2, 3]);
            assert!(d.is_empty(), "{d:?}");
            c.commit(b).expect("block commits");
            states.push(c.state.clone());
        }
        let blocks = c.blocks.range(0, c.blocks.len());
        (c, blocks, states)
    }

    fn snap(blocks: &[Block], states: &[State], h: usize) -> StateSnapshot {
        StateSnapshot {
            version: SNAPSHOT_VERSION,
            chain_id: CID,
            genesis: blocks[0].header.hash(),
            height: h as u64,
            hash: blocks[h].header.hash(),
            parent: states[h - 1].clone(),
            state: states[h].clone(),
        }
    }

    /// A genuine snapshot is accepted, gives the validator set that certified its block, and a
    /// chain resumed from it applies every later stored block to the same state roots. Every
    /// forged or mismatched snapshot is refused with a reason.
    #[test]
    fn snapshots_are_checked_against_stored_headers() {
        for p in [1, 2, 3] {
            let (c, blocks, states) = chain(p);
            let at = |h: u64| blocks.get(h as usize).cloned();
            let cp = BTreeMap::new();
            let h = 10;
            let good = snap(&blocks, &states, h);
            check_snapshot(&good, CID, p, at, 16, &cp).unwrap_or_else(|e| panic!("p{p}: {e}"));
            // the validators that certified block 10 are those of state 9, not of state 10
            assert_ne!(
                good.parent.active_set(),
                good.state.active_set(),
                "p{p}: test needs a change"
            );

            // resume from the snapshot exactly as node::run does, then apply blocks 11..=16
            let mut r = Chain::from_genesis_protocol(
                &Genesis {
                    chain_id: CID,
                    validators: vec![],
                    alloc: vec![],
                },
                p,
            );
            r.blocks = crate::blocklog::BlockLog::new(blocks[0].clone());
            for b in &blocks[1..h] {
                r.blocks.push(b.clone());
            }
            let mut b10 = blocks[h].clone();
            b10.votes = blocks[h + 1].last_commit.clone();
            r.blocks.push(b10);
            r.prev_active = good.parent.active_set();
            r.state = good.state.clone();
            for (i, b) in blocks.iter().enumerate().skip(h + 1) {
                let mut b = b.clone();
                if b.votes.is_empty() {
                    b.votes = blocks[i + 1].last_commit.clone();
                }
                r.commit(b)
                    .unwrap_or_else(|e| panic!("p{p}: block {i} after resume: {e:?}"));
                assert_eq!(
                    state_root(&r.state),
                    state_root(&states[i]),
                    "p{p} height {i}"
                );
            }
            assert_eq!(r.tip().header.hash(), c.tip().header.hash());

            let refused = |s: &StateSnapshot, usable: u64, what: &str| {
                let e = check_snapshot(s, CID, p, at, usable, &cp)
                    .err()
                    .unwrap_or_else(|| panic!("p{p}: {what}: ACCEPTED"));
                println!("p{p} {what:<28} -> refused: {e}");
            };
            let mut s = snap(&blocks, &states, h);
            let who = *s.state.accounts.keys().next().unwrap();
            s.state.accounts.get_mut(&who).unwrap().balance += 1;
            refused(&s, 16, "one balance +1");
            let mut s = snap(&blocks, &states, h);
            s.state.accounts.get_mut(&who).unwrap().nonce += 1;
            refused(&s, 16, "one nonce +1");
            let mut s = snap(&blocks, &states, h);
            let v = *s.parent.validators.keys().next().unwrap();
            s.parent.validators.get_mut(&v).unwrap().stake += 1;
            refused(&s, 16, "parent validator stake +1");
            let mut s = snap(&blocks, &states, h);
            s.parent = states[h].clone();
            refused(&s, 16, "parent = the state itself");
            let mut s = snap(&blocks, &states, h);
            s.state = states[h - 1].clone();
            refused(&s, 16, "state of another height");
            let mut s = snap(&blocks, &states, h);
            s.chain_id ^= 1;
            refused(&s, 16, "another chain id");
            let mut s = snap(&blocks, &states, h);
            s.genesis = [9; 32];
            refused(&s, 16, "another genesis");
            let mut s = snap(&blocks, &states, h);
            s.version = 1;
            refused(&s, 16, "old format");
            refused(&snap(&blocks, &states, h), 9, "beyond the stored blocks");
            let mut s = snap(&blocks, &states, h);
            s.hash = blocks[h - 1].header.hash();
            refused(&s, 16, "another block hash");
            let other = chain(p);
            refused(&snap(&other.1, &other.2, h), 16, "another chain's snapshot");
            let mut bad_cp = BTreeMap::new();
            bad_cp.insert(5u64, [1u8; 32]);
            let e = check_snapshot(&good, CID, p, at, 16, &bad_cp);
            assert!(e.is_err(), "p{p}: checkpoint mismatch ACCEPTED");
            // encoding round trip (what the node writes and reads back)
            let bytes = crate::codec::to_vec(&good).unwrap();
            let back: StateSnapshot = de(&bytes).unwrap();
            check_snapshot(&back, CID, p, at, 16, &cp).unwrap();
        }
    }
}
