//! How this disk and file system treat the file operations of the database, without the database:
//! sequential writes, small synced writes, and a small write far behind the end of what was written
//! (what follows when redb doubles its file), with and without a sparse file (Windows).
//!
//! Usage: cargo run --release --example disk_probe -- <directory> [MiB, default 128]
use redb::StorageBackend;
use std::time::Instant;

fn main() {
    let dir = std::env::args().nth(1).expect("a directory");
    let mib: u64 = std::env::args()
        .nth(2)
        .map_or(128, |s| s.parse().expect("MiB"));
    let path = std::path::Path::new(&dir).join("probe.bin");
    let len = mib << 20;
    for sparse in ["0", "1"] {
        // SAFETY: this program has one thread
        unsafe { std::env::set_var("QCHAIN_DB_SPARSE", sparse) };
        let _ = std::fs::remove_file(&path);
        let f = qchain::dbfile::DbFile::open(&path).unwrap();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
        println!("sparse file: {}", sparse == "1" && cfg!(windows));
        let t = Instant::now();
        f.set_len(len).unwrap();
        for i in 0..mib {
            f.write(i << 20, &vec![7; 1 << 20]).unwrap();
        }
        f.sync_data().unwrap();
        println!("  write {mib} MiB in order and sync: {:.0} ms", ms(t));
        let mut v: Vec<f64> = (0..50)
            .map(|i| {
                let t = Instant::now();
                f.write((i * 7919 % (len >> 12)) << 12, &[9; 4096]).unwrap();
                f.sync_data().unwrap();
                ms(t)
            })
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "  overwrite 4 KiB and sync: median {:.1} ms, slowest {:.1} ms",
            v[25], v[49]
        );
        let t = Instant::now();
        f.set_len(2 * len).unwrap();
        let grow = ms(t);
        let t = Instant::now();
        f.write(2 * len - 4096, &[9; 4096]).unwrap();
        let write = ms(t);
        let t = Instant::now();
        f.sync_data().unwrap();
        println!(
            "  double the file: {grow:.1} ms; then 4 KiB at its end: {write:.1} ms; sync: {:.1} ms",
            ms(t)
        );
    }
    std::fs::remove_file(&path).unwrap();
}
