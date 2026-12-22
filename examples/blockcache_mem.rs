//! Where does a node's memory go as blocks pass through the block cache? (Phase 1 review, item 2.)
//! Replays the blocks of a real node's block log (decoded from its segment files) through a
//! `BlockLog` exactly as `Chain::install` does: push the block with its votes, drop the votes of the
//! block before it, record it as written to disk. Every 500 blocks it prints:
//!   blocks held and the cache's own estimate of their heap bytes (`heap_bytes`);
//!   glibc's view of the heap: bytes in use (uordblks + hblkhd) and free inside the heap (fordblks);
//!   the process's resident memory.
//! If "in use" tracks the estimate and stops growing when the cache is full while RSS keeps rising,
//! the growth is allocator fragmentation, not data. If "in use" keeps rising, something is kept.
//!
//! Usage: cargo run --release --example blockcache_mem -- <node-dir>/blocks [cache MiB, default 64]
use qchain::blocklog::{BlockLog, BlockReader};
use qchain::chain::Block;
use std::sync::Arc;

/// glibc's (bytes in use, bytes free inside the heap). Other C libraries have no `mallinfo2`: `None`.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn heap() -> Option<(usize, usize)> {
    #[repr(C)]
    #[derive(Default)]
    struct MallInfo2 {
        arena: usize,
        ordblks: usize,
        smblks: usize,
        hblks: usize,
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }
    unsafe extern "C" {
        fn mallinfo2() -> MallInfo2;
    }
    let m = unsafe { mallinfo2() };
    Some((m.uordblks + m.hblkhd, m.fordblks))
}
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn heap() -> Option<(usize, usize)> {
    None
}

fn rss_mib() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map_or(0.0, |kb| kb / 1024.0)
}

/// Blocks "on disk": kept encoded, decoded on every read (what the node's store does).
struct Disk(Vec<Vec<u8>>);
impl BlockReader for Disk {
    fn read_range(&self, start: usize, end: usize) -> std::io::Result<Vec<Block>> {
        (start..end)
            .map(|h| {
                qchain::store::parse_record(&self.0[h - 1])
                    .map(|(b, _)| b)
                    .map_err(std::io::Error::other)
            })
            .collect()
    }
}

fn main() {
    if heap().is_none() {
        eprintln!("this measurement needs Linux with glibc (mallinfo2, /proc/self/status)");
        std::process::exit(1);
    }
    let dir = std::env::args()
        .nth(1)
        .expect("path to a node's blocks/ directory");
    let mib: usize = std::env::args()
        .nth(2)
        .map(|s| s.parse().unwrap())
        .unwrap_or(64);
    // every record of every segment, in order
    let mut segs: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "qlog"))
        .collect();
    segs.sort();
    let mut recs: Vec<Vec<u8>> = vec![];
    for p in segs {
        let b = std::fs::read(p).unwrap();
        let mut o = 0;
        while let Ok((_, n)) = qchain::store::parse_record(&b[o..]) {
            recs.push(b[o..o + n as usize].to_vec());
            o += n as usize;
        }
    }
    let blocks: Vec<Block> = recs
        .iter()
        .map(|r| qchain::store::parse_record(r).unwrap().0)
        .collect();
    println!(
        "{} blocks from the log, cache {mib} MiB; columns: height, blocks held, estimate MiB, heap in use MiB, free in heap MiB, RSS MiB",
        blocks.len()
    );
    let genesis = {
        let mut g = blocks[0].clone();
        g.header.height = 0;
        g
    };
    let disk = Arc::new(Disk(recs.clone()));
    let mut log = BlockLog::new(genesis);
    log.attach_disk(disk, 0, mib << 20);
    for i in 0..blocks.len() {
        // the node keeps the tip with its votes: those are the next block's last_commit
        let mut b = blocks[i].clone();
        b.votes = blocks
            .get(i + 1)
            .map(|n| n.last_commit.clone())
            .unwrap_or_default();
        log.push(b);
        let n = log.len();
        if n >= 3 {
            log.drop_votes(n - 2);
            log.note_written(n - 2);
        }
        if (i + 1) % 500 == 0 || i + 1 == blocks.len() {
            let (used, free) = heap().unwrap_or_default();
            println!(
                "{:>6} {:>6} {:>8.1} {:>8.1} {:>8.1} {:>8.1}",
                i + 1,
                log.in_memory(),
                log.bytes_in_memory() as f64 / 1048576.0,
                used as f64 / 1048576.0,
                free as f64 / 1048576.0,
                rss_mib()
            );
        }
    }
}
