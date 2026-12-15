//! Review tool (AUDIT_PREP.md F26): ask a node for blocks from height H and report how many blocks and
//! bytes the reply holds (it must fit one 16 MiB frame).
//!   cargo run --release --example sync_probe -- <node ip:port> <chain id> <from height>
use qchain::crypto::Keypair;
use qchain::p2p::Msg;
use std::net::TcpStream;
use std::time::{Duration, Instant};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let from: u64 = a[3].parse().unwrap();
    let (mut r, mut w, _) = qchain::p2p::connect(
        TcpStream::connect(&a[1]).unwrap(),
        &Keypair::generate(),
        a[2].parse().unwrap(),
    )
    .unwrap();
    r.set_timeout(Some(Duration::from_secs(20)));
    let t = Instant::now();
    w.send(&Msg::GetBlocks { from }).unwrap();
    loop {
        match r.recv() {
            Ok(Msg::Blocks(v)) => {
                let n = qchain::codec::to_vec(&Msg::Blocks(v.clone()))
                    .unwrap()
                    .len();
                println!(
                    "Blocks: {} blocks, {} bytes, heights {:?}..{:?}, {:?}",
                    v.len(),
                    n,
                    v.first().map(|b| b.header.height),
                    v.last().map(|b| b.header.height),
                    t.elapsed()
                );
                break;
            }
            Ok(m) => println!("other msg: {:?}", std::mem::discriminant(&m)),
            Err(e) => {
                println!("error: {e} after {:?}", t.elapsed());
                break;
            }
        }
    }
}
