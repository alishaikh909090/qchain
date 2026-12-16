//! redb at QChain's state scale (storage design, condition 7: 1M and 10M accounts before redb is
//! chosen for mainnet). Builds the tables Phase 2 would keep for accounts, then measures what a node
//! does with them. Synthetic data, deterministic (seeded), nothing from a real chain.
//!
//! Tables:
//! - `accounts`: address (32 B) -> balance and nonce (16 B), N entries;
//! - `pubkeys`: address -> a 1,952-byte key, for the fraction `--pk-share` of accounts that have spent;
//! - `smt`: (tag, bit, key prefix) (35 B) -> node (hash + child info, 40 B), 2 per account (a
//!   crit-bit tree has n leaves and n-1 inner nodes).
//!
//! Measured:
//! - bulk load time and file size;
//! - block commits: `--blocks` write transactions, each with `--changes` account updates and 23 tree-node
//!   overwrites per update (the path of a key in a 10M-entry tree), fsynced (Durability::Immediate):
//!   latency p50 / p95 / max;
//! - random point reads of accounts, warm cache and after reopening;
//! - reopen time after a clean close and after the process was killed mid-write (`--crash` child mode);
//! - resident memory.
//!
//! Usage: cargo run --release --example redb_bench -- --accounts 1000000 --dir /tmp/rb [--pk-share 1.0]
use redb::{Database, Durability, ReadableDatabase, ReadableTable, TableDefinition};
use std::time::Instant;

const ACCOUNTS: TableDefinition<&[u8; 32], &[u8; 16]> = TableDefinition::new("accounts");
const PUBKEYS: TableDefinition<&[u8; 32], &[u8]> = TableDefinition::new("pubkeys");
const SMT: TableDefinition<&[u8; 35], &[u8; 40]> = TableDefinition::new("smt");

/// splitmix64: deterministic, fast, good enough to spread keys
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
fn key32(i: u64) -> [u8; 32] {
    let mut k = [0u8; 32];
    for (j, c) in k.chunks_mut(8).enumerate() {
        c.copy_from_slice(&mix(i * 4 + j as u64).to_le_bytes());
    }
    k
}
fn key35(i: u64, n: u64) -> [u8; 35] {
    let mut k = [0u8; 35];
    k[0] = 1;
    k[1..3].copy_from_slice(&((mix(n) % 256) as u16).to_be_bytes());
    k[3..].copy_from_slice(&key32(i ^ (n << 40)));
    k
}
fn rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map_or(0.0, |kb| kb / 1024.0)
}
fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}
fn arg(name: &str, default: &str) -> String {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
        .unwrap_or_else(|| default.to_string())
}
fn open(path: &std::path::Path, cache_mb: usize) -> Database {
    Database::builder()
        .set_cache_size(cache_mb << 20)
        .create(path)
        .expect("open")
}

/// Block commits until killed (run as a child process by `--crash`).
fn write_forever(path: &std::path::Path, n: u64, changes: u64, quick: bool) -> ! {
    let db = open(path, 256);
    let mut b = 0u64;
    loop {
        let mut w = db.begin_write().unwrap();
        w.set_durability(Durability::Immediate).unwrap();
        w.set_quick_repair(quick);
        {
            let mut a = w.open_table(ACCOUNTS).unwrap();
            let mut t = w.open_table(SMT).unwrap();
            for c in 0..changes {
                let i = mix(b * 1_000_003 + c) % n;
                a.insert(&key32(i), &[7u8; 16]).unwrap();
                for d in 0..23 {
                    t.insert(&key35(i, d), &[b as u8; 40]).unwrap();
                }
            }
        }
        w.commit().unwrap();
        b += 1;
    }
}

fn main() {
    let n: u64 = arg("--accounts", "1000000").parse().unwrap();
    let dir = std::path::PathBuf::from(arg("--dir", "/tmp/redb-bench"));
    let pk_share: f64 = arg("--pk-share", "1.0").parse().unwrap();
    let blocks: usize = arg("--blocks", "100").parse().unwrap();
    let changes: u64 = arg("--changes", "600").parse().unwrap();
    let cache_mb: usize = arg("--cache-mb", "256").parse().unwrap();
    let compact_every: u64 = arg("--compact-every", "0").parse().unwrap();
    let durable_load = !std::env::args().any(|a| a == "--fast-load");
    let reuse = std::env::args().any(|a| a == "--reuse");
    let path = dir.join("bench.redb");
    // redb quick-repair: the allocator state is saved with each commit (2-phase commit), so a
    // reopen after a crash need not walk the whole file
    let quick = std::env::args().any(|a| a == "--quick-repair");
    if std::env::args().any(|a| a == "--child-write") {
        write_forever(&path, n, changes, quick);
    }
    std::fs::create_dir_all(&dir).unwrap();
    // --reuse: keep a database an earlier run loaded completely (marker file written after the load)
    let loaded_marker = dir.join(format!("loaded-{n}"));
    let skip_load = reuse && loaded_marker.exists() && path.exists();
    if !skip_load {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&loaded_marker);
    }
    println!(
        "redb 5.0.1 bench: {n} accounts, public keys for {:.0}%, 2 tree nodes per account, cache {cache_mb} MiB, quick-repair {}",
        pk_share * 100.0,
        if quick { "on" } else { "off" }
    );

    // ---- bulk load, 100,000 accounts per transaction ----
    let t0 = Instant::now();
    if skip_load {
        println!("reusing the database loaded by an earlier run");
    } else {
        let mut db = open(&path, cache_mb);
        let pk = vec![0xA5u8; 1952];
        let step = 100_000u64;
        let mut i = 0;
        while i < n {
            let mut w = db.begin_write().unwrap();
            // durable batches by default (--fast-load: non-durable). Either way random inserts of
            // 1,952-byte keys leave pages about half full: the file is about 2.5x its packed size
            // (`--compact` measures the packed size)
            w.set_durability(if durable_load {
                Durability::Immediate
            } else {
                Durability::None
            })
            .unwrap();
            {
                let mut a = w.open_table(ACCOUNTS).unwrap();
                let mut p = w.open_table(PUBKEYS).unwrap();
                let mut t = w.open_table(SMT).unwrap();
                for j in i..(i + step).min(n) {
                    let k = key32(j);
                    let mut v = [0u8; 16];
                    v[..8].copy_from_slice(&(j + 1).to_le_bytes());
                    a.insert(&k, &v).unwrap();
                    if (mix(j ^ 0xfeed) % 1_000_000) as f64 / 1e6 < pk_share {
                        p.insert(&k, pk.as_slice()).unwrap();
                    }
                    t.insert(&key35(j, 0), &[1u8; 40]).unwrap();
                    t.insert(&key35(j, 1), &[2u8; 40]).unwrap();
                }
            }
            w.commit().unwrap();
            i += step;
            // bulk loading leaves freed copy-on-write pages behind (about 2.5x the packed size);
            // compacting every so often keeps the peak file size within this machine's disk
            if compact_every > 0 && i % compact_every == 0 && i < n {
                let mut w = db.begin_write().unwrap();
                w.set_durability(Durability::Immediate).unwrap();
                w.commit().unwrap();
                drop(db);
                let mut d = open(&path, cache_mb);
                while d.compact(redb::CompactionMode::Maximum).unwrap() {}
                db = d;
            }
            if i % 1_000_000 == 0 {
                println!(
                    "  loaded {:>9} in {:>6.1} s, file {:>6.2} GB, RSS {:>6.0} MiB",
                    i,
                    t0.elapsed().as_secs_f64(),
                    std::fs::metadata(&path).unwrap().len() as f64 / 1e9,
                    rss_mb()
                );
            }
        }
        // one durable commit makes everything above durable
        let mut w = db.begin_write().unwrap();
        w.set_durability(Durability::Immediate).unwrap();
        w.commit().unwrap();
        std::fs::write(&loaded_marker, b"").unwrap();
    }
    let load = t0.elapsed().as_secs_f64();
    let size = std::fs::metadata(&path).unwrap().len() as f64 / 1e9;
    if std::env::args().any(|a| a == "--compact") {
        let t = Instant::now();
        let mut db = open(&path, cache_mb);
        while db.compact(redb::CompactionMode::Maximum).unwrap() {}
        drop(db);
        let c = std::fs::metadata(&path).unwrap().len() as f64 / 1e9;
        println!(
            "compaction: {:.1} s, file {size:.2} GB -> {c:.2} GB ({:.0} bytes per account)",
            t.elapsed().as_secs_f64(),
            c * 1e9 / n as f64
        );
    }
    println!(
        "bulk load: {load:.1} s ({:.0} accounts/s), file {size:.2} GB ({:.0} bytes per account)",
        n as f64 / load,
        size * 1e9 / n as f64
    );

    // ---- block commits on a cold reopen ----
    let t = Instant::now();
    let db = open(&path, cache_mb);
    println!(
        "reopen after a clean close: {:.2} s",
        t.elapsed().as_secs_f64()
    );
    let mut lat = vec![];
    let tb = Instant::now();
    for b in 0..blocks as u64 {
        let t = Instant::now();
        let mut w = db.begin_write().unwrap();
        w.set_durability(Durability::Immediate).unwrap();
        w.set_quick_repair(quick);
        {
            let mut a = w.open_table(ACCOUNTS).unwrap();
            let mut s = w.open_table(SMT).unwrap();
            for c in 0..changes {
                let i = mix(b * 7_919 + c + 17) % n;
                let k = key32(i);
                let mut v = a.get(&k).unwrap().map(|g| *g.value()).unwrap_or([0; 16]);
                v[8] = v[8].wrapping_add(1);
                a.insert(&k, &v).unwrap();
                for d in 0..23 {
                    s.insert(&key35(i, d), &[b as u8; 40]).unwrap();
                }
            }
        }
        w.commit().unwrap();
        lat.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let total = tb.elapsed().as_secs_f64();
    let max = lat.iter().cloned().fold(0.0, f64::max);
    println!(
        "block commits ({blocks} x {changes} account updates + {} tree nodes, fsync each): p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms, {:.1} blocks/s",
        changes * 23,
        pct(&mut lat.clone(), 0.5),
        pct(&mut lat, 0.95),
        max,
        blocks as f64 / total
    );

    // ---- random point reads ----
    let reads = 200_000u64;
    let r = db.begin_read().unwrap();
    let a = r.open_table(ACCOUNTS).unwrap();
    let t = Instant::now();
    let mut found = 0u64;
    for x in 0..reads {
        found += a.get(&key32(mix(x ^ 0xabc) % n)).unwrap().is_some() as u64;
    }
    let warm = reads as f64 / t.elapsed().as_secs_f64();
    assert_eq!(found, reads);
    let t = Instant::now();
    for x in 0..reads {
        a.get(&key32(mix(x ^ 0xabc) % n)).unwrap();
    }
    let hot = reads as f64 / t.elapsed().as_secs_f64();
    println!("random account reads: {warm:.0}/s first pass, {hot:.0}/s same keys again");
    drop(a);
    drop(r);
    println!("RSS after the run: {:.0} MiB", rss_mb());
    drop(db);

    // ---- unclean shutdown: kill a writer mid-commit, then reopen ----
    if std::env::args().any(|a| a == "--crash") {
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--child-write",
                "--dir",
                dir.to_str().unwrap(),
                "--accounts",
                &n.to_string(),
                "--changes",
                &changes.to_string(),
                if quick {
                    "--quick-repair"
                } else {
                    "--no-quick-repair"
                },
            ])
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
        child.kill().unwrap();
        child.wait().unwrap();
        let t = Instant::now();
        let mut repaired = false;
        let db = Database::builder()
            .set_cache_size(cache_mb << 20)
            .set_repair_callback(move |_| {})
            .create(&path);
        let db = match db {
            Ok(d) => d,
            Err(e) => panic!("reopen after kill failed: {e}"),
        };
        let reopen = t.elapsed().as_secs_f64();
        let r = db.begin_read().unwrap();
        let a = r.open_table(ACCOUNTS).unwrap();
        let mut ok = true;
        for x in 0..10_000u64 {
            ok &= a.get(&key32(mix(x) % n)).unwrap().is_some();
        }
        repaired |= reopen > 1.0;
        println!(
            "reopen after the writer was killed (SIGKILL) mid-commit: {reopen:.2} s{}; all sampled accounts present: {ok}",
            if repaired { " (repair ran)" } else { "" }
        );
    }
    if !std::env::args().any(|a| a == "--keep") {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&loaded_marker);
    }
}
