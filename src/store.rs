//! Node storage, Phase 1 (docs/STORAGE.md): the block log in checksummed segment files, and one redb
//! database (`state.redb`) for block locations, metadata and the API's indexes.
//!
//! The finalized blocks are the record; the database holds only what can be rebuilt from them and
//! genesis (`qchain db rebuild`). Nothing here is consensus: the files are the node's own.
//!
//! Directory (`<dir>/node-<key>/`):
//! - `STORAGE`: format version, chain id, genesis hash, role, version that created it. Written once,
//!   last when a directory is created or migrated, so its presence means "this layout is complete".
//! - `LOCK`: held (OS file lock) by the one process that uses the directory.
//! - `blocks/seg-NNNNNN.qlog`: blocks 1 … tip−1 without their votes, appended in order, a new segment
//!   after `SEGMENT_MAX` bytes. Sealed segments are never written again.
//! - `state.redb`: the tables below.
//!
//! Record: `"QBLK" ‖ version (1) ‖ height (u64 BE) ‖ block hash (32) ‖ payload length (u32 BE) ‖
//! encode(Block) ‖ CRC32C of everything before it (u32 BE)`. The CRC catches torn writes and bit flips
//! on every read; the hash ties the record to `block_loc` and to the next block's `prev`.

use crate::chain::{Block, Tx, TxKind};
use crate::crypto::{Address, Hash, de};
use redb::{
    Database, Durability, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition,
};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Directory layout version written to `STORAGE` and `meta`.
pub const FORMAT: u32 = 1;
/// The same layout in a directory restored from a backup that must not sign yet (`backup::Hold`). Versions that do
/// not know the `RESTORED` file (v0.21 to v0.23) refuse a format above their own, so none of them signs with it.
pub const FORMAT_HELD: u32 = 2;
/// A segment is sealed once it holds this many bytes.
pub const SEGMENT_MAX: u64 = 256 << 20;
/// Default MiB of redb's page cache (`--db-cache-mb`); the value v0.21.0 used, unchanged.
pub const DB_CACHE_MB: usize = 64;
static DB_CACHE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(DB_CACHE_MB << 20);
const MAGIC: &[u8; 4] = b"QBLK";
const REC_VERSION: u8 = 1;
/// magic + version + height + hash + length
const HEAD: usize = 4 + 1 + 8 + 32 + 4;
/// Largest payload accepted when reading (a block is far smaller; a damaged length must not
/// allocate gigabytes).
const MAX_PAYLOAD: usize = 64 << 20;

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
/// height -> segment (u32 BE) ‖ offset (u64 BE) ‖ record length (u32 BE) ‖ block hash
const BLOCK_LOC: TableDefinition<u64, &[u8; 48]> = TableDefinition::new("block_loc");
const BLOCK_BY_HASH: TableDefinition<&[u8; 32], u64> = TableDefinition::new("block_by_hash");
/// tx id -> height (u64 BE) ‖ position (u32 BE)
const TX_LOC: TableDefinition<&[u8; 32], &[u8; 12]> = TableDefinition::new("tx_loc");
/// address ‖ height (BE) ‖ position (BE) -> ()   (an address's history is one ordered range)
const ADDR_TXS: TableDefinition<&[u8; 44], ()> = TableDefinition::new("addr_txs");
/// sequence number of the transaction in the chain -> height ‖ position (newest = last)
const TX_SEQ: TableDefinition<u64, &[u8; 12]> = TableDefinition::new("tx_seq");
/// tx id -> encode((height, receipt))
const RECEIPTS: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("receipts");

/// holder ‖ token -> height of the newest movement (BE) ‖ 1 if the holder signed one of them itself, else 0.
/// Which contracts *said* that an address has their tokens (tokens.rs).
const TOKEN_SEEN: TableDefinition<&[u8; 64], &[u8; 9]> = TableDefinition::new("token_seen");
/// `BY_TOKEN` or `BY_HOLDER` ‖ address ‖ height ‖ position ‖ number of the event (BE) -> ()
const TOKEN_MOVES: TableDefinition<&[u8; 49], ()> = TableDefinition::new("token_moves");
/// What the two tables above know: blocks 1..=this. Older versions of qchain do not write it.
const TOKEN_HEIGHT: &str = "token_height";
/// `BY_HOLDER` ‖ address, or `BY_TX` ‖ transaction id, ‖ height ‖ position ‖ number (BE) -> from ‖ to ‖ amount (BE): coins that contracts
/// sent. Known only for blocks this node executed with a version that has this table: receipts do not say it.
const SENT: TableDefinition<&[u8; 49], &[u8; 72]> = TableDefinition::new("sent");
/// `SENT` has blocks `sent_from`..=`sent_height`.
const SENT_FROM: &str = "sent_from";
const SENT_HEIGHT: &str = "sent_height";
pub const BY_TX: u8 = b'x';
pub const BY_TOKEN: u8 = b't';
pub const BY_HOLDER: u8 = b'h';

/// What the node builds beyond blocks and their locations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Blocks, locations, state snapshots: what consensus needs. Lookups by transaction id or address
    /// answer "index not enabled".
    Validator,
    /// Also transactions by id, every address's history and every receipt since genesis.
    Rpc,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "validator" => Some(Role::Validator),
            "rpc" => Some(Role::Rpc),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Role::Validator => "validator",
            Role::Rpc => "rpc",
        }
    }
    pub fn indexes(self) -> bool {
        self == Role::Rpc
    }
}

/// Where a record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loc {
    pub seg: u32,
    pub off: u64,
    /// whole record, header and CRC included
    pub len: u32,
    pub hash: Hash,
}

impl Loc {
    fn enc(&self) -> [u8; 48] {
        let mut v = [0u8; 48];
        v[..4].copy_from_slice(&self.seg.to_be_bytes());
        v[4..12].copy_from_slice(&self.off.to_be_bytes());
        v[12..16].copy_from_slice(&self.len.to_be_bytes());
        v[16..].copy_from_slice(&self.hash);
        v
    }
    fn dec(v: &[u8; 48]) -> Loc {
        Loc {
            seg: u32::from_be_bytes(v[..4].try_into().unwrap()),
            off: u64::from_be_bytes(v[4..12].try_into().unwrap()),
            len: u32::from_be_bytes(v[12..16].try_into().unwrap()),
            hash: v[16..].try_into().unwrap(),
        }
    }
    /// first byte after this record
    pub fn end(&self) -> u64 {
        self.off + self.len as u64
    }
}

/// How the bytes after the last good record of a segment chain end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// end of the last segment
    Clean,
    /// a record cut short (a crash during a write), or zero bytes (a file extended by a crash
    /// before its data reached the disk): safe to cut
    Torn,
    /// a complete record that is not the next block (bad CRC, wrong height, bad link): damage
    Damaged,
}

/// One block's worth of database writes (`Store::commit`).
pub struct Item<'a> {
    /// a record of the log the database does not reference yet: (height, where)
    pub stored: Option<(u64, Loc)>,
    /// the block that became final (tip): its hash is indexed, and on an indexing role its txs
    pub block: &'a Block,
    /// contract receipts of that block
    pub receipts: &'a [crate::vm::Receipt],
    /// coins that contracts sent in that block
    pub sent: &'a [crate::chain::Sent],
}

pub fn io_err(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// The parties a transaction shows up for in account histories (sender, recipient, validator,
/// contract, new admin, offender).
pub fn tx_parties(t: &Tx) -> Vec<Address> {
    let mut who = vec![t.sender()];
    match &t.body.kind {
        TxKind::Transfer { to, .. } => who.push(*to),
        TxKind::Delegate { validator, .. }
        | TxKind::Undelegate { validator, .. }
        | TxKind::ClaimRewards { validator } => who.push(*validator),
        TxKind::Evidence(e) => who.push(e.offender),
        TxKind::ProposalEvidence(e) => who.push(e.offender),
        TxKind::Call { contract, .. } | TxKind::Upgrade { contract, .. } => who.push(*contract),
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
    who
}

fn at12(h: u64, i: u32) -> [u8; 12] {
    let mut v = [0u8; 12];
    v[..8].copy_from_slice(&h.to_be_bytes());
    v[8..].copy_from_slice(&i.to_be_bytes());
    v
}
fn un12(v: &[u8; 12]) -> (u64, u32) {
    (
        u64::from_be_bytes(v[..8].try_into().unwrap()),
        u32::from_be_bytes(v[8..].try_into().unwrap()),
    )
}
fn addr_key(a: &Address, h: u64, i: u32) -> [u8; 44] {
    let mut k = [0u8; 44];
    k[..32].copy_from_slice(a);
    k[32..].copy_from_slice(&at12(h, i));
    k
}

fn move_key(by: u8, a: &Address, h: u64, i: u32, event: u32) -> [u8; 49] {
    let mut k = [0u8; 49];
    k[0] = by;
    k[1..45].copy_from_slice(&addr_key(a, h, i));
    k[45..].copy_from_slice(&event.to_be_bytes());
    k
}

/// The two token tables, open for writing.
struct TokenTables<'a> {
    seen: redb::Table<'a, &'static [u8; 64], &'static [u8; 9]>,
    moves: redb::Table<'a, &'static [u8; 49], ()>,
}

impl<'a> TokenTables<'a> {
    fn open(w: &'a redb::WriteTransaction) -> Result<Self, redb::Error> {
        Ok(TokenTables {
            seen: w.open_table(TOKEN_SEEN)?,
            moves: w.open_table(TOKEN_MOVES)?,
        })
    }
    /// The movements of the transaction at (`h`, `i`), signed by `signer`. Adding them twice changes nothing.
    fn add(
        &mut self,
        (h, i): (u64, u32),
        signer: &Address,
        r: &crate::vm::Receipt,
    ) -> Result<u64, redb::Error> {
        let mut n = 0;
        for (e, m) in crate::tokens::moves(r) {
            n += 1;
            (self.moves).insert(&move_key(BY_TOKEN, &m.token, h, i, e), ())?;
            for a in m.holders() {
                self.moves.insert(&move_key(BY_HOLDER, &a, h, i, e), ())?;
                let mut k = [0u8; 64];
                k[..32].copy_from_slice(&a);
                k[32..].copy_from_slice(&m.token);
                let old = self.seen.get(&k)?.map(|v| *v.value()).unwrap_or_default();
                let was = u64::from_be_bytes(old[..8].try_into().unwrap());
                let mut v = [0u8; 9];
                v[..8].copy_from_slice(&h.max(was).to_be_bytes());
                v[8] = old[8] | u8::from(a == *signer);
                if v != old {
                    self.seen.insert(&k, &v)?;
                }
            }
        }
        Ok(n)
    }
}

pub fn segment_path(dir: &Path, seg: u32) -> PathBuf {
    dir.join("blocks").join(format!("seg-{seg:06}.qlog"))
}

/// Encode one record.
pub fn record(b: &Block) -> Vec<u8> {
    let payload = crate::codec::to_vec(b).expect("encode block");
    let mut r = Vec::with_capacity(HEAD + payload.len() + 4);
    r.extend_from_slice(MAGIC);
    r.push(REC_VERSION);
    r.extend_from_slice(&b.header.height.to_be_bytes());
    r.extend_from_slice(&b.header.hash());
    r.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    r.extend_from_slice(&payload);
    let crc = crc32c::crc32c(&r);
    r.extend_from_slice(&crc.to_be_bytes());
    r
}

/// Result of reading one record at the reader's position.
enum Rec {
    Ok(Box<Block>, u32),
    /// ran out of bytes inside the record, or the rest of the file is zeros
    Torn,
    /// a complete record that fails its checks
    Bad(String),
    /// end of file exactly at a record boundary
    End,
}

fn read_rec(r: &mut impl Read) -> Rec {
    let mut head = [0u8; HEAD];
    let mut got = 0;
    while got < HEAD {
        match r.read(&mut head[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => return Rec::Torn,
        }
    }
    if got == 0 {
        return Rec::End;
    }
    if got < HEAD {
        return Rec::Torn;
    }
    if head.iter().all(|&x| x == 0) {
        // zeros where a record should start: a file extended by a crash; check the rest is zeros
        let mut rest = vec![];
        let _ = r.read_to_end(&mut rest);
        return if rest.iter().all(|&x| x == 0) {
            Rec::Torn
        } else {
            Rec::Bad("zero bytes followed by data".into())
        };
    }
    if &head[..4] != MAGIC || head[4] != REC_VERSION {
        return Rec::Bad("no record header".into());
    }
    let n = u32::from_be_bytes(head[45..49].try_into().unwrap()) as usize;
    if n > MAX_PAYLOAD {
        return Rec::Bad("record length out of range".into());
    }
    let mut body = vec![0u8; n + 4];
    if r.read_exact(&mut body).is_err() {
        return Rec::Torn;
    }
    let mut all = head.to_vec();
    all.extend_from_slice(&body[..n]);
    let crc = u32::from_be_bytes(body[n..].try_into().unwrap());
    if crc32c::crc32c(&all) != crc {
        return Rec::Bad("checksum mismatch".into());
    }
    let Some(b) = de::<Block>(&body[..n]) else {
        return Rec::Bad("payload does not decode".into());
    };
    let h = u64::from_be_bytes(head[5..13].try_into().unwrap());
    if b.header.height != h || b.header.hash()[..] != head[13..45] {
        return Rec::Bad("payload does not match its header".into());
    }
    Rec::Ok(Box::new(b), (HEAD + n + 4) as u32)
}

/// What reading one record from `bytes` gives: the block and the record's length, or why not
/// (`"torn"` or the damage). For the `store_record` fuzz target and tools.
pub fn parse_record(bytes: &[u8]) -> Result<(Block, u32), String> {
    match read_rec(&mut &bytes[..]) {
        Rec::Ok(b, n) => Ok((*b, n)),
        Rec::Torn => Err("torn".into()),
        Rec::End => Err("empty".into()),
        Rec::Bad(why) => Err(why),
    }
}

/// Every segment of a node directory, in order.
pub fn segments(dir: &Path) -> Vec<u32> {
    let mut v: Vec<u32> = fs::read_dir(dir.join("blocks"))
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let n = e.file_name().into_string().ok()?;
                    n.strip_prefix("seg-")?.strip_suffix(".qlog")?.parse().ok()
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Read records in order from `(seg, off)` (heights `first`, `first + 1`, …; each must link to
/// `prev` and then to the record before it), across segments, calling `f` for each until it
/// returns false. Streams: nothing is kept. Returns how the log ends and where its good part ends.
pub fn scan_log(
    dir: &Path,
    from: (u32, u64, Option<Hash>),
    first: u64,
    f: &mut dyn FnMut(Block, Loc) -> bool,
) -> (Tail, (u32, u64)) {
    let (mut seg, mut off, mut prev_hash) = from;
    let segs = segments(dir);
    let mut h = first;
    let mut good_end = (seg, off);
    loop {
        let Ok(file) = File::open(segment_path(dir, seg)) else {
            return (Tail::Clean, good_end);
        };
        let mut r = std::io::BufReader::new(file);
        if r.seek(SeekFrom::Start(off)).is_err() {
            return (Tail::Torn, good_end);
        }
        loop {
            match read_rec(&mut r) {
                Rec::Ok(b, len) => {
                    let links = prev_hash.is_none_or(|p| b.header.prev == p);
                    if b.header.height != h || !links {
                        return (Tail::Damaged, good_end);
                    }
                    let loc = Loc {
                        seg,
                        off,
                        len,
                        hash: b.header.hash(),
                    };
                    prev_hash = Some(loc.hash);
                    off = loc.end();
                    good_end = (seg, off);
                    h += 1;
                    if !f(*b, loc) {
                        return (Tail::Clean, good_end);
                    }
                }
                Rec::End => break,
                Rec::Torn => {
                    // a torn record can only be the last thing written: no later segment
                    let later = segs.iter().any(|&s| s > seg);
                    return (if later { Tail::Damaged } else { Tail::Torn }, good_end);
                }
                Rec::Bad(_) => return (Tail::Damaged, good_end),
            }
        }
        match segs.iter().find(|&&s| s > seg) {
            Some(&next) => {
                seg = next;
                off = 0;
            }
            None => return (Tail::Clean, good_end),
        }
    }
}

/// The next record of a stream that must hold a whole one there: the block and the record's length.
pub(crate) fn next_record(r: &mut impl Read) -> Result<(Block, u32), String> {
    match read_rec(r) {
        Rec::Ok(b, n) => Ok((*b, n)),
        Rec::Torn | Rec::End => Err("the file ends inside a record".into()),
        Rec::Bad(why) => Err(why),
    }
}

struct Writer {
    seg: u32,
    file: File,
    size: u64,
}

pub struct Store {
    dir: PathBuf,
    db: Database,
    writer: Mutex<Option<Writer>>,
    /// a segment is sealed at this size (SEGMENT_MAX; smaller in tests)
    seg_max: u64,
    pub role: Role,
    _lock: File,
}

/// Contents of `STORAGE`.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageFile {
    pub format: u32,
    pub chain_id: u32,
    pub genesis: Hash,
    pub role: Role,
    pub created_by: String,
}

impl StorageFile {
    pub fn read(dir: &Path) -> Result<Option<StorageFile>, String> {
        let Ok(s) = fs::read_to_string(dir.join("STORAGE")) else {
            return Ok(None);
        };
        let get = |k: &str| {
            s.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .map(str::trim)
                .ok_or(format!("STORAGE has no {k}"))
        };
        Ok(Some(StorageFile {
            format: get("format")?.parse().map_err(|_| "STORAGE: bad format")?,
            chain_id: get("chain_id")?
                .parse()
                .map_err(|_| "STORAGE: bad chain_id")?,
            genesis: hex::decode(get("genesis")?)
                .ok()
                .and_then(|v| v.try_into().ok())
                .ok_or("STORAGE: bad genesis")?,
            role: Role::parse(get("role")?).ok_or("STORAGE: bad role")?,
            created_by: get("created_by")?.to_string(),
        }))
    }
    /// Write it (temporary file, fsync, rename, directory fsync).
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        let text = format!(
            "# qchain node directory layout (docs/STORAGE.md). Do not edit.\nformat={}\nchain_id={}\ngenesis={}\nrole={}\ncreated_by={}\n",
            self.format,
            self.chain_id,
            hex::encode(self.genesis),
            self.role.name(),
            self.created_by
        );
        let tmp = dir.join("STORAGE.tmp");
        let mut f = File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, dir.join("STORAGE"))?;
        sync_dir(dir)
    }
}

/// Make renames and new files in `dir` durable (a no-op where directories cannot be opened).
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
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

/// Take the directory's lock, or say who has it.
pub fn lock(dir: &Path) -> Result<File, String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("LOCK"))
        .map_err(|e| format!("LOCK: {e}"))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(_) => Err(format!(
            "{} is in use by another qchain process (LOCK is held). One directory, one process: \
             two nodes on the same validator key double-sign and get slashed.",
            dir.display()
        )),
    }
}

impl Store {
    /// Open the store of a node directory that has a `STORAGE` file (or create both when `create`
    /// is given and the directory holds no blocks yet). Checks the chain, the format and the role.
    pub fn open(
        dir: &Path,
        chain_id: u32,
        genesis: Hash,
        role: Option<Role>,
        create: bool,
    ) -> Result<Store, String> {
        let lockf = lock(dir)?;
        let new_layout_files = dir.join("state.redb").exists() || dir.join("blocks").exists();
        let sf = match StorageFile::read(dir)? {
            Some(sf) => sf,
            None if new_layout_files => {
                return Err(format!(
                    "{} has block segments or a database but no STORAGE file (deleted, or an \
                     interrupted migration). `qchain db rebuild --dir <dir> --key <key>` writes \
                     STORAGE again from genesis.bin and rebuilds the database from the block log.",
                    dir.display()
                ));
            }
            None if dir.join("blocks.bin").exists() || dir.join("tip.bin").exists() => {
                return Err(format!(
                    "{} holds blocks in the v0.20 layout (blocks.bin). Convert it once with \
                     `qchain db migrate --dir <dir> --key <key>` (it copies, verifies, and keeps the \
                     old files; see DEPLOY.md). The node does not convert on its own.",
                    dir.display()
                ));
            }
            None if !create => return Err(format!("{}: no STORAGE file", dir.display())),
            None => {
                fs::create_dir_all(dir.join("blocks")).map_err(|e| e.to_string())?;
                let sf = StorageFile {
                    format: FORMAT,
                    chain_id,
                    genesis,
                    role: role.unwrap_or(Role::Rpc),
                    created_by: env!("CARGO_PKG_VERSION").into(),
                };
                let s = Store::open_db(dir, sf.role, lockf)?;
                s.init_meta(&sf).map_err(|e| e.to_string())?;
                sf.write(dir).map_err(|e| format!("STORAGE: {e}"))?;
                return Ok(s);
            }
        };
        if sf.format == FORMAT_HELD && !dir.join(crate::backup::Hold::FILE).exists() {
            return Err(format!(
                "STORAGE says that {} was restored from a backup and must not sign yet, but its file {} is gone. \
                 Without it a validator could sign a height twice and lose its whole stake: restore it again from the \
                 backup",
                dir.display(),
                crate::backup::Hold::FILE
            ));
        }
        if sf.format > FORMAT_HELD {
            return Err(format!(
                "this node directory uses storage format {} and this qchain {} reads up to format {FORMAT_HELD}: \
                 use a newer qchain",
                sf.format,
                env!("CARGO_PKG_VERSION")
            ));
        }
        if sf.chain_id != chain_id || sf.genesis != genesis {
            return Err("this node directory belongs to another chain (STORAGE)".into());
        }
        if !dir.join("state.redb").exists() {
            return Err(format!(
                "{} has STORAGE but no state.redb. It holds only data rebuilt from the blocks: run \
                 `qchain db rebuild --dir <dir> --key <key>`.",
                dir.display()
            ));
        }
        let role = role.unwrap_or(sf.role);
        let s = Store::open_db(dir, role, lockf)?;
        if s.meta_raw("format").is_none() {
            return Err("state.redb is empty or incomplete: run `qchain db rebuild`".into());
        }
        if s.meta_raw("genesis").as_deref() != Some(&genesis[..]) {
            return Err("state.redb belongs to another chain".into());
        }
        if role != sf.role {
            if !role.indexes() {
                s.clear_indexes().map_err(|e| e.to_string())?;
            }
            let sf2 = StorageFile { role, ..sf.clone() };
            sf2.write(dir).map_err(|e| format!("STORAGE: {e}"))?;
            println!(
                "storage role changed from {} to {}{}",
                sf.role.name(),
                role.name(),
                if role.indexes() {
                    " (indexes are built from the blocks at start)"
                } else {
                    " (indexes dropped)"
                }
            );
        }
        Ok(s)
    }

    fn meta_raw(&self, k: &str) -> Option<Vec<u8>> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(META).ok()?;
        Some(t.get(k).ok()??.value().to_vec())
    }

    /// A new store in a directory without STORAGE, for a migration: STORAGE is written by
    /// `finish` once everything is in place and checked.
    pub fn create_unfinished(dir: &Path, sf: &StorageFile) -> Result<Store, String> {
        let lockf = lock(dir)?;
        if dir.join("STORAGE").exists() {
            return Err(format!("{} already has STORAGE", dir.display()));
        }
        fs::create_dir_all(dir.join("blocks")).map_err(|e| e.to_string())?;
        let s = Store::open_db(dir, sf.role, lockf)?;
        s.init_meta(sf).map_err(|e| e.to_string())?;
        Ok(s)
    }

    /// A new, empty database for a directory that has STORAGE (rebuild): the old file must already
    /// have been moved away. A missing STORAGE is written again from `restore` (the chain's own
    /// genesis), when the directory has block segments.
    pub fn recreate_db(dir: &Path, restore: Option<StorageFile>) -> Result<Store, String> {
        let lockf = lock(dir)?;
        let sf = match (StorageFile::read(dir)?, restore) {
            (Some(sf), _) => sf,
            (None, Some(sf)) if dir.join("blocks").exists() => {
                sf.write(dir).map_err(|e| format!("STORAGE: {e}"))?;
                println!(
                    "STORAGE was missing: written again (format {}, role {})",
                    sf.format,
                    sf.role.name()
                );
                sf
            }
            (None, _) => return Err("no STORAGE file and no block segments".into()),
        };
        if dir.join("state.redb").exists() {
            return Err("state.redb still exists".into());
        }
        let s = Store::open_db(dir, sf.role, lockf)?;
        s.init_meta(&sf).map_err(|e| e.to_string())?;
        Ok(s)
    }

    /// Write STORAGE: the directory is complete in this layout.
    pub fn finish(&self, sf: &StorageFile) -> std::io::Result<()> {
        sf.write(&self.dir)
    }

    /// Bytes of redb's own page cache (read cache and write buffer) used by every database this
    /// process opens: `--db-cache-mb`, default [`DB_CACHE_MB`]. Separate from the block cache, so
    /// a node's steady-state memory is about block cache + this + network queues.
    pub fn db_cache_bytes() -> usize {
        DB_CACHE.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Set once at start, before any database is opened (main.rs).
    pub fn set_db_cache_mb(mb: usize) {
        DB_CACHE.store(mb << 20, std::sync::atomic::Ordering::Relaxed);
    }

    fn open_db(dir: &Path, role: Role, lockf: File) -> Result<Store, String> {
        let fix = "It holds only data rebuilt from the blocks: run `qchain db rebuild --dir <dir> \
                   --key <key>` (it sets the file aside).";
        // redb verifies every page checksum at open and reports a damaged file as an error; a
        // plain open may instead panic on one (seen in the Phase 1 review: index out of bounds in
        // its allocator). The check reads the whole file: cheap while the database holds only
        // block locations and indexes. The state has a file of its own (statefile.rs).
        let path = dir.join("state.redb");
        let opened = std::panic::catch_unwind(|| {
            Database::builder()
                .set_cache_size(Store::db_cache_bytes())
                .set_check_integrity_on_open(true)
                .create_with_backend(crate::dbfile::DbFile::open(&path)?)
        });
        let db = match opened {
            Ok(Ok(db)) => db,
            Ok(Err(e)) => return Err(format!("state.redb cannot be opened ({e}). {fix}")),
            Err(_) => {
                return Err(format!(
                    "state.redb is damaged (redb panicked opening it). {fix}"
                ));
            }
        };
        Ok(Store {
            dir: dir.to_path_buf(),
            db,
            writer: Mutex::new(None),
            seg_max: SEGMENT_MAX,
            role,
            _lock: lockf,
        })
    }

    fn init_meta(&self, sf: &StorageFile) -> Result<(), redb::Error> {
        let w = self.write()?;
        {
            let mut m = w.open_table(META)?;
            m.insert("format", &sf.format.to_be_bytes()[..])?;
            m.insert("chain_id", &sf.chain_id.to_be_bytes()[..])?;
            m.insert("genesis", &sf.genesis[..])?;
            m.insert("committed_height", &0u64.to_be_bytes()[..])?;
            m.insert("index_height", &0u64.to_be_bytes()[..])?;
            m.insert("tx_count", &0u64.to_be_bytes()[..])?;
            w.open_table(BLOCK_LOC)?;
            w.open_table(BLOCK_BY_HASH)?;
            w.open_table(TX_LOC)?;
            w.open_table(ADDR_TXS)?;
            w.open_table(TX_SEQ)?;
            w.open_table(RECEIPTS)?;
            m.insert(TOKEN_HEIGHT, &0u64.to_be_bytes()[..])?;
            TokenTables::open(&w)?;
            m.insert(SENT_FROM, &1u64.to_be_bytes()[..])?;
            m.insert(SENT_HEIGHT, &0u64.to_be_bytes()[..])?;
            w.open_table(SENT)?;
        }
        w.commit()?;
        Ok(())
    }

    /// A durable write transaction with redb's quick-repair: the allocator state is saved with each
    /// commit (two-phase commit), so reopening after a crash does not walk the whole file (measured
    /// on a 10.75 GB database: 115.7 s without, see docs/BENCHMARKS.md).
    fn write(&self) -> Result<redb::WriteTransaction, redb::Error> {
        let mut w = self.db.begin_write()?;
        w.set_durability(Durability::Immediate)?;
        w.set_quick_repair(true);
        Ok(w)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn meta_u64(&self, k: &str) -> u64 {
        (|| -> Option<u64> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(META).ok()?;
            let v = t.get(k).ok()??;
            Some(u64::from_be_bytes(v.value().try_into().ok()?))
        })()
        .unwrap_or(0)
    }

    /// Height of the newest block the database has recorded as final (the tip at that time).
    pub fn committed_height(&self) -> u64 {
        self.meta_u64("committed_height")
    }
    /// Blocks 1..=this are in the indexes (0 on a validator).
    pub fn index_height(&self) -> u64 {
        self.meta_u64("index_height")
    }
    /// Blocks 1..=this are in the token index (0 on a validator, and after a version that did not have it).
    pub fn token_height(&self) -> u64 {
        self.meta_u64(TOKEN_HEIGHT)
    }
    /// Transactions indexed (the chain's total on an indexing role).
    pub fn tx_count(&self) -> u64 {
        self.meta_u64("tx_count")
    }

    /// Records the database references: heights 1..=this.
    pub fn on_disk(&self) -> u64 {
        (|| -> Option<u64> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(BLOCK_LOC).ok()?;
            Some(t.last().ok()??.0.value())
        })()
        .unwrap_or(0)
    }

    pub fn loc(&self, h: u64) -> Option<Loc> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(BLOCK_LOC).ok()?;
        Some(Loc::dec(t.get(h).ok()??.value()))
    }

    pub fn height_of(&self, hash: &Hash) -> Option<u64> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(BLOCK_BY_HASH).ok()?;
        Some(t.get(hash).ok()??.value())
    }

    /// Blocks `start..end` from the log, in order, each checked (CRC, height, hash = `block_loc`).
    pub fn read_blocks(&self, start: u64, end: u64) -> std::io::Result<Vec<Block>> {
        let mut out = vec![];
        if start >= end {
            return Ok(out);
        }
        let r = self.db.begin_read().map_err(io_err)?;
        let t = r.open_table(BLOCK_LOC).map_err(io_err)?;
        let mut cur: Option<(u32, std::io::BufReader<File>)> = None;
        for row in t.range(start..end).map_err(io_err)? {
            let (k, v) = row.map_err(io_err)?;
            let (h, loc) = (k.value(), Loc::dec(v.value()));
            if h != start + out.len() as u64 {
                return Err(io_err(format!("block {h}: location missing before it")));
            }
            if cur.as_ref().map(|c| c.0) != Some(loc.seg) {
                let f = File::open(segment_path(&self.dir, loc.seg))?;
                cur = Some((loc.seg, std::io::BufReader::new(f)));
            }
            let rd = &mut cur.as_mut().unwrap().1;
            rd.seek(SeekFrom::Start(loc.off))?;
            match read_rec(rd) {
                Rec::Ok(b, len)
                    if b.header.height == h && b.header.hash() == loc.hash && len == loc.len =>
                {
                    out.push(*b)
                }
                Rec::Ok(..) => {
                    return Err(io_err(format!(
                        "block {h}: record does not match its location"
                    )));
                }
                Rec::Bad(why) => return Err(io_err(format!("block {h}: record damaged ({why})"))),
                Rec::Torn | Rec::End => return Err(io_err(format!("block {h}: record cut short"))),
            }
        }
        if (out.len() as u64) < end - start {
            return Err(io_err(format!(
                "block {}: not on disk",
                start + out.len() as u64
            )));
        }
        Ok(out)
    }

    pub fn read_block(&self, h: u64) -> std::io::Result<Block> {
        Ok(self.read_blocks(h, h + 1)?.remove(0))
    }

    /// Every segment, in order.
    pub fn segments(&self) -> Vec<u32> {
        segments(&self.dir)
    }

    /// Records after the last one the database references (a crash between appending and
    /// committing leaves at most a couple): each must be the next height and link to the one before.
    /// Returns them with how the log ends and where its good part ends.
    pub fn scan_tail(&self) -> (Vec<(Block, Loc)>, Tail, (u32, u64)) {
        let last = self.on_disk();
        let start = match self.loc(last) {
            Some(l) if last > 0 => (l.seg, l.end(), Some(l.hash)),
            _ => (self.segments().first().copied().unwrap_or(0), 0, None),
        };
        let mut out = vec![];
        let (tail, end) = self.scan(start, last + 1, &mut |b, l| {
            out.push((b, l));
            true
        });
        (out, tail, end)
    }

    /// [`scan_log`] of this store's directory.
    pub fn scan(
        &self,
        from: (u32, u64, Option<Hash>),
        first: u64,
        f: &mut dyn FnMut(Block, Loc) -> bool,
    ) -> (Tail, (u32, u64)) {
        scan_log(&self.dir, from, first, f)
    }

    /// Bytes of the log after `(seg, off)`, in order: what a cut would remove.
    pub fn bytes_after(&self, at: (u32, u64)) -> u64 {
        self.segments()
            .into_iter()
            .filter(|&s| s >= at.0)
            .map(|s| {
                let n = fs::metadata(segment_path(&self.dir, s)).map_or(0, |m| m.len());
                if s == at.0 { n.saturating_sub(at.1) } else { n }
            })
            .sum()
    }

    /// Cut the log back to `(seg, off)`, first copying what is cut with `keep(path, from)`, and drop
    /// database references to heights above `height`. Used only at start.
    pub fn cut(
        &self,
        at: (u32, u64),
        height: u64,
        keep: &mut dyn FnMut(&Path, u64),
    ) -> std::io::Result<()> {
        for s in self.segments().into_iter().filter(|&s| s >= at.0) {
            let p = segment_path(&self.dir, s);
            let len = fs::metadata(&p)?.len();
            let from = if s == at.0 { at.1 } else { 0 };
            if len > from {
                keep(&p, from);
                if from == 0 && s != at.0 {
                    fs::remove_file(&p)?;
                } else {
                    let f = OpenOptions::new().write(true).open(&p)?;
                    f.set_len(from)?;
                    f.sync_all()?;
                }
            }
        }
        sync_dir(&self.dir.join("blocks"))?;
        let w = self.write().map_err(io_err)?;
        {
            let mut t = w.open_table(BLOCK_LOC).map_err(io_err)?;
            let mut hs = w.open_table(BLOCK_BY_HASH).map_err(io_err)?;
            let gone: Vec<(u64, Hash)> = t
                .range((height + 1)..)
                .map_err(io_err)?
                .flatten()
                .map(|(k, v)| (k.value(), Loc::dec(v.value()).hash))
                .collect();
            for (h, hash) in gone {
                t.remove(h).map_err(io_err)?;
                hs.remove(&hash).map_err(io_err)?;
            }
        }
        w.commit().map_err(io_err)?;
        *self.writer.lock().unwrap() = None;
        Ok(())
    }

    /// Have the system read this record from the disk next time, not from its memory (Linux; elsewhere nothing). For
    /// checking the disk; also right for data still to be written, which then stays in memory.
    pub fn forget_cached(&self, loc: &Loc) {
        #[cfg(target_os = "linux")]
        if let Ok(f) = File::open(segment_path(&self.dir, loc.seg)) {
            use std::os::fd::AsRawFd;
            // SAFETY: a plain system call on an open file; it only drops clean pages from the cache
            unsafe {
                libc::posix_fadvise(
                    f.as_raw_fd(),
                    loc.off as libc::off_t,
                    loc.len as libc::off_t,
                    libc::POSIX_FADV_DONTNEED,
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = loc;
    }

    /// Put `b` (checked by `scrub::replacement`) in the place of its damaged record. The bytes found there go
    /// to `keep` first. The record has the length of the old one, so nothing else in the log moves.
    pub fn mend(&self, b: &Block, keep: &Path) -> std::io::Result<()> {
        let h = b.header.height;
        let loc = self.loc(h).ok_or_else(|| io_err("no location"))?;
        let rec = record(b);
        if rec.len() != loc.len as usize || b.header.hash() != loc.hash {
            return Err(io_err("not the block that was here"));
        }
        // the segment itself can be missing or short; then its other blocks are bad too and come one by one
        let p = segment_path(&self.dir, loc.seg);
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p)?;
        let mut old = vec![];
        f.seek(SeekFrom::Start(loc.off))?;
        // a sector that cannot be read at all is what this is for: go on without it
        let _ = (&mut f).take(loc.len as u64).read_to_end(&mut old);
        if let Some(d) = keep.parent() {
            fs::create_dir_all(d)?;
        }
        File::create(keep).and_then(|mut k| k.write_all(&old).and_then(|_| k.sync_all()))?;
        f.seek(SeekFrom::Start(loc.off))?;
        f.write_all(&rec)?;
        f.sync_all()?;
        drop(f);
        self.forget_cached(&loc);
        self.read_block(h).map(|_| ())
    }

    /// Append one record (block `h` without its votes) to the log and sync it.
    pub fn append(&self, b: &Block) -> std::io::Result<Loc> {
        let rec = record(b);
        let mut g = self.writer.lock().unwrap();
        if g.as_ref().is_none_or(|w| w.size >= self.seg_max) {
            let seg = match g.as_ref() {
                Some(w) => w.seg + 1,
                None => self.segments().last().copied().unwrap_or(0),
            };
            let seg = match g.as_ref() {
                None => {
                    // reopen the last segment, unless it is already full
                    let n = fs::metadata(segment_path(&self.dir, seg)).map_or(0, |m| m.len());
                    if n >= self.seg_max { seg + 1 } else { seg }
                }
                Some(_) => seg,
            };
            fs::create_dir_all(self.dir.join("blocks"))?;
            // not in append mode: a record goes to the place the database will have for it, also if the file
            // has lost its end meanwhile (the scrub then finds and mends what is missing, scrub.rs)
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(segment_path(&self.dir, seg))?;
            let size = file.metadata()?.len();
            if size == 0 {
                sync_dir(&self.dir.join("blocks"))?;
            }
            *g = Some(Writer { seg, file, size });
        }
        let w = g.as_mut().unwrap();
        let off = w.size;
        w.file.seek(SeekFrom::Start(off))?;
        crate::failpoint::hit("mid_record", || {
            let _ = w.file.write_all(&rec[..rec.len() / 2]);
            let _ = w.file.sync_data();
        });
        w.file.write_all(&rec)?;
        w.file.sync_data()?;
        w.size += rec.len() as u64;
        Ok(Loc {
            seg: w.seg,
            off,
            len: rec.len() as u32,
            hash: b.header.hash(),
        })
    }

    /// Record blocks that became final, in order, in one durable transaction: their locations,
    /// hashes, the tip (`committed_height`) and, on an indexing role, their transactions and
    /// receipts. Heights at or below `index_height` are not indexed again.
    pub fn commit(&self, items: &[Item]) -> Result<(), redb::Error> {
        if items.is_empty() {
            return Ok(());
        }
        let idx_from = self.index_height();
        let mut tx_count = self.tx_count();
        let w = self.write()?;
        let mut indexed = idx_from;
        let mut tokens = self.token_height();
        let mut sent_to = self.meta_u64(SENT_HEIGHT);
        {
            let mut m = w.open_table(META)?;
            let mut locs = w.open_table(BLOCK_LOC)?;
            let mut by_hash = w.open_table(BLOCK_BY_HASH)?;
            let mut tx_loc = w.open_table(TX_LOC)?;
            let mut addr = w.open_table(ADDR_TXS)?;
            let mut seq = w.open_table(TX_SEQ)?;
            let mut rec = w.open_table(RECEIPTS)?;
            let mut tok = TokenTables::open(&w)?;
            let mut sent = w.open_table(SENT)?;
            for it in items {
                let h = it.block.header.height;
                if let Some((sh, loc)) = it.stored {
                    locs.insert(sh, &loc.enc())?;
                    by_hash.insert(&loc.hash, sh)?;
                }
                by_hash.insert(&it.block.header.hash(), h)?;
                // only contiguously: index_height = "blocks 1..=this are indexed"
                if self.role.indexes() && h == indexed + 1 {
                    let mut place = std::collections::HashMap::new();
                    for (i, t) in it.block.txs.iter().enumerate() {
                        let (at, id) = (at12(h, i as u32), t.id());
                        tx_loc.insert(&id, &at)?;
                        if !it.receipts.is_empty() {
                            place.insert(id, (i as u32, t.sender()));
                        }
                        for a in tx_parties(t) {
                            addr.insert(&addr_key(&a, h, i as u32), ())?;
                        }
                        seq.insert(tx_count, &at)?;
                        tx_count += 1;
                    }
                    for r in it.receipts {
                        rec.insert(&r.tx, crate::codec::to_vec(&(h, r)).unwrap().as_slice())?;
                        if let Some((i, signer)) = place.get(&r.tx) {
                            tok.add((h, *i), signer, r)?;
                        }
                    }
                    if tokens == indexed {
                        tokens = h;
                    }
                    for (n, x) in it.sent.iter().enumerate() {
                        let Some((i, _)) = place.get(&x.tx) else {
                            continue;
                        };
                        let row: [u8; 72] = [&x.from[..], &x.to, &x.amount.to_be_bytes()]
                            .concat()
                            .try_into()
                            .unwrap();
                        for (by, a) in [(BY_HOLDER, x.from), (BY_HOLDER, x.to), (BY_TX, x.tx)] {
                            sent.insert(&move_key(by, &a, h, *i, n as u32), &row)?;
                        }
                    }
                    if sent_to == indexed {
                        sent_to = h;
                    }
                    indexed = h;
                }
                m.insert("committed_height", &h.to_be_bytes()[..])?;
            }
            m.insert("index_height", &indexed.to_be_bytes()[..])?;
            m.insert(TOKEN_HEIGHT, &tokens.to_be_bytes()[..])?;
            m.insert(SENT_HEIGHT, &sent_to.to_be_bytes()[..])?;
            m.insert("tx_count", &tx_count.to_be_bytes()[..])?;
        }
        crate::failpoint::hit("before_db_commit", || {});
        w.commit()?;
        Ok(())
    }

    /// Reference log records the database does not know yet (found after a crash, verified by
    /// `scan_tail`, or written by a migration or rebuild).
    pub fn add_locs(&self, locs: &[(u64, Loc)]) -> Result<(), redb::Error> {
        if locs.is_empty() {
            return Ok(());
        }
        let w = self.write()?;
        {
            let mut t = w.open_table(BLOCK_LOC)?;
            let mut hs = w.open_table(BLOCK_BY_HASH)?;
            for (h, l) in locs {
                t.insert(*h, &l.enc())?;
                hs.insert(&l.hash, *h)?;
            }
        }
        w.commit()?;
        Ok(())
    }

    /// Record `h` as the committed tip (after a start cut the chain back, or rebuilt it). Returns
    /// true if indexes of blocks above `h` existed and all indexes were dropped (they are rebuilt by
    /// re-executing from genesis).
    pub fn set_committed(&self, h: u64) -> Result<bool, redb::Error> {
        let w = self.write()?;
        {
            let mut m = w.open_table(META)?;
            m.insert("committed_height", &h.to_be_bytes()[..])?;
            let idx = m
                .get("index_height")?
                .map(|v| u64::from_be_bytes(v.value().try_into().unwrap_or([0; 8])))
                .unwrap_or(0);
            if idx > h {
                // indexes of blocks the chain no longer has are rebuilt from scratch
                drop(m);
                w.abort()?;
                self.clear_indexes()?;
                self.set_committed(h)?;
                return Ok(true);
            }
        }
        w.commit()?;
        Ok(false)
    }

    /// Drop every index (role change to validator, or before a full reindex).
    pub fn clear_indexes(&self) -> Result<(), redb::Error> {
        let w = self.write()?;
        w.delete_table(TX_LOC)?;
        w.delete_table(ADDR_TXS)?;
        w.delete_table(TX_SEQ)?;
        w.delete_table(RECEIPTS)?;
        w.delete_table(TOKEN_SEEN)?;
        w.delete_table(TOKEN_MOVES)?;
        w.delete_table(SENT)?;
        {
            let mut m = w.open_table(META)?;
            m.insert("index_height", &0u64.to_be_bytes()[..])?;
            m.insert("tx_count", &0u64.to_be_bytes()[..])?;
            w.open_table(TX_LOC)?;
            w.open_table(ADDR_TXS)?;
            w.open_table(TX_SEQ)?;
            w.open_table(RECEIPTS)?;
            m.insert(TOKEN_HEIGHT, &0u64.to_be_bytes()[..])?;
            TokenTables::open(&w)?;
            m.insert(SENT_FROM, &1u64.to_be_bytes()[..])?;
            m.insert(SENT_HEIGHT, &0u64.to_be_bytes()[..])?;
            w.open_table(SENT)?;
        }
        w.commit()?;
        Ok(())
    }

    /// Make the token index from the stored receipts, for a database written by a version that had none (or that ran in
    /// between). `block_at` gives a block of the chain. Returns the number of movements found. A stop in the middle
    /// leaves `token_height` at 0, and the next start does it again.
    pub fn fill_tokens(&self, block_at: &dyn Fn(u64) -> Option<Block>) -> Result<u64, redb::Error> {
        const BATCH: usize = 5_000;
        let top = self.index_height();
        let w = self.write()?;
        w.delete_table(TOKEN_SEEN)?;
        w.delete_table(TOKEN_MOVES)?;
        w.open_table(META)?
            .insert(TOKEN_HEIGHT, &0u64.to_be_bytes()[..])?;
        TokenTables::open(&w)?;
        w.commit()?;
        // where the contract transactions are that moved tokens, in the order of the chain
        let mut at: Vec<(u64, u32, Hash)> = vec![];
        {
            let r = self.db.begin_read()?;
            let (rec, loc) = (r.open_table(RECEIPTS)?, r.open_table(TX_LOC)?);
            for row in rec.iter()? {
                let (k, v) = row?;
                let Some((_, x)) = de::<(u64, crate::vm::Receipt)>(v.value()) else {
                    continue;
                };
                if crate::tokens::moves(&x).next().is_some()
                    && let Some(l) = loc.get(k.value())?
                {
                    let (h, i) = un12(l.value());
                    at.push((h, i, *k.value()));
                }
            }
        }
        at.sort_unstable();
        let mut n = 0;
        let mut now: Option<Block> = None;
        let mut whole = true;
        for part in at.chunks(BATCH) {
            let w = self.write()?;
            {
                let mut tok = TokenTables::open(&w)?;
                for (h, i, id) in part {
                    if now.as_ref().is_none_or(|b| b.header.height != *h) {
                        now = block_at(*h);
                    }
                    let tx = now.as_ref().and_then(|b| b.txs.get(*i as usize));
                    match (tx, self.receipt(id)) {
                        (Some(t), Some((_, r))) => n += tok.add((*h, *i), &t.sender(), &r)?,
                        _ => whole = false,
                    }
                }
            }
            w.commit()?;
        }
        if whole {
            let w = self.write()?;
            w.open_table(META)?
                .insert(TOKEN_HEIGHT, &top.to_be_bytes()[..])?;
            w.commit()?;
        }
        Ok(n)
    }

    /// Coins sent by contracts are known for blocks from here to `index_height` (`from` = 1: all of them).
    pub fn sent_from(&self) -> u64 {
        self.meta_u64(SENT_FROM)
    }
    /// At start: if a version without that table followed the chain up to here, the table goes on from the next block and says so.
    /// `qchain db rebuild` makes it complete, because the chain is executed again. Returns the first block known, if that changed.
    pub fn begin_sent(&self) -> Result<Option<u64>, redb::Error> {
        let top = self.index_height();
        if self.meta_raw(SENT_HEIGHT).is_some() && self.meta_u64(SENT_HEIGHT) == top {
            return Ok(None);
        }
        let w = self.write()?;
        {
            let mut m = w.open_table(META)?;
            m.insert(SENT_FROM, &(top + 1).to_be_bytes()[..])?;
            m.insert(SENT_HEIGHT, &top.to_be_bytes()[..])?;
            w.open_table(SENT)?;
        }
        w.commit()?;
        Ok(Some(top + 1))
    }

    // ---------- API lookups (indexing role) ----------

    pub fn tx_loc(&self, id: &Hash) -> Option<(u64, u32)> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(TX_LOC).ok()?;
        Some(un12(t.get(id).ok()??.value()))
    }

    /// Newest first, at most `limit`.
    pub fn addr_txs(&self, a: &Address, limit: usize) -> Vec<(u64, u32)> {
        (|| -> Option<Vec<(u64, u32)>> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(ADDR_TXS).ok()?;
            let lo = addr_key(a, 0, 0);
            let hi = addr_key(a, u64::MAX, u32::MAX);
            Some(
                t.range(&lo..=&hi)
                    .ok()?
                    .rev()
                    .take(limit)
                    .flatten()
                    .map(|(k, _)| un12(k.value()[32..].try_into().unwrap()))
                    .collect(),
            )
        })()
        .unwrap_or_default()
    }

    /// Coins that contracts sent from or to an address (`BY_HOLDER`) or in a transaction (`BY_TX`), newest first: (height, position, from, to,
    /// amount).
    pub fn sent(
        &self,
        by: u8,
        a: &[u8; 32],
        limit: usize,
    ) -> Vec<(u64, u32, Address, Address, u64)> {
        (|| -> Option<Vec<_>> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(SENT).ok()?;
            let lo = move_key(by, a, 0, 0, 0);
            let hi = move_key(by, a, u64::MAX, u32::MAX, u32::MAX);
            let row = |k: &[u8; 49], v: &[u8; 72]| {
                let (h, i) = un12(k[33..45].try_into().unwrap());
                let a = |x: usize| -> Address { v[x..x + 32].try_into().unwrap() };
                let n = u64::from_be_bytes(v[64..].try_into().unwrap());
                (h, i, a(0), a(32), n)
            };
            let it = t.range(&lo..=&hi).ok()?.rev().take(limit).flatten();
            Some(it.map(|(k, v)| row(k.value(), v.value())).collect())
        })()
        .unwrap_or_default()
    }

    /// Contracts that said they moved tokens of `a`: (contract, height of the newest movement, `a` signed one itself). Those
    /// `a` used itself come first, then the newest: tokens nobody asked for cannot push the others off a short list.
    pub fn tokens_of(&self, a: &Address) -> Vec<(Address, u64, bool)> {
        let mut out = (|| -> Option<Vec<(Address, u64, bool)>> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(TOKEN_SEEN).ok()?;
            let (mut lo, mut hi) = ([0u8; 64], [0xffu8; 64]);
            lo[..32].copy_from_slice(a);
            hi[..32].copy_from_slice(a);
            let row = |(k, v): (redb::AccessGuard<&[u8; 64]>, redb::AccessGuard<&[u8; 9]>)| {
                let (k, v) = (k.value(), v.value());
                let h = u64::from_be_bytes(v[..8].try_into().unwrap());
                (k[32..].try_into().unwrap(), h, v[8] == 1)
            };
            Some(t.range(&lo..=&hi).ok()?.flatten().map(row).collect())
        })()
        .unwrap_or_default();
        out.sort_by_key(|(t, h, own)| (std::cmp::Reverse((*own, *h)), *t));
        out
    }

    /// The token index as an older version leaves it: not there.
    #[cfg(test)]
    pub fn forget_tokens(&self) {
        let w = self.write().unwrap();
        w.delete_table(TOKEN_SEEN).unwrap();
        w.delete_table(TOKEN_MOVES).unwrap();
        for k in [TOKEN_HEIGHT, SENT_FROM, SENT_HEIGHT] {
            w.open_table(META).unwrap().remove(k).unwrap();
        }
        w.delete_table(SENT).unwrap();
        w.commit().unwrap();
    }

    /// Are all movements of this receipt in the index?
    pub fn has_token_moves(&self, (h, i): (u64, u32), r: &crate::vm::Receipt) -> bool {
        let look = || -> Option<bool> {
            let rd = self.db.begin_read().ok()?;
            let (t, seen) = (
                rd.open_table(TOKEN_MOVES).ok()?,
                rd.open_table(TOKEN_SEEN).ok()?,
            );
            for (e, m) in crate::tokens::moves(r) {
                t.get(&move_key(BY_TOKEN, &m.token, h, i, e)).ok()??;
                for a in m.holders() {
                    t.get(&move_key(BY_HOLDER, &a, h, i, e)).ok()??;
                    let k: [u8; 64] = [a, m.token].concat().try_into().unwrap();
                    seen.get(&k).ok()??;
                }
            }
            Some(true)
        };
        crate::tokens::moves(r).next().is_none() || look().unwrap_or(false)
    }

    /// Movements of a token (`BY_TOKEN`) or of an address (`BY_HOLDER`), newest first: (height, position, event).
    pub fn token_moves(&self, by: u8, a: &Address, limit: usize) -> Vec<(u64, u32, u32)> {
        (|| -> Option<Vec<(u64, u32, u32)>> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(TOKEN_MOVES).ok()?;
            let lo = move_key(by, a, 0, 0, 0);
            let hi = move_key(by, a, u64::MAX, u32::MAX, u32::MAX);
            let row = |k: &[u8; 49]| {
                let (h, i) = un12(k[33..45].try_into().unwrap());
                (h, i, u32::from_be_bytes(k[45..].try_into().unwrap()))
            };
            let it = t.range(&lo..=&hi).ok()?.rev().take(limit).flatten();
            Some(it.map(|(k, _)| row(k.value())).collect())
        })()
        .unwrap_or_default()
    }

    /// The newest `limit` transactions of the chain, newest first.
    pub fn recent_txs(&self, limit: usize) -> Vec<(u64, u32)> {
        (|| -> Option<Vec<(u64, u32)>> {
            let r = self.db.begin_read().ok()?;
            let t = r.open_table(TX_SEQ).ok()?;
            Some(
                t.iter()
                    .ok()?
                    .rev()
                    .take(limit)
                    .flatten()
                    .map(|(_, v)| un12(v.value()))
                    .collect(),
            )
        })()
        .unwrap_or_default()
    }

    /// The receipt of transaction `id`, if it is the receipt OF that transaction (the table is
    /// derived data; a damaged entry is not served as another transaction's receipt).
    pub fn receipt(&self, id: &Hash) -> Option<(u64, crate::vm::Receipt)> {
        let r = self.db.begin_read().ok()?;
        let t = r.open_table(RECEIPTS).ok()?;
        de::<(u64, crate::vm::Receipt)>(t.get(id).ok()??.value()).filter(|(_, x)| x.tx == *id)
    }

    /// (entries, bytes on disk) of the database, for status and tools.
    pub fn db_stats(&self) -> (u64, u64) {
        let n = (|| -> Option<u64> {
            let r = self.db.begin_read().ok()?;
            r.open_table(BLOCK_LOC).ok()?.len().ok()
        })()
        .unwrap_or(0);
        (
            n,
            fs::metadata(self.dir.join("state.redb")).map_or(0, |m| m.len()),
        )
    }
}

impl crate::blocklog::BlockReader for Store {
    fn read_range(&self, start: usize, end: usize) -> std::io::Result<Vec<Block>> {
        self.read_blocks(start as u64, end as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Chain, Genesis, TxKind};
    use crate::crypto::Keypair;
    use crate::demo::{CID, next};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("qchain-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    /// 30 blocks with a transfer each (and a block's worth of others), as the node stores them.
    fn blocks() -> (Vec<Block>, Vec<Keypair>) {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let user = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![(user.address(), 1_000_000)],
        };
        let mut c = Chain::from_genesis_protocol(&g, 3);
        for h in 1..=30u64 {
            let nonce = c.state.acct(&user.address()).nonce;
            let tx = crate::chain::Tx::build(
                &user,
                TxKind::Transfer {
                    to: vals[(h % 4) as usize].address(),
                    amount: h,
                },
                10,
                nonce,
                CID,
            );
            let (b, _) = next(&c, &vals, &[tx], &[0, 1, 2, 3]);
            c.commit(b).unwrap();
        }
        (c.blocks.range(0, c.blocks.len()), vals)
    }

    fn open(d: &Path, g: &Block, role: Role) -> Store {
        Store::open(d, CID, g.header.hash(), Some(role), true).unwrap()
    }

    #[test]
    fn records_round_trip_and_every_flipped_byte_is_caught() {
        let (bs, _) = blocks();
        let r = record(&bs[5]);
        match read_rec(&mut &r[..]) {
            Rec::Ok(b, len) => {
                assert_eq!(b.header.hash(), bs[5].header.hash());
                assert_eq!(len as usize, r.len());
            }
            _ => panic!("good record refused"),
        }
        for i in 0..r.len() {
            let mut bad = r.clone();
            bad[i] ^= 0x01;
            assert!(
                !matches!(read_rec(&mut &bad[..]), Rec::Ok(..)),
                "flip at byte {i} of {} accepted",
                r.len()
            );
        }
        // every prefix is a torn write, never a good record and never "damage"
        for n in 1..r.len() {
            assert!(matches!(read_rec(&mut &r[..n]), Rec::Torn), "prefix {n}");
        }
        assert!(matches!(read_rec(&mut &[0u8; 300][..]), Rec::Torn), "zeros");
    }

    #[test]
    fn log_database_and_indexes() {
        let (bs, vals) = blocks();
        let d = tmp("log");
        let mut s = open(&d, &bs[0], Role::Rpc);
        s.seg_max = 20_000; // several segments
        // commit like the node: block h-1 into the log, block h as the tip
        for h in 1..bs.len() {
            let stored = if h >= 2 {
                let mut prev = bs[h - 1].clone();
                prev.votes = vec![];
                Some(((h - 1) as u64, s.append(&prev).unwrap()))
            } else {
                None
            };
            s.commit(&[Item {
                stored,
                block: &bs[h],
                receipts: &[],
                sent: &[],
            }])
            .unwrap();
        }
        assert!(s.segments().len() > 3, "{:?}", s.segments());
        assert_eq!(s.on_disk(), 29);
        assert_eq!(s.committed_height(), 30);
        let back = s.read_blocks(1, 30).unwrap();
        for (i, b) in back.iter().enumerate() {
            assert_eq!(b.header.hash(), bs[i + 1].header.hash());
        }
        assert!(
            s.read_blocks(1, 31).is_err(),
            "block 30 is the tip, not in the log"
        );
        assert_eq!(s.height_of(&bs[30].header.hash()), Some(30));
        // indexes
        let t = &bs[7].txs[0];
        assert_eq!(s.tx_loc(&t.id()), Some((7, 0)));
        assert_eq!(s.tx_count(), 30);
        let mine = s.addr_txs(&vals[1].address(), 100);
        assert!(
            !mine.is_empty() && mine.windows(2).all(|w| w[0] > w[1]),
            "newest first"
        );
        assert_eq!(s.recent_txs(3), vec![(30, 0), (29, 0), (28, 0)]);
        // the tail: nothing after the last referenced record
        let (tail, state, _) = s.scan_tail();
        assert!(tail.is_empty() && state == Tail::Clean);
        // a record appended but not committed (crash between the two) is found and verified
        let mut b30 = bs[30].clone();
        b30.votes = vec![];
        let l = s.append(&b30).unwrap();
        let (tail, state, end) = s.scan_tail();
        assert_eq!((tail.len(), state), (1, Tail::Clean));
        assert_eq!(tail[0].1, l);
        assert_eq!(end, (l.seg, l.end()));
        // torn write after it
        let p = segment_path(&d, l.seg);
        let rec = record(&bs[3]);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(&rec[..rec.len() / 3]).unwrap();
        drop(f);
        assert_eq!(s.scan_tail().1, Tail::Torn);
        // cut back to block 20: locations above it go, what is cut is handed over first
        let mut kept = 0u64;
        s.cut(
            (s.loc(20).unwrap().seg, s.loc(20).unwrap().end()),
            20,
            &mut |p, from| kept += fs::metadata(p).unwrap().len() - from,
        )
        .unwrap();
        assert!(kept > 0);
        assert_eq!(s.on_disk(), 20);
        assert_eq!(s.scan_tail().0.len(), 0);
        assert_eq!(s.read_blocks(1, 21).unwrap().len(), 20);
        // appending continues right after block 20
        let mut b21 = bs[21].clone();
        b21.votes = vec![];
        let l21 = s.append(&b21).unwrap();
        assert_eq!(s.scan_tail().0.len(), 1);
        s.add_locs(&[(21, l21)]).unwrap();
        assert_eq!(
            s.read_block(21).unwrap().header.hash(),
            bs[21].header.hash()
        );
        drop(s);
        // a second process cannot open the directory
        let a = open(&d, &bs[0], Role::Rpc);
        let e = Store::open(&d, CID, bs[0].header.hash(), None, true)
            .err()
            .unwrap();
        assert!(e.contains("in use"), "{e}");
        drop(a);
        // another chain, a newer format
        assert!(Store::open(&d, CID, [7; 32], None, true).is_err());
        let sf = StorageFile::read(&d).unwrap().unwrap();
        StorageFile {
            format: FORMAT_HELD + 1,
            ..sf.clone()
        }
        .write(&d)
        .unwrap();
        let e = Store::open(&d, CID, bs[0].header.hash(), None, true)
            .err()
            .unwrap();
        assert!(e.contains("format"), "{e}");
        sf.write(&d).unwrap();
        // switching to the validator role drops the indexes
        let v = open(&d, &bs[0], Role::Validator);
        assert_eq!(v.tx_loc(&t.id()), None);
        assert_eq!(v.index_height(), 0);
        assert_eq!(v.read_block(7).unwrap().header.hash(), bs[7].header.hash());
        drop(v);
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_legacy_directory_is_never_converted_silently() {
        let (bs, _) = blocks();
        let d = tmp("legacy");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("blocks.bin"), b"old").unwrap();
        let e = Store::open(&d, CID, bs[0].header.hash(), None, true)
            .err()
            .unwrap();
        assert!(e.contains("db migrate"), "{e}");
        assert_eq!(fs::read(d.join("blocks.bin")).unwrap(), b"old");
        assert!(!d.join("STORAGE").exists());
        fs::remove_dir_all(&d).ok();
    }
}
