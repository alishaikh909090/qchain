//! `--state-db` (mirror.rs) with a large state, without a network: how long it takes to write the whole
//! state once, to keep it for each block, and to load and check it at a start; for many accounts and for
//! much contract storage. Synthetic data; public keys are filler bytes of the real size.
//!
//! Usage: cargo run --release --example state_db_bench -- --accounts 1000000 --keys 200000 --storage 1000000
//!        --value 32 [--blocks 100] [--changes 600] [--writes 2000] --dir /tmp/sdb
use qchain::chain::{Account, State, state_root};
use qchain::crypto::{address_of, sha3};
use qchain::mirror::{Mirror, load, load_small};
use qchain::statefile::StateFile;
use qchain::treebase::release_memory;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
fn rss() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with("VmRSS"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}
fn ms(t: Duration) -> f64 {
    t.as_secs_f64() * 1e3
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

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let arg = |n: &str, d: u64| {
        a.iter()
            .position(|x| x == n)
            .map_or(d, |i| a[i + 1].parse().expect("a number"))
    };
    let dir = a
        .iter()
        .position(|x| x == "--dir")
        .map_or("/tmp/sdb", |i| &a[i + 1]);
    let (n, keys, entries) = (
        arg("--accounts", 100_000),
        arg("--keys", 0),
        arg("--storage", 0),
    );
    let (value, blocks) = (arg("--value", 32) as usize, arg("--blocks", 100));
    let (changes, writes) = (arg("--changes", 600), arg("--writes", 0));
    let _ = std::fs::remove_dir_all(dir);
    qchain::statedb::NodeCache::set_mb(arg("--state-cache-mb", 64) as usize);
    std::fs::create_dir_all(dir).unwrap();
    println!(
        "{n} accounts ({keys} with a key), {entries} storage entries of {value} B; per block {changes} \
         accounts and {writes} storage writes"
    );
    let pk = |i: u64| -> Vec<u8> {
        (0..244)
            .flat_map(|j| mix(i * 244 + j).to_le_bytes())
            .collect()
    };
    let addr = |i: u64| match i < keys {
        true => address_of(&pk(i)),
        false => sha3(&i.to_le_bytes()),
    };
    let mut s = State {
        protocol: 3,
        ..Default::default()
    };
    for i in 0..n {
        let pk = (i < keys).then(|| pk(i));
        s.accounts.insert(
            addr(i),
            Account {
                balance: i,
                nonce: 0,
                pk,
            },
        );
    }
    let c = [7u8; 32];
    let key = |i: u64| sha3(&i.to_le_bytes()).to_vec();
    let mut st = s.v3.storage.take(&c);
    let ks: Vec<Vec<u8>> = (0..entries).map(key).collect();
    for k in &ks {
        Arc::make_mut(&mut st).insert(k.clone(), vec![1; value]);
    }
    s.v3.storage.put_back(c, st, &ks);
    if entries + writes == 0 {
        s.v3.storage.take(&c); // no contract: no empty storage either
    }
    drop(ks);
    state_root(&s);
    let in_memory = rss();
    let d = std::path::Path::new(dir);
    let file = Arc::new(StateFile::open(d).unwrap());
    let t = Instant::now();
    let (mut m, _) = Mirror::open(&file, None, &s, 1).unwrap();
    println!("write the whole state: {:.1} s", t.elapsed().as_secs_f64());
    // --low-memory 1: from here on the accounts are read from disk only
    let low = arg("--low-memory", 0) > 0;
    if low {
        m.put_on_disk(&mut s).unwrap();
        release_memory();
        println!(
            "memory with the accounts on disk only: {:.0} MiB (all in memory: {in_memory:.0} MiB)",
            rss()
        );
    }
    // --reads: storage reads by a contract in one block; at 2,100 gas each a full block has about 47,000
    let reads = arg("--reads", 0);
    if reads > 0 && entries > 0 {
        for (what, seed) in [
            ("random entries", 1),
            ("other random entries", 2),
            ("the same again", 2),
        ] {
            let st = s.v3.storage.clone().take(&c);
            let t = Instant::now();
            for j in 0..reads {
                let k = key(mix(seed << 40 | j) % entries);
                assert_eq!(st.get(&k).map(|v| v.len()), Some(value));
            }
            let t = ms(t.elapsed());
            println!(
                "{reads} storage reads, {what}: {t:.0} ms, {:.1} us each",
                t * 1e3 / reads as f64
            );
        }
        println!("memory after these reads: {:.0} MiB", rss());
    }
    // --pace: a block every so many ms, as on a chain; 0: as fast as it goes
    let pace = Duration::from_millis(arg("--pace", 0));
    // what a block itself puts on disk before its state: here 8 KiB appended to a file and synced
    let mut log = std::fs::File::create(d.join("blocklog")).unwrap();
    let (mut own, mut step, mut writes_ms, mut exec) = (vec![], vec![], vec![], vec![]);
    qchain::dbfile::stats();
    let start = Instant::now();
    for h in 2..2 + blocks {
        std::thread::sleep((pace * (h - 2) as u32).saturating_sub(start.elapsed()));
        let before = s.clone();
        let t = Instant::now();
        for j in 0..changes {
            let x = s.accounts.get_mut(&addr(mix(h << 32 | j) % n)).unwrap();
            x.balance = h * 1000 + j;
        }
        if writes > 0 {
            let mut st = s.v3.storage.take(&c);
            // small writes next to whatever is there, as an attacker would to make neighbours be rewritten
            let ks: Vec<Vec<u8>> = (0..writes).map(|j| key(entries + h * writes + j)).collect();
            for k in &ks {
                Arc::make_mut(&mut st).insert(k.clone(), vec![h as u8; 8]);
            }
            s.v3.storage.put_back(c, st, &ks);
        }
        let root = state_root(&s);
        exec.push(ms(t.elapsed()));
        let t = Instant::now();
        log.write_all(&[h as u8; 8192]).unwrap();
        log.sync_data().unwrap();
        own.push(ms(t.elapsed()));
        let t = Instant::now();
        let written = m.written;
        m.step(&before, &s, h, &root).unwrap();
        if low {
            m.put_on_disk(&mut s).unwrap();
        }
        step.push(ms(t.elapsed()));
        if m.written > written {
            writes_ms.push(ms(m.times.write_last));
        }
    }
    let end = (m.height, m.written);
    m.flush().unwrap();
    writes_ms.push(ms(m.times.write_last));
    show("changing the state and its root, each block", &mut exec);
    show("block log, 8 KiB and sync, each block", &mut own);
    show(
        "state, each block (roots compared; no wait for the disk)",
        &mut step,
    );
    println!(
        "  of it waiting for the writer: {:.0} ms in all",
        ms(m.times.waited)
    );
    show("writing the state, other thread", &mut writes_ms);
    println!(
        "  {} writes; at the last block, {}, the disk was at block {}",
        writes_ms.len(),
        end.0,
        end.1
    );
    let ops: Vec<String> = (qchain::dbfile::stats().iter())
        .map(|(n, s)| format!("{n} {s}"))
        .collect();
    println!("  file operations: {}", ops.join("; "));
    let size = |f: &str| std::fs::metadata(format!("{dir}/{f}")).unwrap().len() as f64 / 1e9;
    println!(
        "trees.redb {:.2} GB, keys.dat {:.2} GB",
        size("trees.redb"),
        size("keys.dat")
    );
    if in_memory > 0.0 {
        // /proc/self/status: Linux only
        println!("memory with the state in it, before the disk was used: {in_memory:.0} MiB");
    }
    if low {
        println!("memory after these blocks: {:.0} MiB", rss());
    }
    drop((m, file));
    let t = Instant::now();
    let file = StateFile::open(d).unwrap();
    println!(
        "opening trees.redb (redb checks all of it): {:.2} s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let l = load(&file).unwrap().unwrap();
    println!(
        "load and check at a start: {:.1} s",
        t.elapsed().as_secs_f64()
    );
    assert!(l.state == s && l.root == state_root(&s));
    println!("loaded state equals the one in memory: yes");
    if low {
        let want = state_root(&s);
        drop((l, s));
        release_memory();
        let before = rss();
        let t = Instant::now();
        let l = load_small(&file).unwrap().unwrap();
        assert!(l.root == want);
        println!(
            "start leaving the accounts on disk: {:.2} s, memory {before:.0} -> {:.0} MiB",
            t.elapsed().as_secs_f64(),
            rss()
        );
    }
}
