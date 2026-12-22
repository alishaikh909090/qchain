//! Phase 2 state storage (`src/statedb.rs`) at scale: the real tree, records and key file, not a model of
//! them (`redb_bench` measured synthetic tables before the layout existed). Synthetic accounts,
//! deterministic; keys are filler bytes of the real size, so addresses and tree keys are real hashes.
//!
//! Builds N accounts in batches, then times blocks of `--changes` account updates in two steps: the root
//! of the unwritten changes (what a validator needs before voting) and the durable commit. Checks at the
//! end that the root equals the in-memory tree's (`--check`, needs memory for it), reads random
//! accounts with every hash on the path checked, and reopens after a clean close.
//!
//! Usage: cargo run --release --example statedb_bench -- --accounts 1000000 --dir /tmp/sb [--pk-share 1.0]
//!        [--seed 0] [--blocks 200] [--changes 600] [--cache-mb 256] [--load-cache-mb 256] [--check]
//!
//! `--phase load` only builds, `--phase run` only measures what an earlier load left in `--dir` (same
//! arguments): a fresh process, so the load's memory does not take the page cache from the measured part.
//! `--load-cache-mb` applies to the bulk load only; the database is reopened with `--cache-mb` before the
//! blocks are timed.
use qchain::crypto::{Address, address_of};
use qchain::statedb::{self, ACCOUNTS_TAG, AccountRec, KeyFile, View};
use redb::{Database, Durability, ReadableDatabase};
use std::collections::BTreeMap;
use std::time::Instant;

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
fn pk(i: u64) -> Vec<u8> {
    (0..244)
        .flat_map(|j| mix(i * 244 + j).to_le_bytes())
        .collect()
}
fn rss(field: &str) -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with(field))
        .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}
fn show(name: &str, v: &mut [f64]) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    println!(
        "{name}: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        p(0.5),
        p(0.95),
        p(1.0)
    );
}
/// Bytes this process has sent to storage.
fn written() -> f64 {
    let s = std::fs::read_to_string("/proc/self/io").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix("write_bytes: ")?.parse().ok())
        .unwrap_or(0.0)
}
fn arg(name: &str, default: f64) -> f64 {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .map_or(default, |i| a[i + 1].parse().expect("a number"))
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = a
        .iter()
        .position(|x| x == "--dir")
        .map_or("/tmp/statedb-bench", |i| &a[i + 1]);
    let n = arg("--accounts", 100_000.0) as u64;
    let share = arg("--pk-share", 1.0);
    let changes = arg("--changes", 600.0) as u64;
    let cache = (arg("--cache-mb", 256.0) as usize) << 20;
    let check = a.iter().any(|x| x == "--check");
    let dir = std::path::Path::new(dir);
    std::fs::create_dir_all(dir).unwrap();
    let (dbf, keyf) = (dir.join("state-bench.redb"), dir.join("keys-bench.dat"));
    let phase = a
        .iter()
        .position(|x| x == "--phase")
        .map_or("both", |i| a[i + 1].as_str());
    assert!(phase == "both" || !check, "--check needs both phases");
    if phase != "run" {
        let _ = std::fs::remove_file(&dbf);
        let _ = std::fs::remove_file(&keyf);
    }
    let open = |cache: usize| {
        Database::builder()
            .set_cache_size(cache)
            .create(&dbf)
            .unwrap()
    };
    let begin = |db: &Database| {
        let mut w = db.begin_write().unwrap();
        w.set_durability(Durability::Immediate).unwrap();
        w.set_quick_repair(true);
        w
    };
    let view = |db: &Database| View::open(&db.begin_read().unwrap(), ACCOUNTS_TAG).unwrap();
    println!(
        "accounts {n}, keys for {:.0}%, {changes} changes per block, cache {} MiB",
        share * 100.0,
        cache >> 20
    );
    let db = open((arg("--load-cache-mb", 256.0) as usize) << 20);
    if phase != "run" {
        let w = begin(&db);
        statedb::create(&w, &[ACCOUNTS_TAG]).unwrap();
        w.commit().unwrap();
    }
    let mut keys = (phase != "run").then(|| KeyFile::open(&keyf, 0).unwrap());
    let mut mem = check.then(qchain::chain::Accounts::default);
    // 32 bytes per account: the bench's own memory, reported apart
    let mut addrs: Vec<Address> = Vec::with_capacity(n as usize);

    if phase == "run" {
        addrs.extend((0..n).map(|i| address_of(&pk(i))));
    }
    let t = Instant::now();
    while (addrs.len() as u64) < n {
        let keys = keys.as_mut().unwrap();
        let mut ups = BTreeMap::new();
        for i in addrs.len() as u64..n.min(addrs.len() as u64 + 50_000) {
            let k = pk(i);
            let address = address_of(&k);
            let key =
                ((mix(i ^ 77) as f64) < share * u64::MAX as f64).then(|| keys.append(&k).unwrap());
            let r = AccountRec {
                address,
                balance: i,
                nonce: 0,
                key,
            };
            ups.insert(AccountRec::tree_key(&address), Some(r.entry()));
            if let Some(m) = &mut mem {
                let acct = m.entry(address).or_default();
                acct.balance = i;
                acct.pk = key.map(|_| vec![]); // only its presence is in the root
            }
            addrs.push(address);
        }
        keys.sync().unwrap();
        let c = statedb::apply(&view(&db), &ups).unwrap();
        let w = begin(&db);
        statedb::write(&w, ACCOUNTS_TAG, &c).unwrap();
        w.commit().unwrap();
    }
    let size = |p| std::fs::metadata(p).unwrap().len() as f64;
    if let Some(keys) = &keys {
        println!(
            "load {:.0} s; database {:.2} GB ({:.0} B per account), key file {:.2} GB ({} keys)",
            t.elapsed().as_secs_f64(),
            size(&dbf) / 1e9,
            size(&dbf) / n as f64,
            size(&keyf) / 1e9,
            keys.count()
        );
    }
    if phase == "load" {
        return;
    }
    drop(db);
    let loaded = rss("VmHWM");
    let mut db = open(cache);
    let (mut roots, mut fills, mut commits, mut size_sum) = (vec![], vec![], vec![], (0, 0));
    let io0 = written();
    let blocks = arg("--blocks", 200.0) as u64;
    // another --seed gives other updates: repeating the same ones would change nothing
    let seed = arg("--seed", 0.0) as u64 * blocks;
    for b in seed..seed + blocks {
        let t = Instant::now();
        let v = view(&db);
        let mut ups = BTreeMap::new();
        for j in 0..changes {
            let address = addrs[(mix(b << 32 | j) % n) as usize];
            let k = AccountRec::tree_key(&address);
            let e = statedb::get(&v, &k).unwrap().unwrap();
            let mut r = AccountRec::from_entry(&k, &e).unwrap();
            r.balance = b * changes + j;
            r.nonce = b;
            if let Some(m) = &mut mem {
                let acct = m.get_mut(&address).unwrap();
                (acct.balance, acct.nonce) = (r.balance, r.nonce);
            }
            ups.insert(k, Some(r.entry()));
        }
        let c = statedb::apply(&v, &ups).unwrap();
        roots.push(t.elapsed().as_secs_f64() * 1e3);
        size_sum = (size_sum.0 + c.size().0, size_sum.1 + c.size().1);
        let t = Instant::now();
        let w = begin(&db);
        statedb::write(&w, ACCOUNTS_TAG, &c).unwrap();
        fills.push(t.elapsed().as_secs_f64() * 1e3);
        w.commit().unwrap();
        commits.push(t.elapsed().as_secs_f64() * 1e3);
    }
    show("block: read accounts and compute the root", &mut roots);
    show("block: save it (all of it)", &mut commits);
    show("  of which putting records in the tables", &mut fills);
    println!(
        "written per block: {} tree nodes, {} entry records, {:.1} MB to disk",
        size_sum.0 as u64 / blocks,
        size_sum.1 as u64 / blocks,
        (written() - io0) / blocks as f64 / 1e6
    );
    if let Some(m) = &mem {
        assert_eq!(statedb::root_hash(&view(&db)).unwrap(), m.root());
        println!("root equals the in-memory tree's: yes");
    }
    let (v, t, reads) = (view(&db), Instant::now(), 100_000u64);
    for i in 0..reads {
        let address = addrs[(mix(i ^ 0xabcdef) % n) as usize];
        let k = AccountRec::tree_key(&address);
        AccountRec::from_entry(&k, &statedb::get(&v, &k).unwrap().unwrap()).unwrap();
    }
    println!(
        "verified random account reads: {:.0} per s",
        reads as f64 / t.elapsed().as_secs_f64()
    );
    println!(
        "resident memory {:.0} MiB (peak during the load {loaded:.0} MiB; of it {:.0} MiB is the bench's address list{})",
        rss("VmRSS"),
        (n * 32) as f64 / 1048576.0,
        if check {
            ", and the in-memory tree"
        } else {
            ""
        }
    );
    println!("database after the blocks {:.2} GB", size(&dbf) / 1e9);
    drop(v);
    drop(db);
    let t = Instant::now();
    db = open(cache);
    println!(
        "reopen after a clean close {:.2} s",
        t.elapsed().as_secs_f64()
    );
    if check {
        let t = Instant::now();
        view(&db)
            .verify(|k, e| AccountRec::from_entry(k, e).map(|_| ()))
            .unwrap();
        println!("full verify {:.0} s", t.elapsed().as_secs_f64());
    }
}
