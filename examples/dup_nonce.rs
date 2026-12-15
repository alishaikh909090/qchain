//! Review tool (AUDIT_PREP.md F32): send three different transfers with the same (sender, nonce);
//! the node must accept one and refuse the others.
//!   cargo run --release --example dup_nonce -- <node ip:port> <chain id> <plain seed file> <nonce>
use qchain::chain::Tx;
use qchain::crypto::Keypair;
use qchain::p2p::Msg;
use std::net::TcpStream;
use std::time::Duration;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let seed: [u8; 32] = hex::decode(std::fs::read_to_string(&a[3]).unwrap().trim())
        .unwrap()
        .try_into()
        .unwrap();
    let kp = Keypair::from_seed(&seed);
    let cid: u32 = a[2].parse().unwrap();
    let nonce: u64 = a[4].parse().unwrap();
    let (mut r, mut w, _) = qchain::p2p::connect(
        TcpStream::connect(&a[1]).unwrap(),
        &Keypair::generate(),
        cid,
    )
    .unwrap();
    r.set_timeout(Some(Duration::from_secs(5)));
    for amount in [11u64, 12, 13] {
        let mut t = Tx::new(&kp, [9; 32], amount, 1, nonce, cid);
        t.pk = Some(kp.pk.clone());
        w.send(&Msg::Tx(t)).unwrap();
        loop {
            match r.recv() {
                Ok(Msg::Ack(s)) => {
                    println!("amount {amount}: {s}");
                    break;
                }
                Ok(_) => {}
                Err(e) => {
                    println!("err {e}");
                    break;
                }
            }
        }
    }
}
