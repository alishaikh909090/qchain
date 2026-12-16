//! Does redb keep every committed transaction across a forced kill, with and without quick-repair?
//! (Phase 1 review, item 1.) A child process commits transaction after transaction, each durable:
//! commit i writes key i (a 1 KiB value derived from i) and sets `last = i`, then prints "i" on stdout
//! once `commit()` has returned. The parent kills the child (SIGKILL) at a random moment, reopens the
//! database and checks:
//! - `last` >= the last index the child reported as committed (nothing committed is lost);
//! - keys 0..=last are all present with the right value, and no key above `last` exists (a commit is
//!   all or nothing; nothing half-written);
//! - the database passes redb's own `check_integrity`.
//!
//! Then the next child continues from `last + 1` on the same file.
//!
//! Usage: cargo run --release --example redb_crash_check -- [--kills 200] [--quick-repair] [--dir D]
//! A SIGKILL leaves the operating system's page cache intact, so this does not test a power cut.
use redb::{
    Database, Durability, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition,
};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DATA: TableDefinition<u64, &[u8]> = TableDefinition::new("data");
const META: TableDefinition<&str, u64> = TableDefinition::new("meta");

fn value(i: u64) -> Vec<u8> {
    (0..1024u64)
        .map(|j| (i.wrapping_mul(31).wrapping_add(j)) as u8)
        .collect()
}
fn arg(name: &str, d: &str) -> String {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
        .unwrap_or_else(|| d.into())
}

fn child(path: &str, quick: bool) -> ! {
    let db = Database::create(path).expect("open");
    let start = {
        let r = db.begin_read().unwrap();
        match r.open_table(META) {
            Ok(t) => t.get("last").unwrap().map(|v| v.value() + 1).unwrap_or(0),
            Err(_) => 0,
        }
    };
    let mut out = std::io::stdout();
    let mut i = start;
    loop {
        let mut w = db.begin_write().unwrap();
        w.set_durability(Durability::Immediate).unwrap();
        w.set_quick_repair(quick);
        {
            let mut d = w.open_table(DATA).unwrap();
            d.insert(i, value(i).as_slice()).unwrap();
            // some churn: rewrite an older key too, so pages are freed and reused
            if i > 10 {
                let k = i / 2;
                d.insert(k, value(k).as_slice()).unwrap();
            }
            let mut m = w.open_table(META).unwrap();
            m.insert("last", i).unwrap();
        }
        w.commit().unwrap();
        writeln!(out, "{i}").unwrap();
        out.flush().unwrap();
        i += 1;
    }
}

fn main() {
    let dir = arg("--dir", "/tmp/redb-crash");
    let quick = std::env::args().any(|a| a == "--quick-repair");
    let path = format!("{dir}/crash.redb");
    if std::env::args().any(|a| a == "--child") {
        child(&path, quick);
    }
    let kills: u64 = arg("--kills", "200").parse().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let _ = std::fs::remove_file(&path);
    let exe = std::env::current_exe().unwrap();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let (mut worst_open, mut total_lost, mut failures) = (Duration::ZERO, 0u64, 0u64);
    let mut max_last = 0;
    for k in 0..kills {
        let mut c = Command::new(&exe)
            .args(["--child", "--dir", &dir])
            .args(quick.then_some("--quick-repair"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = c.stdout.take().unwrap();
        // read the child's reports on a thread; kill after a random 20..400 ms
        let reader = std::thread::spawn(move || {
            let mut last: Option<u64> = None;
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(i) = l.trim().parse() {
                    last = Some(i);
                }
            }
            last
        });
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        std::thread::sleep(Duration::from_millis(20 + seed % 380));
        c.kill().unwrap();
        c.wait().unwrap();
        let reported = reader.join().unwrap();
        let t = Instant::now();
        let mut db = Database::create(&path).expect("reopen after kill");
        let open = t.elapsed();
        worst_open = worst_open.max(open);
        let integrity = db.check_integrity().unwrap_or(false);
        let r = db.begin_read().unwrap();
        let last = r
            .open_table(META)
            .ok()
            .and_then(|t| t.get("last").unwrap().map(|v| v.value()));
        let mut bad = vec![];
        if let Some(rep) = reported
            && last.is_none_or(|l| l < rep)
        {
            total_lost += rep - last.map_or(0, |l| l + 1) + 1;
            bad.push(format!(
                "child reported {rep} committed, database has last = {last:?}"
            ));
        }
        if let Some(l) = last {
            let d = r.open_table(DATA).unwrap();
            let n = d.len().unwrap();
            if n != l + 1 {
                bad.push(format!("{n} keys for last = {l}"));
            }
            for i in [0, l / 3, l / 2, l.saturating_sub(1), l] {
                if d.get(i).unwrap().map(|v| v.value().to_vec()) != Some(value(i)) {
                    bad.push(format!("key {i} missing or wrong"));
                }
            }
            if d.get(l + 1).unwrap().is_some() {
                bad.push(format!("key {} exists above last", l + 1));
            }
            max_last = l;
        }
        if !integrity {
            bad.push("check_integrity failed".into());
        }
        drop(r);
        drop(db);
        if !bad.is_empty() {
            failures += 1;
            println!("kill {k}: PROBLEM {bad:?}");
        }
    }
    // a full check of every key at the end
    let db = Database::create(&path).unwrap();
    let r = db.begin_read().unwrap();
    let d = r.open_table(DATA).unwrap();
    let mut wrong = 0;
    for i in 0..=max_last {
        if d.get(i).unwrap().map(|v| v.value().to_vec()) != Some(value(i)) {
            wrong += 1;
        }
    }
    println!(
        "redb crash check, quick-repair {}: {kills} kills, {} commits survived in total, {failures} kills with a problem, \
         {total_lost} reported commits lost, {wrong} wrong keys in the final full check, slowest reopen {:.1} ms",
        if quick { "on" } else { "off" },
        max_last + 1,
        worst_open.as_secs_f64() * 1e3
    );
    std::process::exit(if failures == 0 && wrong == 0 { 0 } else { 1 });
}
