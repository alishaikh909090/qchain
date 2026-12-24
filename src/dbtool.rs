//! `qchain db …`: offline tools for a node directory (the node must be stopped; each takes the
//! directory's LOCK). docs/STORAGE.md and DEPLOY.md say when to use which.
//!
//! - `migrate`: v0.20 layout (`blocks.bin`) → segment log + `state.redb`. Copies, re-executes and
//!   checks every block, writes `STORAGE` last, and keeps the old files in `legacy-v0.20/`.
//! - `verify`: reads every record (CRC, height, links), checks the database against the log, looks
//!   for duplicate transactions; `--deep` also re-executes the chain from genesis.
//! - `export-legacy`: writes `blocks.bin` from the log so a v0.20 or v0.19.2 binary can run on the
//!   directory again (rollback); the new-layout files are moved aside, not deleted.
//! - `rebuild`: sets `state.redb` aside and rebuilds block locations from the log; the next start
//!   re-executes the chain to rebuild the indexes.

use crate::chain::{Block, Chain, state_root};
use crate::crypto::{Address, Hash, de};
use crate::node::{
    MAX_TORN_TAIL, append_record, load_genesis_protocol, read_record, scan_blocks, set_aside_file,
    write_tip,
};
use crate::statedb::StateErr;
use crate::statefile::StateFile;
use crate::store::{Item, Role, StorageFile, Store, Tail};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A migrated block waiting for its database commit: (its new log record, the block, its receipts).
type Done = (Option<(u64, crate::store::Loc)>, Block, crate::chain::Ran);

fn node_dir(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("node-{key}"))
}

pub(crate) fn fresh_chain(dir: &Path) -> Result<Chain, String> {
    let (g, protocol) = load_genesis_protocol(dir);
    let mut c = Chain::from_genesis_protocol(&g, protocol);
    c.checkpoints = crate::anchor::parse_checkpoints(
        &fs::read_to_string(dir.join("checkpoints.txt")).unwrap_or_default(),
    )
    .map_err(|e| format!("checkpoints.txt is invalid: {e}"))?;
    Ok(c)
}

/// Move `name` (file or directory) from `from` into `to`, creating `to`.
fn move_into(from: &Path, name: &str, to: &Path) -> Result<(), String> {
    let p = from.join(name);
    if !p.exists() {
        return Ok(());
    }
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    fs::rename(&p, to.join(name)).map_err(|e| format!("moving {name}: {e}"))
}

/// v0.20 layout → this layout. Nothing is changed in the old files until every block was copied,
/// re-executed and read back, and the result matched; then they are moved to `legacy-v0.20/`.
pub fn migrate(dir: &Path, key: &str, role: Role) -> Result<(), String> {
    let data = node_dir(dir, key);
    let legacy = data.join("blocks.bin");
    if data.join("STORAGE").exists() {
        return Err(format!(
            "{} is already in the new layout (STORAGE exists)",
            data.display()
        ));
    }
    if !legacy.exists() && !data.join("tip.bin").exists() {
        return Err(format!(
            "{}: no blocks.bin or tip.bin to migrate",
            data.display()
        ));
    }
    let t0 = Instant::now();
    let mut chain = fresh_chain(dir)?;
    let genesis = chain.tip().header.hash();
    // leftovers of an interrupted migration are set aside first
    for n in ["state.redb", "blocks"] {
        if data.join(n).exists() {
            let to = data.join("quarantine").join(format!(
                "{}-interrupted-migration",
                crate::node::now_ms_pub()
            ));
            move_into(&data, n, &to)?;
            println!(
                "set aside {n} of an interrupted migration in {}",
                to.display()
            );
        }
    }
    let (mut recs, damaged) = scan_blocks(&legacy);
    let file_len = fs::metadata(&legacy).map_or(0, |m| m.len());
    let unreadable = file_len - recs.last().map_or(0, |r| r.1);
    if damaged || unreadable > MAX_TORN_TAIL {
        return Err(format!(
            "blocks.bin is damaged after block {} ({unreadable} unreadable bytes). Start the v0.20 node \
             with --repair-store first, or copy a healthy node's directory.",
            recs.len()
        ));
    }
    let tip_raw = fs::read(data.join("tip.bin")).ok();
    let mut tipb: Option<Block> = tip_raw.as_ref().and_then(|x| de::<Block>(x));
    if let Some(t) = &tipb {
        recs.truncate(recs.len().min((t.header.height as usize).saturating_sub(1)));
        if t.header.height != recs.len() as u64 + 1 {
            tipb = None;
        }
    }
    if tipb.is_none() {
        recs.pop();
    }
    let stored = recs.len() as u64 + u64::from(tipb.is_some());
    let sf = StorageFile {
        format: crate::store::FORMAT,
        chain_id: chain.chain_id,
        genesis,
        role,
        created_by: env!("CARGO_PKG_VERSION").into(),
    };
    let store = std::sync::Arc::new(Store::create_unfinished(&data, &sf)?);
    chain
        .blocks
        .attach_disk(store.clone(), 0, crate::node::BLOCK_CACHE_MB << 20);
    println!(
        "migrating {} blocks of chain {} ({})",
        stored,
        chain.chain_id,
        data.display()
    );
    // stream the legacy records; each is re-encoded and must give the same bytes (one encoding)
    let mut f = std::io::BufReader::new(fs::File::open(&legacy).map_err(|e| e.to_string())?);
    let mut legacy_hashes: Vec<Hash> = Vec::with_capacity(recs.len());
    let mut next_raw = || -> Result<Option<Block>, String> {
        match read_record(&mut f) {
            None => Ok(None),
            Some(raw) => {
                let b: Block = de(&raw).ok_or("a legacy record does not decode")?;
                if crate::codec::to_vec(&b).map_err(|e| e.to_string())? != raw {
                    return Err(format!(
                        "block {}: re-encoding gives other bytes",
                        b.header.height
                    ));
                }
                Ok(Some(b))
            }
        }
    };
    let mut queue: std::collections::VecDeque<Block> = Default::default();
    let mut read = 0usize;
    let mut done: Vec<Done> = vec![];
    let mut done_bytes = 0usize;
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
    let mut tip_queued = false;
    loop {
        while queue.len() < 2 {
            if read < recs.len() {
                match next_raw()? {
                    Some(b) => queue.push_back(b),
                    None => return Err("blocks.bin ended early".into()),
                }
                read += 1;
            } else if !tip_queued {
                tip_queued = true;
                if let Some(t) = &tipb {
                    queue.push_back(t.clone());
                }
            } else {
                break;
            }
        }
        let Some(mut b) = queue.pop_front() else {
            break;
        };
        let h = b.header.height;
        let in_log = h <= recs.len() as u64;
        // the record is written as stored (without votes); the chain needs the certificate
        let loc = if in_log {
            legacy_hashes.push(b.header.hash());
            Some((h, store.append(&b).map_err(|e| e.to_string())?))
        } else {
            None
        };
        if b.votes.is_empty()
            && let Some(n) = queue.front()
        {
            b.votes = n.last_commit.clone();
        }
        chain.commit(b.clone()).map_err(|e| {
            format!("block {h} does not verify ({e:?}); nothing was changed in the old files")
        })?;
        done_bytes += crate::blocklog::heap_bytes(&b);
        done.push((loc, b, chain.state.v3.ran()));
        // one database commit per 64 blocks, or sooner for large blocks (bounded memory)
        if done.len() >= 64 || done_bytes >= 16 << 20 {
            flush(&mut done, &mut chain)?;
            done_bytes = 0;
        }
        if h % 10_000 == 0 {
            println!("  {h} blocks, {:.1} s", t0.elapsed().as_secs_f64());
        }
    }
    flush(&mut done, &mut chain)?;
    // checks before anything old is touched
    if chain.height() != stored {
        return Err(format!(
            "only {} of {stored} blocks applied",
            chain.height()
        ));
    }
    if let Some(t) = &tipb
        && chain.tip().header.hash() != t.header.hash()
    {
        return Err("the migrated tip differs from tip.bin".into());
    }
    let mut h = 1u64;
    while h <= legacy_hashes.len() as u64 {
        let end = (h + 32).min(legacy_hashes.len() as u64 + 1); // 32 at a time: bounded memory
        for b in store
            .read_blocks(h, end)
            .map_err(|e| format!("reading back: {e}"))?
        {
            if b.header.hash() != legacy_hashes[b.header.height as usize - 1] {
                return Err(format!(
                    "block {} reads back with another hash",
                    b.header.height
                ));
            }
        }
        h = end;
    }
    let root = state_root(&chain.state);
    if root != chain.tip().header.state_root {
        return Err("state root after migration differs from the tip header".into());
    }
    // tip.bin is kept in place (same format); a copy goes with the old files. An earlier
    // migration's legacy-v0.20/ (before a rollback) is never overwritten: a new folder is used.
    let old = if data.join("legacy-v0.20").exists() {
        data.join(format!("legacy-v0.20-{}", crate::node::now_ms_pub()))
    } else {
        data.join("legacy-v0.20")
    };
    fs::create_dir_all(&old).map_err(|e| e.to_string())?;
    if let Some(t) = &tip_raw {
        fs::write(old.join("tip.bin"), t).map_err(|e| e.to_string())?;
    }
    if chain.height() >= 1 {
        write_tip(&data, chain.tip()).map_err(|e| e.to_string())?;
    }
    move_into(&data, "blocks.bin", &old)?;
    move_into(&data, "receipts.bin", &old)?;
    store.finish(&sf).map_err(|e| format!("STORAGE: {e}"))?;
    println!(
        "migrated: {} blocks, tip {} at height {}, state root {}, {} segment(s), {:.1} s. Old files: {}",
        stored,
        hex::encode(chain.tip().header.hash()),
        chain.height(),
        hex::encode(root),
        store.segments().len(),
        t0.elapsed().as_secs_f64(),
        old.display()
    );
    Ok(())
}

/// Check a stopped node's directory. Returns the number of problems found (0 = consistent).
pub fn verify(dir: &Path, key: &str, deep: bool) -> Result<usize, String> {
    let data = node_dir(dir, key);
    let mut chain = fresh_chain(dir)?;
    let genesis = chain.tip().header.hash();
    let store = std::sync::Arc::new(Store::open(&data, chain.chain_id, genesis, None, false)?);
    // re-executed blocks are all in the log already: keep only the cache budget in memory
    chain
        .blocks
        .attach_disk(store.clone(), 0, crate::node::BLOCK_CACHE_MB << 20);
    let t0 = Instant::now();
    let mut problems = 0usize;
    let mut bad = |what: String| {
        println!("  PROBLEM: {what}");
        problems += 1;
    };
    let on = store.on_disk();
    let mut ids: HashSet<Hash> = HashSet::new();
    let mut nonces: HashSet<(Address, u64)> = HashSet::new();
    let mut n = 0u64;
    let mut txs = 0u64;
    let mut last_hash = genesis;
    let role = store.role;
    let index_height = store.index_height();
    let mut found: Vec<String> = vec![];
    let mut inflight: Option<Block> = None;
    let mut check_txs = |b: &Block, found: &mut Vec<String>| {
        for (i, t) in b.txs.iter().enumerate() {
            let id = t.id();
            if !ids.insert(id) {
                found.push(format!("transaction {} appears twice", hex::encode(id)));
            }
            if !nonces.insert((t.body.from, t.body.nonce)) {
                found.push(format!(
                    "({}, nonce {}) appears twice",
                    hex::encode(t.body.from),
                    t.body.nonce
                ));
            }
            if role.indexes()
                && b.header.height <= index_height
                && store.tx_loc(&id) != Some((b.header.height, i as u32))
            {
                found.push(format!("tx index wrong for {}", hex::encode(id)));
            }
            // the token index: every movement in the receipt, under the token and under each address
            if role.indexes()
                && b.header.height <= store.token_height()
                && let Some((_, r)) = store.receipt(&id)
                && !store.has_token_moves((b.header.height, i as u32), &r)
            {
                found.push(format!("token index wrong for {}", hex::encode(id)));
            }
            txs += 1;
        }
    };
    let first = (
        store.segments().first().copied().unwrap_or(0),
        0,
        Some(genesis),
    );
    let (tail, _) = store.scan(first, 1, &mut |b, l| {
        n += 1;
        let h = b.header.height;
        if h <= on && store.loc(h) != Some(l) {
            found.push(format!("block {h}: database location differs from the log"));
        }
        if store.height_of(&l.hash) != Some(h) && h <= on {
            found.push(format!("block {h}: hash index missing"));
        }
        check_txs(&b, &mut found);
        last_hash = l.hash;
        if h == on + 1 {
            inflight = Some(b.clone()); // in the log, not yet in the database (see tip.bin below)
        }
        true
    });
    for f in found.drain(..) {
        bad(f);
    }
    println!(
        "block log: {n} records read and checked (CRC, height, links), {} referenced by the database",
        on
    );
    match tail {
        Tail::Clean => {}
        Tail::Torn => println!("  note: the log ends in a torn record (cut off at the next start)"),
        Tail::Damaged => bad(format!("damaged record after block {n}")),
    }
    if n < on {
        bad(format!(
            "the database references {on} blocks, the log holds {n}"
        ));
    }
    match fs::read(data.join("tip.bin"))
        .ok()
        .and_then(|x| de::<Block>(&x))
    {
        Some(t) => {
            // tip.bin must follow the newest block in the log. Normally that block is also the newest
            // in the database (n == on). A crash between writing tip.bin and the database commit
            // leaves one block in the log that the database does not reference yet (n == on + 1):
            // the next start adopts it from the log, so that state is consistent, not damage.
            // A crash just before tip.bin is replaced leaves the old tip.bin holding the block that
            // was just appended to the log (n == on + 1, tip == newest log record): also consistent.
            let follows = t.header.height == n + 1 && (n == 0 || t.header.prev == last_hash);
            let is_newest = n > 0 && t.header.height == n && t.header.hash() == last_hash;
            if !(follows && (n == on || n == on + 1)) && !(is_newest && n == on + 1) {
                bad(format!(
                    "tip.bin (height {}) does not follow the log",
                    t.header.height
                ));
            } else if n == on + 1 {
                println!(
                    "  note: block {n} is in the log but not yet in the database (stopped between \
                     two of its writes); the next start adopts it"
                );
            }
            let mut f2 = vec![];
            if !is_newest {
                check_txs(&t, &mut f2); // else its transactions were counted with the log record
            }
            for f in f2 {
                bad(f);
            }
        }
        None if on > 0 => bad("tip.bin missing or unreadable".into()),
        None => {}
    }
    println!("transactions: {txs}, no duplicate ids or (sender, nonce) pairs unless listed above");
    // state kept on disk (--state-db)
    let mut parent_root = None;
    let state_file = StateFile::open_existing(&data);
    let checked = match &state_file {
        Ok(None) => Ok(None),
        Ok(Some(f)) => crate::mirror::verify(f),
        Err(e) => Err(StateErr::Damaged(e.to_string())),
    };
    let mut on_disk = match checked {
        Ok(None) => {
            if matches!(&state_file, Ok(Some(f)) if f.older()) {
                println!(
                    "state-db: written by v0.21.3 and not used by this version, so not checked; the next \
                     start with --state-db or --low-memory writes it again from the blocks"
                );
            }
            None
        }
        Ok(Some(v)) => {
            println!(
                "state-db: state of block {}, every record checked: {}; state root {}",
                v.height,
                v.counts(),
                hex::encode(v.root)
            );
            if v.height != store.committed_height() {
                println!(
                    "  note: the database is at block {}; the next start with --state-db executes the \
                     blocks after it (the state is written a few blocks at a time)",
                    store.committed_height()
                );
            }
            parent_root = v.parent_root;
            Some((v.height, v.root))
        }
        Err(e) => {
            bad(format!("state-db: {e}"));
            None
        }
    };
    if let Some((h, root)) = on_disk {
        // the roots the blocks themselves carry (genesis, the log, or tip.bin)
        let header = |h: u64| -> Option<Hash> {
            let tip = || de::<Block>(&fs::read(data.join("tip.bin")).ok()?);
            match h {
                0 => Some(chain.tip().header.state_root),
                _ if h <= on => store.read_block(h).ok().map(|b| b.header.state_root),
                // in the log, not yet in the database (stopped between two writes)
                _ => (inflight.clone().filter(|b| b.header.height == h))
                    .or_else(|| tip().filter(|t| t.header.height == h))
                    .map(|b| b.header.state_root),
            }
        };
        match header(h) {
            Some(x) if x == root => {}
            Some(_) => bad(format!(
                "state-db: not the state root in block {h}'s header"
            )),
            None => bad(format!("state-db: state of block {h}, which is not here")),
        }
        if let Some(p) = parent_root
            && (h == 0 || header(h - 1) != Some(p))
        {
            bad(format!("state-db: not the state root before block {h}"));
        }
    }
    if deep {
        // re-execute everything from genesis, as `node --verify-all` does, without changing files
        let mut h = 1;
        let tip = fs::read(data.join("tip.bin"))
            .ok()
            .and_then(|x| de::<Block>(&x));
        let mut q: std::collections::VecDeque<Block> = Default::default();
        let mut tip_q = false;
        loop {
            while q.len() < 2 {
                if h <= on {
                    let end = (h + 32).min(on + 1);
                    q.extend(store.read_blocks(h, end).map_err(|e| e.to_string())?);
                    h = end;
                } else if !tip_q {
                    tip_q = true;
                    // the block in the log that the database does not reference yet, then tip.bin;
                    // when tip.bin is that same block, only tip.bin (it carries the votes)
                    let tip_hash = tip.as_ref().map(|t| t.header.hash());
                    q.extend(
                        inflight
                            .take()
                            .filter(|b| Some(b.header.hash()) != tip_hash),
                    );
                    q.extend(tip.clone());
                } else {
                    break;
                }
            }
            let Some(mut b) = q.pop_front() else { break };
            if b.votes.is_empty()
                && let Some(nx) = q.front()
            {
                b.votes = nx.last_commit.clone();
            }
            let bh = b.header.height;
            let ids: Vec<Hash> = b.txs.iter().map(|t| t.id()).collect();
            if let Err(e) = chain.commit(b) {
                bad(format!("block {bh} does not re-execute: {e:?}"));
                break;
            }
            if bh <= on {
                chain.blocks.note_written(bh as usize);
            }
            if role.indexes() && (store.sent_from()..=index_height).contains(&bh) {
                for id in ids {
                    let made = chain.state.v3.sent.0.iter().filter(|x| x.tx == id);
                    let made: Vec<_> = made.map(|x| (x.from, x.to, x.amount)).collect();
                    let mut kept = store.sent(crate::store::BY_TX, &id, usize::MAX);
                    kept.reverse();
                    if !kept.iter().map(|x| (x.2, x.3, x.4)).eq(made) {
                        bad(format!(
                            "coins sent by contracts are listed wrongly for {}",
                            hex::encode(id)
                        ));
                    }
                }
            }
            if let Some((_, root)) = on_disk.take_if(|(h, _)| *h == bh) {
                // what a start would load, compared in full, not only by its root
                let file = state_file.as_ref().ok().and_then(Option::as_ref);
                let same = match crate::mirror::load(file.expect("verified above")) {
                    Ok(Some(l)) => l.state == chain.state && l.parent_active == chain.prev_active,
                    Ok(None) => false,
                    Err(e) => {
                        println!("  note: a start would not use the state on disk: {e}");
                        true
                    }
                };
                if root == state_root(&chain.state) && same {
                    println!("deep: state on disk equals the re-executed one at block {bh}");
                } else {
                    bad(format!(
                        "state-db: state differs from the re-executed one at block {bh}"
                    ));
                }
            }
        }
        if let Some((h, _)) = on_disk.filter(|(h, _)| *h > 0) {
            bad(format!("state-db: block {h} was not re-executed"));
        }
        println!(
            "deep: re-executed {} blocks from genesis; state root {}",
            chain.height(),
            hex::encode(state_root(&chain.state))
        );
    }
    println!(
        "checked in {:.1} s: {problems} problem(s)",
        t0.elapsed().as_secs_f64()
    );
    Ok(problems)
}

/// Rollback: write `blocks.bin` (the v0.15–v0.20 format) from the log, then move the new-layout
/// files aside so a v0.20 or v0.19.2 binary starts on the directory with every block.
pub fn export_legacy(dir: &Path, key: &str) -> Result<(), String> {
    let data = node_dir(dir, key);
    let chain = fresh_chain(dir)?;
    let store = Store::open(
        &data,
        chain.chain_id,
        chain.tip().header.hash(),
        None,
        false,
    )?;
    let on = store.on_disk();
    if crate::backup::Hold::read(&data)?.is_some() {
        return Err(
            "this node was restored from a backup and must not sign yet; an older version does not know that and \
             could sign a height twice. Run this version until it says that the node may sign again"
                .into(),
        );
    }
    if data.join("blocks.bin").exists() {
        return Err("blocks.bin already exists here; move it away first".into());
    }
    let tmp = data.join("blocks.bin.tmp");
    let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut h = 1;
    while h <= on {
        let end = (h + 32).min(on + 1);
        for b in store.read_blocks(h, end).map_err(|e| e.to_string())? {
            append_record(
                &mut f,
                &crate::codec::to_vec(&b).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }
        h = end;
    }
    f.flush()
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    drop(f);
    fs::rename(&tmp, data.join("blocks.bin")).map_err(|e| e.to_string())?;
    drop(store);
    let aside = data.join(format!("layout-v0.21-{}", crate::node::now_ms_pub()));
    let state = [crate::statefile::FILE, crate::mirror::KEY_FILE];
    for n in ["STORAGE", "state.redb", "blocks"].iter().chain(&state) {
        if state.contains(n) && !data.join(n).exists() {
            continue; // only with --state-db
        }
        move_into(&data, n, &aside)?;
    }
    println!(
        "wrote blocks.bin with {on} blocks; a v0.20 or v0.19.2 binary can start on {} now. The \
         new-layout files are in {} (delete them yourself when no longer needed).",
        data.display(),
        aside.display()
    );
    Ok(())
}

/// Set `state.redb` aside and rebuild block locations from the log. The indexes and the
/// committed height are rebuilt by the next start, which re-executes the chain from genesis.
pub fn rebuild(dir: &Path, key: &str) -> Result<(), String> {
    let data = node_dir(dir, key);
    let chain = fresh_chain(dir)?;
    let genesis = chain.tip().header.hash();
    let restore = StorageFile {
        format: crate::store::FORMAT,
        chain_id: chain.chain_id,
        genesis,
        role: Role::Rpc,
        created_by: env!("CARGO_PKG_VERSION").into(),
    };
    match StorageFile::read(&data)? {
        Some(sf) if sf.chain_id != chain.chain_id || sf.genesis != genesis => {
            return Err("this node directory belongs to another chain (STORAGE)".into());
        }
        Some(_) => {}
        None if data.join("blocks").exists() => {}
        None => {
            return Err(format!(
                "{}: no STORAGE file and no block log",
                data.display()
            ));
        }
    }
    {
        // take the lock before touching anything
        let _l = crate::store::lock(&data)?;
    }
    set_aside_file(&data, "state.redb");
    // the state on disk is made from the same blocks: it is written again too
    set_aside_file(&data, crate::statefile::FILE);
    set_aside_file(&data, crate::mirror::KEY_FILE);
    set_aside_file(&data, "snapshot.bin");
    let store = Store::recreate_db(&data, Some(restore))?;
    let mut locs = vec![];
    let mut n = 0u64;
    let mut err: Option<String> = None;
    let first = (
        store.segments().first().copied().unwrap_or(0),
        0,
        Some(genesis),
    );
    let (tail, _) = store.scan(first, 1, &mut |b, l| {
        locs.push((b.header.height, l));
        n += 1;
        if locs.len() >= 4096 {
            if let Err(e) = store.add_locs(&locs) {
                err = Some(e.to_string());
                return false;
            }
            locs.clear();
        }
        true
    });
    if let Some(e) = err {
        return Err(e);
    }
    store.add_locs(&locs).map_err(|e| e.to_string())?;
    println!(
        "rebuilt the block locations of {n} blocks from the log{}; the next start re-executes the \
         chain from genesis to rebuild the indexes",
        match tail {
            Tail::Damaged => " (the log has a damaged record after them: the start will say so)",
            Tail::Torn => " (a torn record at the end is cut at the next start)",
            Tail::Clean => "",
        }
    );
    Ok(())
}
