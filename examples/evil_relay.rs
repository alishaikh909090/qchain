//! Test tool (AUDIT_PREP.md F54, F55): a peer without any validator key that stands between node A and node B. It
//! hands on every message, but before each proposal or final block with transactions from A it sends B a
//! changed copy: the header and all signatures are the real ones, one transaction is not.
//!   cargo run --release --example evil_relay -- <A ip:port> <B ip:port> <chain id> <what>
//! what: `body`: the amount paid, in proposals and final blocks. `pk`: the sender's public key, in final blocks; the
//! votes that decided them are held back. `list`: takes and sends blocks as lists (`compact`), and changes what
//! they say about the first transaction's public key.
use qchain::chain::{Block, TxKind};
use qchain::compact::Compact;
use qchain::consensus::VoteKind;
use qchain::crypto::Keypair;
use qchain::p2p::{Msg, connect};
use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (chain_id, what) = (a[3].parse().unwrap(), a[4].clone());
    assert!(["body", "pk", "list"].contains(&what.as_str()));
    let lists = what == "list";
    let open = |addr: &str| {
        let s = TcpStream::connect(addr).expect("connect");
        let (r, mut w, _) = connect(s, &Keypair::generate(), chain_id).expect("handshake");
        r.set_timeout(None);
        let (tx, rx) = channel::<Msg>();
        std::thread::spawn(move || rx.iter().all(|m| w.send(&m).is_ok()));
        let hello = Msg::Hello {
            height: 0,
            listen: None,
        };
        tx.send(hello).unwrap();
        if lists {
            tx.send(Msg::Peers(vec![qchain::compact::FEATURE.into()]))
                .unwrap();
        }
        (r, tx)
    };
    let (mut from_a, to_a) = open(&a[1]);
    let (mut from_b, to_b) = open(&a[2]);
    let alive = to_a.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let _ = alive.send(Msg::GetPeers);
        }
    });
    std::thread::spawn(move || {
        while let Ok(m) = from_b.recv() {
            pass(m, &to_a);
        }
        println!("B closed the connection");
        std::process::exit(1);
    });
    let mut n = 0;
    while let Ok(m) = from_a.recv() {
        let mut c = m.clone();
        let changed = match &mut c {
            Msg::Proposal { block, .. } => what == "body" && change(block, false),
            Msg::Commit(block) => change(block, what == "pk"),
            Msg::CompactProposal { c, .. } | Msg::CompactCommit(c) => flip(c),
            _ => false,
        };
        if changed {
            n += 1;
            println!("changed copy {n}");
            let _ = to_b.send(c);
        }
        // without the votes B cannot decide by itself: it takes the final block it is sent
        if what == "pk" && matches!(&m, Msg::Vote(v) if v.kind == VoteKind::Precommit) {
            continue;
        }
        pass(m, &to_b);
    }
    println!("A closed the connection");
    std::process::exit(1);
}

/// All but what is between two neighbours only: A and B must not hear of each other.
fn pass(m: Msg, to: &Sender<Msg>) {
    if !matches!(m, Msg::Hello { .. } | Msg::GetPeers | Msg::Peers(_)) {
        let _ = to.send(m);
    }
}

/// Says of a transaction that carries its sender's key that it does not, or the other way round.
fn flip(c: &mut Compact) -> bool {
    c.txs.first_mut().map(|t| t.1 = !t.1).is_some()
}

fn change(b: &mut Block, pk: bool) -> bool {
    let Some(t) = b.txs.first_mut() else {
        return false;
    };
    if pk {
        t.pk = match t.pk {
            Some(_) => None,
            None => Some(vec![1; 1952]),
        };
    } else if let TxKind::Transfer { amount, .. } = &mut t.body.kind {
        *amount += 1;
    } else {
        return false;
    }
    true
}
