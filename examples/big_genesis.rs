//! For tests with a large state: adds `n` synthetic accounts (balance 1 to 1000, nobody has their keys) to
//! the genesis file of a new test network, before any node has started on it.
//!
//! Usage: qchain init --plaintext --dir D ...; cargo run --release --example big_genesis -- D/genesis.bin 1000000
use qchain::chain::{genesis_from_bytes, genesis_to_bytes};
use qchain::crypto::sha3;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n: u64 = a[2].parse().expect("a number of accounts");
    let (mut g, protocol) = genesis_from_bytes(&std::fs::read(&a[1]).unwrap()).expect("genesis");
    g.alloc.extend((0..n).map(|i| {
        (
            sha3(&[b"big_genesis", &i.to_le_bytes()[..]].concat()),
            1 + i % 1000,
        )
    }));
    std::fs::write(&a[1], genesis_to_bytes(&g, protocol)).unwrap();
    println!("{} accounts in genesis", g.alloc.len());
}
