//! `--state-db` (mirror.rs) with a large state, without a network: how long it takes to write the whole
//! state once, to keep it for each block, and to load and check it at a start; for many accounts and for
//! much contract storage. Synthetic data; public keys are filler bytes of the real size.
//!
//! Usage: cargo run --release --example state_db_bench -- --accounts 1000000 --keys 200000 --storage 1000000
//!        --value 32 [--blocks 100] [--changes 600] [--writes 2000] --dir /tmp/sdb
use qchain::chain::{Account, State, state_root};
use qchain::crypto::{address_of, sha3};
use qchain::mirror::{Mirror, load};
use qchain::store::{Role, Store};
use std::sync::Arc;
use std::time::Instant;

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
    let store = Store::open(
        std::path::Path::new(dir),
        7,
        [9; 32],
        Some(Role::Validator),
        true,
    )
    .unwrap();
    let t = Instant::now();
    let (mut m, _) = Mirror::open(&store, None, &s, 1).unwrap();
    println!("write the whole state: {:.1} s", t.elapsed().as_secs_f64());
    let (mut step, mut save) = (vec![], vec![]);
    for h in 2..2 + blocks {
        let before = s.clone();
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
        let t = Instant::now();
        let p = m.step(&store, &before, &s, h, &root).unwrap();
        step.push(t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        store.state_write(&p.trees, Some(&p.meta)).unwrap();
        save.push(t.elapsed().as_secs_f64() * 1e3);
    }
    show("each block: compute and compare the roots", &mut step);
    show("each block: save", &mut save);
    let size = |f: &str| std::fs::metadata(format!("{dir}/{f}")).unwrap().len() as f64 / 1e9;
    println!(
        "state.redb {:.2} GB, keys.dat {:.2} GB",
        size("state.redb"),
        size("keys.dat")
    );
    if in_memory > 0.0 {
        // /proc/self/status: Linux only
        println!("memory with the state in it, before the disk was used: {in_memory:.0} MiB");
    }
    drop((m, store));
    let store = Store::open(
        std::path::Path::new(dir),
        7,
        [9; 32],
        Some(Role::Validator),
        true,
    )
    .unwrap();
    let t = Instant::now();
    let l = load(&store).unwrap().unwrap();
    println!(
        "load and check at a start: {:.1} s",
        t.elapsed().as_secs_f64()
    );
    assert!(l.state == s && l.root == state_root(&s));
    println!("loaded state equals the one in memory: yes");
}
