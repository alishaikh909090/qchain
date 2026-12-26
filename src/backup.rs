//! Backups of a chain: every finalized block in one file, and a node directory made from it again
//! (`qchain db backup`, `check-backup`, `restore`; docs/STORAGE.md, "Backup and restore").
//!
//! A backup holds blocks and the genesis file. It holds no key and no `consensus.bin`: those belong to one
//! validator, and an old copy of what a validator signed is worse than none. It can be made while
//! the node runs: the block log only grows, and a record of it never changes.
//!
//! The file is not trusted. Its digest finds damage, not forgery: whoever changes the file can write a new
//! digest. A restore therefore executes every block from genesis, with every signature and certificate, as
//! a node does with blocks from strangers. What it does trust is the genesis, so that is compared with
//! the one in the directory, or its hash is shown to the operator.
//!
//! **A restored validator does not sign at once** (`Hold`). Its old votes are lost, and a second, different vote for
//! the same height is punished with the whole stake.

use crate::chain::{Block, Chain, genesis_from_bytes, state_root};
use crate::crypto::{Hash, de};
use crate::node::{now_ms_pub, read_record, scan_blocks, write_tip};
use crate::store::{Item, Role, StorageFile, Store, Tail};
use sha3::{Digest, Sha3_256};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

const MAGIC: &[u8; 8] = b"QCHAINBK";
const VERSION: u8 = 1;
/// Before each block, and before the end.
const BLOCK: u8 = b'B';
const END: u8 = b'E';
/// The same limit as for `genesis.bin`.
const MAX_GENESIS: usize = 16 << 20;

/// What a backup says about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    pub created_ms: u64,
    pub made_by: String,
    /// `genesis.bin`, byte for byte
    pub genesis: Vec<u8>,
}

/// What a complete, undamaged backup holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub blocks: u64,
    pub tip: Hash,
    pub tip_ms: u64,
    pub bytes: u64,
}

struct Hashing<T> {
    io: T,
    sum: Sha3_256,
    bytes: u64,
}
impl<T: Write> Hashing<T> {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.sum.update(b);
        self.bytes += b.len() as u64;
        self.io.write_all(b)
    }
}
impl<T: Read> Read for Hashing<T> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.io.read(b)?;
        self.sum.update(&b[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Writes a backup, block by block. Nothing counts before `finish`.
pub struct Writer<T: Write> {
    out: Hashing<T>,
    blocks: u64,
    tip: Hash,
    tip_ms: u64,
}

impl<T: Write> Writer<T> {
    pub fn new(io: T, head: &Head) -> std::io::Result<Writer<T>> {
        let mut out = Hashing {
            io,
            sum: Sha3_256::new(),
            bytes: 0,
        };
        let by = &head.made_by.as_bytes()[..head.made_by.len().min(255)];
        out.put(MAGIC)?;
        out.put(&[VERSION])?;
        out.put(&head.created_ms.to_be_bytes())?;
        out.put(&[by.len() as u8])?;
        out.put(by)?;
        out.put(&(head.genesis.len() as u32).to_be_bytes())?;
        out.put(&head.genesis)?;
        Ok(Writer {
            out,
            blocks: 0,
            tip: [0; 32],
            tip_ms: 0,
        })
    }

    pub fn block(&mut self, b: &Block) -> std::io::Result<()> {
        self.out.put(&[BLOCK])?;
        self.out.put(&crate::store::record(b))?;
        self.blocks += 1;
        self.tip = b.header.hash();
        self.tip_ms = b.header.time;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<(T, Summary)> {
        self.out.put(&[END])?;
        self.out.put(&self.blocks.to_be_bytes())?;
        self.out.put(&self.tip)?;
        let digest: Hash = self.out.sum.finalize().into();
        self.out.io.write_all(&digest)?;
        self.out.io.flush()?;
        let s = Summary {
            blocks: self.blocks,
            tip: self.tip,
            tip_ms: self.tip_ms,
            bytes: self.out.bytes + 32,
        };
        Ok((self.out.io, s))
    }
}

/// Reads a backup block by block. The blocks are only known to be complete once `next` gave `None`.
pub struct Reader<T: Read> {
    io: Hashing<T>,
    pub head: Head,
    genesis_hash: Hash,
    blocks: u64,
    tip: Hash,
    tip_ms: u64,
    /// the last block given had its own certificate (only the last of a backup has)
    certified: bool,
    pub summary: Option<Summary>,
}

impl<T: Read> Reader<T> {
    pub fn new(io: T) -> Result<Reader<T>, String> {
        let mut io = Hashing {
            io,
            sum: Sha3_256::new(),
            bytes: 0,
        };
        let short = |_| "not a qchain backup (too short)".to_string();
        let mut m = [0u8; 8];
        io.read_exact(&mut m).map_err(short)?;
        if &m != MAGIC {
            return Err("not a qchain backup".into());
        }
        let mut one = [0u8; 1];
        io.read_exact(&mut one).map_err(short)?;
        if one[0] != VERSION {
            return Err(format!(
                "backup format {} is not known to this version of qchain",
                one[0]
            ));
        }
        let mut ms = [0u8; 8];
        io.read_exact(&mut ms).map_err(short)?;
        io.read_exact(&mut one).map_err(short)?;
        let mut by = vec![0u8; one[0] as usize];
        io.read_exact(&mut by).map_err(short)?;
        let mut n = [0u8; 4];
        io.read_exact(&mut n).map_err(short)?;
        let n = u32::from_be_bytes(n) as usize;
        if n > MAX_GENESIS {
            return Err("the backup's genesis is larger than 16 MB".into());
        }
        // read as it comes: a length is only a claim
        let mut genesis = vec![];
        (&mut io)
            .take(n as u64)
            .read_to_end(&mut genesis)
            .map_err(|e| e.to_string())?;
        if genesis.len() != n {
            return Err("the backup ends inside its genesis".into());
        }
        let (g, protocol) =
            genesis_from_bytes(&genesis).ok_or("the backup's genesis cannot be read")?;
        if let Some(why) = g.problem() {
            return Err(format!("the backup's genesis is wrong: {why}"));
        }
        let genesis_hash = Chain::from_genesis_protocol(&g, protocol)
            .tip()
            .header
            .hash();
        Ok(Reader {
            io,
            head: Head {
                created_ms: u64::from_be_bytes(ms),
                made_by: String::from_utf8_lossy(&by).into_owned(),
                genesis,
            },
            genesis_hash,
            blocks: 0,
            tip: genesis_hash,
            tip_ms: 0,
            certified: false,
            summary: None,
        })
    }

    pub fn genesis_hash(&self) -> Hash {
        self.genesis_hash
    }

    /// The next block (heights 1, 2, …, each linked to the one before), or `None` at the end, when the number of
    /// blocks, the last hash and the digest of the whole file were right.
    #[allow(clippy::should_implement_trait)] // it can fail: not an iterator
    pub fn next(&mut self) -> Result<Option<Block>, String> {
        if self.summary.is_some() {
            return Ok(None);
        }
        let at = self.blocks + 1;
        let cut = |_| format!("the backup ends after block {}", at - 1);
        let mut kind = [0u8; 1];
        self.io.read_exact(&mut kind).map_err(cut)?;
        match kind[0] {
            BLOCK => {
                let (b, _) = crate::store::next_record(&mut self.io)
                    .map_err(|e| format!("block {at} of the backup is damaged: {e}"))?;
                if b.header.height != at || b.header.prev != self.tip {
                    return Err(format!(
                        "block {at} of the backup does not follow the one before"
                    ));
                }
                if self.certified {
                    return Err(format!("block {at} comes after the last one"));
                }
                self.certified = !b.votes.is_empty();
                self.blocks = at;
                self.tip = b.header.hash();
                self.tip_ms = b.header.time;
                Ok(Some(b))
            }
            END => {
                let mut n = [0u8; 8];
                let mut tip = [0u8; 32];
                self.io.read_exact(&mut n).map_err(cut)?;
                self.io.read_exact(&mut tip).map_err(cut)?;
                let digest: Hash = self.io.sum.clone().finalize().into();
                let mut said = [0u8; 32];
                self.io.read_exact(&mut said).map_err(cut)?;
                if digest != said {
                    return Err("the backup is damaged: its digest is wrong".into());
                }
                // without a block the writer puts zeros here: one content, one file
                let last = if self.blocks > 0 { self.tip } else { [0; 32] };
                if u64::from_be_bytes(n) != self.blocks || tip != last {
                    return Err("the backup is damaged: its end does not fit its blocks".into());
                }
                if self.blocks > 0 && !self.certified {
                    return Err("the last block of the backup has no certificate".into());
                }
                let mut more = [0u8; 1];
                if self.io.read(&mut more).map_err(|e| e.to_string())? != 0 {
                    return Err("there is something after the end of the backup".into());
                }
                self.summary = Some(Summary {
                    blocks: self.blocks,
                    tip: self.tip,
                    tip_ms: self.tip_ms,
                    bytes: self.io.bytes,
                });
                Ok(None)
            }
            _ => Err(format!("the backup is damaged after block {}", at - 1)),
        }
    }
}

type FileReader = Reader<BufReader<File>>;
fn open(file: &Path) -> Result<FileReader, String> {
    let f = File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Reader::new(BufReader::with_capacity(1 << 20, f))
}

fn node_dir(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("node-{key}"))
}

fn utc(ms: u64) -> String {
    // days since 1970 to a date (Howard Hinnant's civil_from_days)
    let s = ms / 1000;
    let z = (s / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{:02} {:02}:{:02} UTC",
        doy - (153 * mp + 2) / 5 + 1,
        s / 3600 % 24,
        s / 60 % 60
    )
}

fn mb(b: u64) -> f64 {
    b as f64 / 1e6
}

/// Give every finalized block of a node directory to `f`, in order, without votes but for the last one, which has
/// its certificate. Works on a running node: then the newest two blocks are not included, because the
/// certificate of a block in the log is in the block after it.
fn stream(
    data: &Path,
    genesis: Hash,
    stopped: bool,
    f: &mut dyn FnMut(&Block) -> Result<(), String>,
) -> Result<(), String> {
    // the two newest blocks seen
    let mut a: Option<Block> = None;
    let mut b: Option<Block> = None;
    let mut n = 0u64;
    let mut err = None;
    let mut take = |x: Block| -> bool {
        n = x.header.height;
        if let Some(mut old) = a.take() {
            old.votes = vec![];
            if let Err(e) = f(&old) {
                err = Some(e);
                return false;
            }
        }
        a = b.take();
        b = Some(x);
        true
    };
    if data.join("blocks").exists() {
        let first = crate::store::segments(data).first().copied().unwrap_or(0);
        let (tail, _) =
            crate::store::scan_log(data, (first, 0, Some(genesis)), 1, &mut |x, _| take(x));
        if let Some(e) = err {
            return Err(e);
        }
        // the end of a running node's log can be a record that is being written
        if tail == Tail::Damaged {
            return Err(format!(
                "the block log is damaged after block {n}. Nothing was backed up. See `qchain db verify`; a \
                 start with --repair-store gets the damaged blocks from other nodes again"
            ));
        }
    } else {
        // v0.20 and older: blocks.bin
        let legacy = data.join("blocks.bin");
        let (recs, damaged) = scan_blocks(&legacy);
        if damaged {
            return Err(format!("blocks.bin is damaged after block {}", recs.len()));
        }
        let mut r = BufReader::new(File::open(&legacy).map_err(|e| format!("blocks.bin: {e}"))?);
        let mut prev = genesis;
        for i in 0..recs.len() {
            let x: Block = read_record(&mut r)
                .and_then(|raw| de(&raw))
                .ok_or("blocks.bin ended early")?;
            if x.header.prev != prev {
                return Err(format!("block {} does not follow the one before", i + 1));
            }
            prev = x.header.hash();
            if !take(x) {
                break;
            }
        }
        if let Some(e) = err {
            return Err(e);
        }
    }
    let tip = (stopped.then(|| fs::read(data.join("tip.bin")).ok()))
        .flatten()
        .and_then(|x| de::<Block>(&x))
        .filter(|t| !t.votes.is_empty());
    let last = b.as_ref().map(|x| (x.header.height, x.header.hash()));
    match (tip, last) {
        // the usual end: tip.bin follows the log (or is the only block)
        (Some(t), Some((h, hash))) if t.header.height == h + 1 && t.header.prev == hash => {
            for mut x in [a, b].into_iter().flatten() {
                x.votes = vec![];
                f(&x)?;
            }
            f(&t)
        }
        (Some(t), None) if t.header.height == 1 && t.header.prev == genesis => f(&t),
        // stopped between two writes: the newest block of the log is tip.bin
        (Some(t), Some((_, hash))) if t.header.hash() == hash => {
            if let Some(mut x) = a {
                x.votes = vec![];
                f(&x)?;
            }
            f(&t)
        }
        // running, or no usable tip.bin: end with the block whose certificate the newest one carries
        _ => match (a, b) {
            (Some(mut x), Some(next)) => {
                x.votes = next.last_commit;
                f(&x)
            }
            _ => Err("no block with its certificate is stored here yet".into()),
        },
    }
}

/// Write every finalized block of `node-<key>` to `out`. Never overwrites a file; the file has its name only
/// once it is complete, synced and read back.
pub fn backup(dir: &Path, key: &str, out: &Path) -> Result<(), String> {
    let t0 = Instant::now();
    let data = node_dir(dir, key);
    if !data.is_dir() {
        return Err(format!("{} does not exist", data.display()));
    }
    if out.exists() {
        return Err(format!(
            "{} exists already; a backup never overwrites a file",
            out.display()
        ));
    }
    let genesis = fs::read(dir.join("genesis.bin")).map_err(|e| format!("genesis.bin: {e}"))?;
    let (g, protocol) = genesis_from_bytes(&genesis).ok_or("genesis.bin cannot be read")?;
    let genesis_hash = Chain::from_genesis_protocol(&g, protocol)
        .tip()
        .header
        .hash();
    let legacy = !data.join("blocks").exists();
    if let Ok(Some(sf)) = StorageFile::read(&data)
        && (sf.chain_id != g.chain_id || sf.genesis != genesis_hash)
    {
        return Err("this node directory belongs to another chain (STORAGE)".into());
    }
    // with the lock no node can start meanwhile, and tip.bin is not replaced while it is read. A v0.20
    // directory has no lock and is left as it is
    let lock = (!legacy).then(|| crate::store::lock(&data));
    let stopped = !matches!(lock, Some(Err(_)));
    if !stopped {
        println!(
            "{} is in use by a node: the backup ends a block or two before its newest one",
            data.display()
        );
    }
    let size: u64 = if legacy {
        fs::metadata(data.join("blocks.bin")).map_or(0, |m| m.len())
    } else {
        crate::store::segments(&data)
            .into_iter()
            .map(|s| fs::metadata(crate::store::segment_path(&data, s)).map_or(0, |m| m.len()))
            .sum()
    };
    let at = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if let Some(free) = crate::space::free(&at)
        && free < size + (64 << 20)
    {
        return Err(format!(
            "not enough space in {}: the backup needs about {:.0} MB, {:.0} MB are free",
            at.display(),
            mb(size),
            mb(free)
        ));
    }
    let tmp = PathBuf::from(format!("{}.part-{}", out.display(), std::process::id()));
    let made = (|| {
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        let head = Head {
            created_ms: now_ms_pub(),
            made_by: format!("qchain {}", env!("CARGO_PKG_VERSION")),
            genesis,
        };
        let w = |e: std::io::Error| format!("writing the backup: {e}");
        let mut to = Writer::new(BufWriter::with_capacity(1 << 20, file), &head).map_err(w)?;
        stream(&data, genesis_hash, stopped, &mut |b| {
            to.block(b).map_err(w)
        })?;
        let (io, s) = to.finish().map_err(w)?;
        let file = io.into_inner().map_err(|e| w(e.into_error()))?;
        file.sync_all().map_err(w)?;
        drop(file);
        // read it back from the file, as a restore will
        let mut r = open(&tmp)?;
        while r.next()?.is_some() {}
        if r.summary.as_ref() != Some(&s) {
            return Err("the backup reads back differently".to_string());
        }
        // hard_link would refuse an existing name, but not every disk (exFAT) has links
        if out.exists() {
            return Err(format!("{} was made meanwhile", out.display()));
        }
        fs::rename(&tmp, out).map_err(w)?;
        crate::store::sync_dir(&at).map_err(w)?;
        Ok(s)
    })();
    match made {
        Ok(s) => {
            println!(
                "backup of chain {}: {} blocks, to block {} of {}, {:.1} MB, written and read back in {:.1} s",
                g.chain_id,
                s.blocks,
                hex::encode(s.tip),
                utc(s.tip_ms),
                mb(s.bytes),
                t0.elapsed().as_secs_f64()
            );
            println!("file: {}", out.display());
            println!(
                "It holds no keys. Keep keys/{key}.seed (encrypted) and its passphrase separately: without them \
                 this backup gives back the chain, not the validator."
            );
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp); // our own unfinished file
            Err(e)
        }
    }
}

/// Executed blocks are not read again.
struct Gone;
impl crate::blocklog::BlockReader for Gone {
    fn read_range(&self, _: usize, _: usize) -> std::io::Result<Vec<Block>> {
        Err(std::io::Error::other("not kept"))
    }
}

/// Read a backup file completely; with `deep`, also execute every block from its genesis.
pub fn check(file: &Path, deep: bool) -> Result<(), String> {
    let t0 = Instant::now();
    let mut r = open(file)?;
    let (g, protocol) = genesis_from_bytes(&r.head.genesis).ok_or("genesis")?;
    println!(
        "backup made {} by {}; chain {}, protocol {protocol}, genesis {}",
        utc(r.head.created_ms),
        r.head
            .made_by
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>(),
        g.chain_id,
        hex::encode(r.genesis_hash())
    );
    if deep {
        let mut chain = Chain::from_genesis_protocol(&g, protocol);
        chain
            .blocks
            .attach_disk(Arc::new(Gone), 0, crate::node::BLOCK_CACHE_MB << 20);
        execute(&mut r, &mut chain, &mut |c, b| {
            c.blocks.note_written(b.header.height as usize);
            Ok(())
        })?;
        println!(
            "executed every block from genesis: signatures, certificates and state roots are right; state root {}",
            hex::encode(state_root(&chain.state))
        );
    } else {
        while r.next()?.is_some() {}
    }
    let s = r.summary.expect("read to the end");
    println!(
        "{} blocks, to block {} of {}; checksums, links and the digest are right ({:.1} MB, {:.1} s)",
        s.blocks,
        hex::encode(s.tip),
        utc(s.tip_ms),
        mb(s.bytes),
        t0.elapsed().as_secs_f64()
    );
    if !deep {
        println!("--deep would also execute the blocks and check every signature");
    }
    Ok(())
}

/// Commit every block of `r` to `chain`, each with its certificate, calling `done` after each with the block as it was
/// executed.
fn execute<T: Read>(
    r: &mut Reader<T>,
    chain: &mut Chain,
    done: &mut dyn FnMut(&mut Chain, &Block) -> Result<(), String>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut next = r.next()?;
    while let Some(mut b) = next {
        next = r.next()?;
        if b.votes.is_empty()
            && let Some(n) = &next
        {
            b.votes = n.last_commit.clone();
        }
        let h = b.header.height;
        chain
            .commit(b.clone())
            .map_err(|e| {
                // transaction ids changed in v0.15, and with them the root over them, without a new protocol number
                let old = chain.state.protocol == 1 && matches!(e, crate::chain::Reject::BadTxRoot);
                format!(
                    "block {h} of the backup is not valid ({e:?}){}",
                    if old {
                        ". If this chain was made before v0.15, that is why: no version since can execute it, so it cannot \
                         be restored either. Keep its folder and the version that made it"
                    } else {
                        ""
                    }
                )
            })?;
        done(chain, &b)?;
        if h % 10_000 == 0 {
            println!("  {h} blocks, {:.1} s", t0.elapsed().as_secs_f64());
        }
    }
    Ok(())
}

/// Make `node-<key>` from a backup. Every block is executed first; the directory appears only when all of it is right.
pub fn restore(
    file: &Path,
    dir: &Path,
    key: &str,
    role: Role,
    sign_at_once: bool,
) -> Result<(), String> {
    let t0 = Instant::now();
    let data = node_dir(dir, key);
    if fs::read_dir(&data).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} is not empty. A restore never replaces a node directory: move it away first, and keep it (its \
             consensus.bin says what this validator signed)",
            data.display()
        ));
    }
    let unfinished = format!("node-{key}.restoring-");
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&unfinished) {
            println!(
                "note: {} is left from a restore that was interrupted; it can be deleted",
                e.path().display()
            );
        }
    }
    // all of it, before anything is made: a damaged file is found in seconds
    let mut r = open(file)?;
    while r.next()?.is_some() {}
    let whole = r.summary.clone().expect("read to the end");
    if whole.blocks == 0 {
        return Err("the backup holds no block".into());
    }
    let gpath = dir.join("genesis.bin");
    match fs::read(&gpath) {
        Ok(g) if g == r.head.genesis => {}
        Ok(_) => {
            return Err(format!(
                "the backup is of another chain: its genesis is not {}",
                gpath.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let tmp = dir.join("genesis.tmp");
            File::create(&tmp)
                .and_then(|mut f| f.write_all(&r.head.genesis).and_then(|_| f.sync_all()))
                .and_then(|_| fs::rename(&tmp, &gpath))
                .map_err(|e| format!("genesis.bin: {e}"))?;
            println!(
                "genesis.bin was not here and was taken from the backup. Everything rests on it: compare its \
                 hash with one you got elsewhere (another node's, or a published one).\n  genesis {}",
                hex::encode(r.genesis_hash())
            );
        }
        Err(e) => return Err(format!("genesis.bin: {e}")),
    }
    if let Some(free) = crate::space::free(dir)
        && free < whole.bytes + whole.bytes / 2
    {
        return Err(format!(
            "not enough space in {}: about {:.0} MB are needed, {:.0} MB are free",
            dir.display(),
            mb(whole.bytes + whole.bytes / 2),
            mb(free)
        ));
    }
    let made = dir.join(format!("node-{key}.restoring-{}", now_ms_pub()));
    println!(
        "restoring {} blocks into {}; executing each of them",
        whole.blocks,
        data.display()
    );
    let mut chain = crate::dbtool::fresh_chain(dir)?;
    let sf = StorageFile {
        format: crate::store::FORMAT,
        chain_id: chain.chain_id,
        genesis: chain.tip().header.hash(),
        role,
        created_by: env!("CARGO_PKG_VERSION").into(),
    };
    let build = |chain: &mut Chain| -> Result<Hash, String> {
        let mut r = open(file)?;
        let store = Arc::new(Store::create_unfinished(&made, &sf)?);
        chain
            .blocks
            .attach_disk(store.clone(), 0, crate::node::BLOCK_CACHE_MB << 20);
        // (location in the log, block, receipts) waiting for the database
        type Done = (Option<(u64, crate::store::Loc)>, Block, crate::chain::Ran);
        let mut done: Vec<Done> = vec![];
        let mut held = 0usize;
        let flush = |done: &mut Vec<Done>, chain: &mut Chain| -> Result<(), String> {
            let items: Vec<Item> = done
                .iter()
                .map(|(s, b, r)| Item {
                    stored: *s,
                    block: b,
                    receipts: &r.0,
                    sent: &r.1,
                })
                .collect();
            store.commit(&items).map_err(|e| e.to_string())?;
            for (s, _, _) in done.iter() {
                if let Some((h, _)) = s {
                    chain.blocks.note_written(*h as usize);
                }
            }
            done.clear();
            Ok(())
        };
        execute(&mut r, chain, &mut |chain, b| {
            let h = b.header.height;
            // the last block is the tip: it goes to tip.bin, with its votes
            let loc = if h < whole.blocks {
                let mut plain = b.clone();
                plain.votes = vec![];
                Some((h, store.append(&plain).map_err(|e| e.to_string())?))
            } else {
                None
            };
            held += crate::blocklog::heap_bytes(b);
            done.push((loc, b.clone(), chain.state.v3.ran()));
            if done.len() >= 64 || held >= 16 << 20 {
                flush(&mut done, chain)?;
                held = 0;
            }
            Ok(())
        })?;
        flush(&mut done, chain)?;
        // the same file as the one read first
        if r.summary.as_ref() != Some(&whole) || chain.height() != whole.blocks {
            return Err("the backup changed while it was read".into());
        }
        let root = state_root(&chain.state);
        if chain.tip().header.hash() != whole.tip || root != chain.tip().header.state_root {
            return Err("the restored chain does not end as the backup says".into());
        }
        write_tip(&made, chain.tip()).map_err(|e| format!("tip.bin: {e}"))?;
        store.finish(&sf).map_err(|e| format!("STORAGE: {e}"))?;
        if !sign_at_once {
            // a crash before this leaves a directory that has no node's name yet
            Hold::write(&made, now_ms_pub().max(whole.tip_ms), whole.blocks)
                .map_err(|e| format!("{}: {e}", Hold::FILE))?;
        }
        Ok(root)
    };
    let built = build(&mut chain);
    drop(chain); // closes the store: Windows does not rename a directory with open files
    let root = match built {
        Ok(r) => r,
        Err(e) => {
            // what this run made itself; never the directory of a node
            let _ = fs::remove_dir_all(&made);
            return Err(e);
        }
    };
    let _ = fs::remove_dir(&data); // only if empty (checked above)
    fs::rename(&made, &data).map_err(|e| {
        format!(
            "the restored directory is ready in {} but could not get its name: {e}",
            made.display()
        )
    })?;
    crate::store::sync_dir(dir).map_err(|e| e.to_string())?;
    println!(
        "restored {}: {} blocks, tip {} at height {}, state root {}, role {}, {:.1} s",
        data.display(),
        whole.blocks,
        hex::encode(whole.tip),
        whole.blocks,
        hex::encode(root),
        role.name(),
        t0.elapsed().as_secs_f64()
    );
    if sign_at_once {
        println!(
            "WARNING: --sign-at-once: if keys/{key}.seed is a validator's and it signed anything after block {}, it can \
             sign those heights a second time. Whoever kept the old votes can have its whole stake burned.",
            whole.blocks
        );
    } else {
        println!(
            "If keys/{key}.seed is a validator's: the node follows the chain but signs nothing until the network has \
             finalized a block made after this moment. The old node with this key must be off, for good."
        );
    }
    Ok(())
}

/// A validator restored from a backup has forgotten what it signed. It could have signed for any height up to
/// the one after the newest final block of the time it stopped. A second, different signature for a height costs the
/// whole stake.
///
/// So it signs nothing until it has seen a final block whose time is later than the restore, by more than
/// clocks may differ. Why that is enough: a vote for height `h` is signed when block `h-1` is final. The old
/// votes were made before the restore, so the time in block `h-1` is not later than the restore plus the clock
/// difference validators accept. A final block with a later time is therefore a later block, of height `h`
/// or more, and the first height signed after it is above `h`.
///
/// It needs the old node to be off, and a clock here that is not slow. Both are watched. A slow clock shows: the
/// chain's blocks are then ahead of it. A second node with this key shows as well: its signatures for blocks made after
/// the restore are not this node's (`from_elsewhere`). Either moves the hold on instead of ending it. So that there is
/// time to see them, the block before the one that ends it must be from after the restore too.
///
/// If too many validators are restored at once, no block is finalized without them and all of them wait.
/// `--sign-at-once` is for that case: a whole network taken back to a backup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hold {
    pub restored_ms: u64,
    pub height: u64,
}

/// What a final block means for a [`Hold`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Wait,
    ClockSlow,
    End,
}

impl Hold {
    pub const FILE: &'static str = "RESTORED";
    /// Validators vote for a block at most 15 s ahead of their clock (`node.rs`), and this clock may be 15 s slow
    /// before `on_block` sees it.
    const MARGIN_MS: u64 = 2 * crate::node::MAX_CLOCK_DRIFT_MS;

    fn write(data: &Path, restored_ms: u64, height: u64) -> std::io::Result<()> {
        let tmp = data.join("RESTORED.tmp");
        let text = format!(
            "restored_ms={restored_ms}\nheight={height}\n\
             # This node was restored from a backup. It signs nothing until it has seen a final block made after\n\
             # that moment; then it removes this file by itself. Do not remove it by hand: the validator could\n\
             # sign a height twice and lose its whole stake (docs/STORAGE.md, \"Backup and restore\").\n"
        );
        File::create(&tmp)
            .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))?;
        fs::rename(&tmp, data.join(Hold::FILE))?;
        crate::store::sync_dir(data)?;
        Hold::bar_older_versions(data, true)
    }

    /// Older versions know nothing of a hold and would sign. v0.21 to v0.23 refuse a STORAGE format above their own; v0.20
    /// and before do not look at STORAGE and would start an empty chain, but stop at a `blocks.bin` they cannot open.
    fn bar_older_versions(data: &Path, on: bool) -> std::io::Result<()> {
        let want = if on {
            crate::store::FORMAT_HELD
        } else {
            crate::store::FORMAT
        };
        if let Some(sf) = StorageFile::read(data).map_err(std::io::Error::other)?
            && sf.format != want
        {
            StorageFile { format: want, ..sf }.write(data)?;
        }
        let stop = data.join("blocks.bin");
        if on && !stop.exists() {
            fs::create_dir(&stop)?;
        } else if !on && stop.is_dir() {
            fs::remove_dir(&stop)?;
        }
        crate::store::sync_dir(data)
    }

    /// The hold on this directory, if there is one. An unreadable one is an error: it must not be taken for none.
    pub fn read(data: &Path) -> Result<Option<Hold>, String> {
        let t = match fs::read_to_string(data.join(Hold::FILE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            r => r.map_err(|e| format!("{}: {e}", Hold::FILE))?,
        };
        let get = |k: &str| {
            t.lines()
                .find_map(|l| l.strip_prefix(k)?.strip_prefix('=')?.trim().parse().ok())
                .ok_or_else(|| format!("{} is damaged ({k})", Hold::FILE))
        };
        Ok(Some(Hold {
            restored_ms: get("restored_ms")?,
            height: get("height")?,
        }))
    }

    /// This node's own key has signed for block `h` or for the one after it, `block_ms` being the time in block `h`, and this
    /// node, which signs nothing, did not do it. Was that after the restore? Then another node runs with this key.
    pub fn from_elsewhere(&self, block_ms: u64) -> bool {
        block_ms
            > self
                .restored_ms
                .saturating_add(crate::node::MAX_CLOCK_DRIFT_MS)
    }

    /// Another node with this key is at work: start waiting again from this block.
    pub fn again(&mut self, block_ms: u64) {
        self.restored_ms = self.restored_ms.max(block_ms);
    }

    /// A block is final. `block_ms` is the time in its header, `before_ms` that of the block before it, `now_ms` this
    /// computer's clock.
    pub fn on_block(&mut self, before_ms: u64, block_ms: u64, now_ms: u64) -> Step {
        if block_ms > now_ms.saturating_add(crate::node::MAX_CLOCK_DRIFT_MS) {
            // the clock is slow, so it was slow at the restore as well, and the restore was later than it said
            self.restored_ms = self.restored_ms.max(block_ms);
            return Step::ClockSlow;
        }
        if block_ms > self.restored_ms.saturating_add(Hold::MARGIN_MS)
            && self.from_elsewhere(before_ms)
        {
            Step::End
        } else {
            Step::Wait
        }
    }

    /// Keep a hold that was moved on.
    pub fn save(&self, data: &Path) -> std::io::Result<()> {
        Hold::write(data, self.restored_ms, self.height)
    }

    /// Take the hold away, durably, before anything is signed.
    pub fn end(data: &Path) -> std::io::Result<()> {
        Hold::bar_older_versions(data, false)?;
        fs::remove_file(data.join(Hold::FILE))?;
        crate::store::sync_dir(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{Genesis, Tx, TxKind, genesis_to_bytes};
    use crate::crypto::Keypair;
    use crate::demo::{CID, next};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("qchain-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// `dir` with genesis.bin and `node-a` holding `n` blocks as a stopped node leaves them; the chain.
    fn node(dir: &Path, protocol: u32, n: u64) -> Chain {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let user = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![(user.address(), 1_000_000)],
        };
        fs::write(dir.join("genesis.bin"), genesis_to_bytes(&g, protocol)).unwrap();
        let mut c = Chain::from_genesis_protocol(&g, protocol);
        let data = node_dir(dir, "a");
        let sf = StorageFile {
            format: crate::store::FORMAT,
            chain_id: CID,
            genesis: c.tip().header.hash(),
            role: Role::Rpc,
            created_by: "test".into(),
        };
        let store = Store::create_unfinished(&data, &sf).unwrap();
        for h in 1..=n {
            let kind = TxKind::Transfer {
                to: vals[0].address(),
                amount: h,
            };
            let tx = Tx::build(&user, kind, 10, h - 1, CID);
            let (b, d) = next(&c, &vals, &[tx], &[0, 1, 2, 3]);
            assert!(d.is_empty(), "{d:?}");
            c.commit(b.clone()).unwrap();
            let stored = (h > 1).then(|| {
                let p = c.blocks.get_ref(h as usize - 1).unwrap();
                (h - 1, store.append(p).unwrap())
            });
            write_tip(&data, &b).unwrap();
            store
                .commit(&[Item {
                    stored,
                    block: &b,
                    receipts: &[],
                    sent: &[],
                }])
                .unwrap();
        }
        store.finish(&sf).unwrap();
        c
    }

    fn read(bytes: &[u8]) -> Result<(Vec<Block>, Summary), String> {
        let mut r = Reader::new(bytes)?;
        let mut v = vec![];
        while let Some(b) = r.next()? {
            v.push(b);
        }
        Ok((v, r.summary.unwrap()))
    }

    /// Backup, check, restore: the same blocks, state and indexes; the validator is held back.
    #[test]
    fn a_chain_comes_back_from_its_backup() {
        for p in [1, 2, 3] {
            let d = tmp(&format!("round{p}"));
            let c = node(&d, p, 12);
            let f = d.join("chain.qbak");
            backup(&d, "a", &f).unwrap();
            assert!(
                backup(&d, "a", &f)
                    .unwrap_err()
                    .contains("never overwrites")
            );
            check(&f, false).unwrap();
            check(&f, true).unwrap();
            let e = restore(&f, &d, "a", Role::Rpc, false).unwrap_err();
            assert!(e.contains("is not empty"), "{e}");
            // into an empty place, without a genesis file
            let to = d.join("new");
            restore(&f, &to, "b", Role::Rpc, false).unwrap();
            assert_eq!(
                fs::read(to.join("genesis.bin")).unwrap(),
                fs::read(d.join("genesis.bin")).unwrap()
            );
            assert_eq!(crate::dbtool::verify(&to, "b", true).unwrap(), 0);
            let g = c.blocks.get(0).unwrap().header.hash();
            let (old, new) = (node_dir(&d, "a"), node_dir(&to, "b"));
            {
                let s = Store::open(&new, CID, g, None, false).unwrap();
                assert_eq!((s.on_disk(), s.committed_height()), (11, 12));
                assert_eq!((s.index_height(), s.tx_count()), (12, 12));
            }
            // byte for byte what the node had written
            let log = |x: &Path| fs::read(crate::store::segment_path(x, 0)).unwrap();
            assert_eq!(log(&old), log(&new));
            assert_eq!(
                fs::read(old.join("tip.bin")).unwrap(),
                fs::read(new.join("tip.bin")).unwrap()
            );
            let hold = Hold::read(&new).unwrap().expect("a restored node waits");
            // versions that know no hold: v0.21 to v0.23 see a newer format, older ones a blocks.bin that is no file
            let format = |d: &Path| StorageFile::read(d).unwrap().unwrap().format;
            assert_eq!(format(&new), crate::store::FORMAT_HELD);
            assert!(new.join("blocks.bin").is_dir());
            assert_eq!(hold.height, 12);
            assert_eq!(Hold::read(&old), Ok(None));
            Hold::end(&new).unwrap();
            assert_eq!(Hold::read(&new), Ok(None));
            assert_eq!(format(&new), crate::store::FORMAT);
            assert!(!new.join("blocks.bin").exists());
            let at_once = d.join("whole-network");
            restore(&f, &at_once, "b", Role::Validator, true).unwrap();
            assert_eq!(Hold::read(&node_dir(&at_once, "b")), Ok(None));
            // no unfinished directory is left
            for x in [&d, &to, &at_once] {
                for e in fs::read_dir(x).unwrap().flatten() {
                    let n = e.file_name().into_string().unwrap();
                    assert!(!n.contains("restoring") && !n.contains(".part"), "{n}");
                }
            }
            let _ = fs::remove_dir_all(&d);
        }
    }

    /// While a node runs (it holds the lock) the backup ends with the newest block whose certificate is in the
    /// log, also when the last record is only half written.
    #[test]
    fn a_running_node_can_be_backed_up() {
        let d = tmp("running");
        let c = node(&d, 3, 12);
        let data = node_dir(&d, "a");
        let _node = crate::store::lock(&data).unwrap();
        let seg = crate::store::segment_path(&data, 0);
        let half = crate::store::record(c.tip());
        let mut log = fs::read(&seg).unwrap();
        for (name, extra) in [("whole", 0), ("half", half.len() / 2), ("few", 3)] {
            let len = log.len();
            log.extend_from_slice(&half[..extra]);
            fs::write(&seg, &log).unwrap();
            log.truncate(len);
            let f = d.join(name);
            backup(&d, "a", &f).unwrap();
            check(&f, true).unwrap();
            let (v, s) = read(&fs::read(&f).unwrap()).unwrap();
            assert_eq!(
                (s.blocks, v.len()),
                (10, 10),
                "11 in the log, the last lacks votes"
            );
            assert_eq!(s.tip, c.blocks.get(10).unwrap().header.hash());
            assert!(!v[9].votes.is_empty() && v[..9].iter().all(|b| b.votes.is_empty()));
        }
        // damage is not taken for the end
        log[2000] ^= 1;
        fs::write(&seg, &log).unwrap();
        let f = d.join("damaged");
        let e = backup(&d, "a", &f).unwrap_err();
        assert!(e.contains("damaged after block 0"), "{e}");
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// The layout of v0.20 and older (blocks.bin) can be backed up as it is, and comes back in the new layout.
    #[test]
    fn a_v0_20_directory_can_be_backed_up() {
        let d = tmp("legacy");
        let c = node(&d, 2, 9);
        let data = node_dir(&d, "a");
        let old = d.join("node-old");
        fs::create_dir_all(&old).unwrap();
        let mut f = File::create(old.join("blocks.bin")).unwrap();
        for h in 1..9 {
            let b = c.blocks.get(h).unwrap();
            crate::node::append_record(&mut f, &crate::codec::to_vec(&b).unwrap()).unwrap();
        }
        fs::copy(data.join("tip.bin"), old.join("tip.bin")).unwrap();
        let files = || {
            let mut v: Vec<_> = fs::read_dir(&old)
                .unwrap()
                .flatten()
                .map(|e| (e.file_name(), fs::read(e.path()).unwrap()))
                .collect();
            v.sort();
            v
        };
        let before = files();
        let (a, b) = (d.join("new.qbak"), d.join("old.qbak"));
        backup(&d, "a", &a).unwrap();
        backup(&d, "old", &b).unwrap();
        assert_eq!(files(), before, "the old directory is only read");
        let (x, y) = (fs::read(&a).unwrap(), fs::read(&b).unwrap());
        let ((x, sx), (y, sy)) = (read(&x).unwrap(), read(&y).unwrap());
        assert_eq!((sx.blocks, sx.tip), (9, c.tip().header.hash()));
        assert_eq!(sx.tip, sy.tip);
        let enc = |v: &Vec<Block>| crate::codec::to_vec(v).unwrap();
        assert_eq!(enc(&x), enc(&y), "the same blocks from both layouts");
        let to = d.join("to");
        restore(&b, &to, "z", Role::Rpc, false).unwrap();
        assert_eq!(crate::dbtool::verify(&to, "z", true).unwrap(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    /// No changed, cut or lengthened file is taken for a backup, and a restore of one leaves nothing behind.
    #[test]
    fn damage_anywhere_is_found() {
        let d = tmp("damage");
        node(&d, 3, 4);
        let f = d.join("b");
        backup(&d, "a", &f).unwrap();
        let good = fs::read(&f).unwrap();
        assert!(read(&good).is_ok());
        // every byte of the start and the end, and one in 97 between them
        let head = 8 + 1 + 8 + 1 + 13 + 4;
        let n = good.len();
        for i in (0..n).filter(|i| *i < head || *i > n - 80 || i % 97 == 0) {
            let mut x = good.clone();
            x[i] ^= 1 << (i % 8);
            assert!(read(&x).is_err(), "byte {i} of {n} changed: ACCEPTED");
            assert!(read(&good[..i]).is_err(), "cut to {i} bytes: ACCEPTED");
        }
        let mut x = good.clone();
        x.push(0);
        assert!(read(&x).unwrap_err().contains("after the end"));
        x.truncate(n / 2);
        fs::write(&f, &x).unwrap();
        let to = d.join("new");
        assert!(restore(&f, &to, "b", Role::Rpc, false).is_err());
        assert!(!to.exists(), "nothing is made from a damaged file");
        let _ = fs::remove_dir_all(&d);
    }

    /// Someone who writes a new digest gets past the first look, not past the execution of the blocks.
    #[test]
    fn a_forged_backup_is_refused() {
        let d = tmp("forged");
        node(&d, 3, 8);
        let f = d.join("b");
        backup(&d, "a", &f).unwrap();
        let good = fs::read(&f).unwrap();
        let r = Reader::new(&good[..]).unwrap();
        let (blocks, _) = read(&good).unwrap();
        // write `blocks` again after `change`, each linked to the one before
        let forge = |name: &str, change: &dyn Fn(&mut Vec<Block>)| {
            let mut v = blocks.clone();
            change(&mut v);
            let mut prev = r.genesis_hash();
            let mut w = Writer::new(vec![], &r.head).unwrap();
            for b in &mut v {
                b.header.prev = prev;
                prev = b.header.hash();
                w.block(b).unwrap();
            }
            let (bytes, _) = w.finish().unwrap();
            assert!(
                read(&bytes).is_ok(),
                "{name}: the test needs a well-formed file"
            );
            let f = d.join(name);
            fs::write(&f, bytes).unwrap();
            let e = check(&f, true).expect_err(name);
            assert!(e.contains("is not valid"), "{name}: {e}");
            let to = d.join(format!("{name}-dir"));
            let e = restore(&f, &to, "b", Role::Rpc, false).expect_err(name);
            assert!(e.contains("is not valid"), "{name}: {e}");
            assert!(!node_dir(&to, "b").exists(), "{name}");
            assert_eq!(fs::read_dir(&to).unwrap().count(), 1, "only genesis.bin");
        };
        forge("time", &|v| v[4].header.time += 1);
        forge("no transactions", &|v| v[4].txs.clear());
        forge("another state root", &|v| v[4].header.state_root = [7; 32]);
        forge("fewer votes", &|v| {
            v[7].votes.truncate(2);
        });
        forge("a stranger's vote", &|v| {
            v[7].votes[0].validator = [9; 32];
            v[7].votes[1].validator = [8; 32];
        });
        // a block's certificate without enough votes
        forge("fewer votes inside", &|v| v[5].last_commit.truncate(1));
        // another chain's backup
        let other = tmp("forged-other");
        node(&other, 3, 3);
        let e = restore(&f, &other, "b", Role::Rpc, false).unwrap_err();
        assert!(e.contains("of another chain"), "{e}");
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&other);
    }

    /// Not a test of its own: writes a backup file of `BIG_MB` megabytes of real transfers for `tests/backup_big.sh`.
    #[test]
    #[ignore]
    fn make_a_big_backup() {
        let out = PathBuf::from(std::env::var("BIG_OUT").expect("BIG_OUT"));
        let want: u64 = std::env::var("BIG_MB").expect("BIG_MB").parse().unwrap();
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let users: Vec<Keypair> = (0..200).map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: users.iter().map(|u| (u.address(), 1_000_000_000)).collect(),
        };
        let mut c = Chain::from_genesis_protocol(&g, 3);
        c.blocks
            .attach_disk(Arc::new(Gone), 0, crate::node::BLOCK_CACHE_MB << 20);
        let head = Head {
            created_ms: now_ms_pub(),
            made_by: "a test".into(),
            genesis: genesis_to_bytes(&g, 3),
        };
        let io = BufWriter::with_capacity(1 << 20, File::create(&out).unwrap());
        let mut w = Writer::new(io, &head).unwrap();
        let mut last: Option<Block> = None;
        let mut nonce = 0;
        while w.out.bytes < want << 20 {
            let to = vals[0].address();
            // five transfers of each user, signed on all cores
            let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
            let sign = |u: &Keypair, k: u64| {
                let tx = Tx::build(u, TxKind::Transfer { to, amount: 1 }, 10, nonce + k, CID);
                if nonce + k > 0 { tx.without_pk() } else { tx }
            };
            let txs: Vec<Tx> = std::thread::scope(|s| {
                let parts: Vec<_> = (users.chunks(users.len().div_ceil(cores)))
                    .map(|part| {
                        s.spawn(move || {
                            let all = part.iter().flat_map(|u| (0..5).map(move |k| sign(u, k)));
                            all.collect::<Vec<Tx>>()
                        })
                    })
                    .collect();
                parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
            });
            nonce += 5;
            let (b, d) = next(&c, &vals, &txs, &[0, 1, 2, 3]);
            assert!(d.is_empty(), "{:?}", d[0]);
            c.commit(b.clone()).unwrap();
            c.blocks.note_written(b.header.height as usize);
            if let Some(mut p) = last.replace(b) {
                p.votes = vec![]; // the next block carries them
                w.block(&p).unwrap();
            }
        }
        w.block(&last.unwrap()).unwrap();
        let (io, s) = w.finish().unwrap();
        io.into_inner().unwrap().sync_all().unwrap();
        println!("{} blocks, {} bytes", s.blocks, s.bytes);
    }

    /// Found by the fuzz target `backup_read`: a genesis no chain can start from is an error, not a crash.
    #[test]
    fn an_impossible_genesis_is_refused() {
        let a = Keypair::generate();
        for (alloc, why) in [
            (vec![(a.address(), u64::MAX)], "exceeds the maximum"),
            (vec![(a.address(), 1), (a.address(), 2)], "twice"),
        ] {
            let g = Genesis {
                chain_id: CID,
                validators: vec![(a.pk.clone(), 100_000)],
                alloc,
            };
            let head = Head {
                created_ms: 1,
                made_by: "test".into(),
                genesis: genesis_to_bytes(&g, 3),
            };
            let bytes = Writer::new(vec![], &head).unwrap().finish().unwrap().0;
            let e = read(&bytes).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }

    /// Found by the fuzz target `backup_read`: without blocks the hash at the end was not looked at, so one content had many files.
    #[test]
    fn a_backup_without_blocks_has_one_form() {
        let a = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vec![(a.pk.clone(), 100_000)],
            alloc: vec![(a.address(), 1)],
        };
        let head = Head {
            created_ms: 1,
            made_by: "test".into(),
            genesis: genesis_to_bytes(&g, 3),
        };
        let mut bytes = Writer::new(vec![], &head).unwrap().finish().unwrap().0;
        assert!(read(&bytes).is_ok());
        let n = bytes.len() - 32;
        bytes[n - 1] = 1;
        let digest = crate::crypto::sha3(&bytes[..n]);
        bytes[n..].copy_from_slice(&digest);
        assert!(read(&bytes).unwrap_err().contains("does not fit"));
    }

    /// The hold ends only with a block that is later than anything the validator can have signed for.
    #[test]
    fn the_hold_covers_every_height_signed_before() {
        let mut hold = Hold {
            restored_ms: 1_000_000,
            height: 5,
        };
        let later = 9_000_000; // this computer's clock when the blocks come
        assert_eq!(hold.on_block(990_000, 1_000_000, later), Step::Wait);
        // a proposer's clock may be 15 s ahead: such a block can have been final before the restore
        assert_eq!(hold.on_block(1_000_000, 1_015_000, later), Step::Wait);
        assert_eq!(hold.on_block(1_029_000, 1_030_000, later), Step::Wait);
        // the block before it says nothing about a second node with this key: one more
        assert_eq!(hold.on_block(1_015_000, 1_030_001, later), Step::Wait);
        assert_eq!(hold.on_block(1_015_001, 1_030_001, later), Step::End);
        // such a node signs: not for a block that can be from before the restore, but for a later one
        assert!(!hold.from_elsewhere(1_015_000) && hold.from_elsewhere(1_015_001));
        hold.again(1_020_000);
        assert_eq!(hold.on_block(1_049_000, 1_050_000, later), Step::Wait);
        assert_eq!(hold.on_block(1_049_000, 1_050_001, later), Step::End);
        // this clock is 5 minutes slow: the chain's newest blocks, made before the restore, look later than it
        let mut hold = Hold {
            restored_ms: 1_000_000,
            height: 5,
        };
        for real in [1_300_000, 1_310_000, 1_400_000] {
            assert_eq!(hold.on_block(real, real, real - 300_000), Step::ClockSlow);
            assert_eq!(hold.restored_ms, real);
        }
        // set right again: it goes on from the last block seen, not from the wrong time of the restore
        assert_eq!(hold.on_block(1_400_000, 1_401_000, 1_401_000), Step::Wait);
        assert_eq!(hold.on_block(1_420_000, 1_430_001, 1_430_001), Step::End);
        let mut last = Hold {
            restored_ms: u64::MAX,
            height: 1,
        };
        assert_eq!(last.on_block(u64::MAX, u64::MAX, u64::MAX), Step::Wait);
        let d = tmp("hold");
        assert_eq!(Hold::read(&d), Ok(None));
        Hold::write(&d, 77, 9).unwrap();
        assert_eq!(
            Hold::read(&d),
            Ok(Some(Hold {
                restored_ms: 77,
                height: 9
            }))
        );
        for bad in ["", "restored_ms=", "restored_ms=x\nheight=1", "height=3"] {
            fs::write(d.join(Hold::FILE), bad).unwrap();
            assert!(Hold::read(&d).is_err(), "{bad:?} taken for no hold");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_798_021_487_846), "2026-12-23 10:24 UTC");
        assert_eq!(utc(1_709_208_000_000), "2024-02-29 12:00 UTC");
        assert_eq!(utc(1_735_689_599_999), "2024-12-31 23:59 UTC");
    }
}
