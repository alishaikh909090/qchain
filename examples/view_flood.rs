//! Review tool (AUDIT_PREP.md F27): one P2P client connection sends N read-only `View` calls of a
//! contract's `spin` method (tests/contracts/spin.wasm loops forever, so each uses all of VIEW_GAS),
//! optionally paced at R per second, and reports how many were answered.
//!   cargo run --release --example view_flood -- <node ip:port> <chain id> <contract hex> <N> [R]
use qchain::crypto::Keypair;
use qchain::p2p::Msg;
use std::net::TcpStream;
use std::time::{Duration, Instant};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (node, chain_id, contract, n): (&str, u32, &str, usize) =
        (&a[1], a[2].parse().unwrap(), &a[3], a[4].parse().unwrap());
    // optional 5th arg: messages per second (stay under the node's per-connection rate limit)
    let rate: f64 = a.get(5).map(|x| x.parse().unwrap()).unwrap_or(0.0);
    let mut c_bytes = [0u8; 32];
    for i in 0..32 {
        c_bytes[i] = u8::from_str_radix(&contract[2 * i..2 * i + 2], 16).unwrap();
    }
    let key = Keypair::generate();
    let (mut r, mut w, _) =
        qchain::p2p::connect(TcpStream::connect(node).unwrap(), &key, chain_id).expect("connect");
    r.set_timeout(Some(Duration::from_secs(60)));
    let reader = std::thread::spawn(move || {
        let mut got = 0usize;
        while let Ok(m) = r.recv() {
            if matches!(m, Msg::ViewResult { .. }) {
                got += 1;
            }
        }
        got
    });
    let t = Instant::now();
    let mut sent = 0;
    for _ in 0..n {
        let m = Msg::View {
            contract: c_bytes,
            method: "spin".into(),
            input: vec![],
            caller: [0; 32],
        };
        if w.send(&m).is_err() {
            break;
        }
        if rate > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(1.0 / rate));
        }
        sent += 1;
    }
    std::thread::sleep(Duration::from_secs(3));
    w.close();
    let got = reader.join().unwrap();
    println!("sent {sent} views, answered {got}, in {:.2?}", t.elapsed());
}
