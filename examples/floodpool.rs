//! Bounded-concurrency load tool for the thousands-of-addresses test (not committed): cycles through many local target
//! addresses (each becomes a distinct source the node sees) with a fixed worker pool, doing the real handshake + Hello, so a
//! node sees tens of thousands of distinct source groups without the attacker needing one thread per address.
//! args: <chain> <seconds> <workers> <base_port,base_port,...> <N addresses> <mode: hello|churn>
use qchain::crypto::Keypair;
use qchain::p2p::{Msg, connect};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let chain: u32 = a[1].parse().unwrap();
    let end = Instant::now() + Duration::from_secs(a[2].parse().unwrap());
    let workers: usize = a[3].parse().unwrap();
    let ports: Vec<u16> = a[4].split(',').map(|p| p.parse().unwrap()).collect();
    let n: usize = a[5].parse().unwrap();
    let churn = a.get(6).map(|s| s == "churn").unwrap_or(false);
    let (ok, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let next = Arc::new(AtomicUsize::new(0));
    let mut hs = vec![];
    for _ in 0..workers {
        let (ok, done, next, ports) = (ok.clone(), done.clone(), next.clone(), ports.clone());
        hs.push(std::thread::spawn(move || {
            while Instant::now() < end {
                let i = next.fetch_add(1, Relaxed) % n;
                let a = i / 250;
                let b = i % 250;
                let addr = format!("{}.{}.0.1:{}", 11 + a, b, ports[i % ports.len()]);
                done.fetch_add(1, Relaxed);
                let s = match TcpStream::connect_timeout(
                    &addr.parse().unwrap(),
                    Duration::from_secs(3),
                ) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                if let Ok((mut r, mut w, _)) = connect(s, &Keypair::generate(), chain) {
                    ok.fetch_add(1, Relaxed);
                    let _ = w.send(&Msg::Hello {
                        height: 0,
                        listen: None,
                    });
                    if churn {
                        continue; // drop at once, come back from the next address
                    }
                    // hold the slot: read until the node drops us or time is up
                    r.set_timeout(Some(Duration::from_secs(2)));
                    while Instant::now() < end {
                        if r.recv().is_err() {
                            break;
                        }
                    }
                }
            }
        }));
    }
    for h in hs {
        let _ = h.join();
    }
    println!(
        "tried {} handshakes, {} completed",
        done.load(Relaxed),
        ok.load(Relaxed)
    );
}
