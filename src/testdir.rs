//! A folder of its own for a test. The contract tests are compiled twice, once per protocol, so a counter or a
//! fixed name inside them gives the same folder to two tests that run at the same time.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// A new, empty folder. No two calls of one run get the same one.
pub fn fresh(name: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    loop {
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("qchain-{name}-{}-{n}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            // left by an earlier run whose process had the same number
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
}

#[test]
fn every_call_gives_another_empty_folder() {
    let all: std::collections::BTreeSet<PathBuf> = std::thread::scope(|s| {
        let t: Vec<_> = (0..8)
            .map(|_| s.spawn(|| (0..50).map(|_| fresh("itself")).collect::<Vec<_>>()))
            .collect();
        t.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(all.len(), 400);
    for dir in &all {
        // refuses a folder that is not empty
        std::fs::remove_dir(dir).unwrap();
    }
}
