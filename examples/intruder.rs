//! Test tool (tests/abuse.py): strangers without a stake who try to stop a node or to cut it off.
//!   cargo run --release --example intruder -- <what> <chain id> <seconds> <connections for each address> <address,address,...>
//! Every address is the same node under another local address, so each connection seems to come from another computer. What they do:
//!   addresses   say hello and name 1,000 other nodes, none of which exists
//!   liar        say hello under the address of somebody else (the last one in the list, which is not connected to)
//!   silent      finish the handshake and say nothing
//!   hoard       ask for old blocks again and again and read none of the answers
//!   blocks      ask for old blocks again and again and read them
//!   badtx       transactions with a wrong signature
//!   badvote     votes in the name of a validator with a wrong signature
//!   badcommit   the newest block as the next one, with votes that are none
//!   liars       say that they have transactions: invented ones, and every real one they hear of. They bring none
//!   free        evidence against a validator, false and not due yet, which costs no fee, each from a new address without a coin
//!   large       contracts of 64 KB that pay just enough and wait for one before them, from the wallets of the folder that is last in the list
//! At the end it prints how many connections it got and how many were still open.
use qchain::chain::{Evidence, SignedVote, Tx, TxKind};
use qchain::consensus::VoteKind;
use qchain::crypto::Keypair;
use qchain::p2p::{Msg, connect};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (what, chain) = (a[1].clone(), a[2].parse::<u32>().unwrap());
    let end = Instant::now() + Duration::from_secs(a[3].parse().unwrap());
    let each: usize = a[4].parse().unwrap();
    let mut to: Vec<String> = a[5].split(',').map(String::from).collect();
    let name = (["liar", "large"].contains(&what.as_str())).then(|| to.pop().unwrap());
    let (got, open) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let mut all = vec![];
    for (i, addr) in to.iter().enumerate() {
        for j in 0..each {
            let (addr, what, name) = (addr.clone(), what.clone(), name.clone());
            let (got, open) = (got.clone(), open.clone());
            all.push(std::thread::spawn(move || {
                // a node takes a new connection from one address every two seconds, after a few at once
                std::thread::sleep(Duration::from_millis(j.saturating_sub(4) as u64 * 2100));
                while Instant::now() < end {
                    let s = TcpStream::connect(&addr);
                    let done = s.and_then(|s| connect(s, &Keypair::generate(), chain));
                    if let Ok((r, w, _)) = done {
                        got.fetch_add(1, Relaxed);
                        open.fetch_add(1, Relaxed);
                        let _ = work(&what, chain, end, i * each + j, name.clone(), r, w);
                        if Instant::now() < end {
                            open.fetch_sub(1, Relaxed);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(2100));
                }
            }));
        }
    }
    for t in all {
        t.join().unwrap();
    }
    println!(
        "{what}: {} connections, {} open at the end",
        got.load(Relaxed),
        open.load(Relaxed)
    );
}

fn work(
    what: &str,
    chain: u32,
    end: Instant,
    n: usize,
    name: Option<String>,
    mut r: qchain::p2p::Reader,
    mut w: qchain::p2p::Writer,
) -> std::io::Result<()> {
    let hello = Msg::Hello {
        height: 0,
        listen: name.clone().filter(|_| what == "liar"),
    };
    // what a node says is read here, so that it never waits for us; `hoard` reads nothing
    let (tx, answers) = std::sync::mpsc::channel();
    if what != "hoard" {
        std::thread::spawn(move || while r.recv().is_ok_and(|m| tx.send(m).is_ok()) {});
    }
    let ask = |w: &mut qchain::p2p::Writer, m: Msg, f: &dyn Fn(&Msg) -> bool| {
        w.send(&m)?;
        loop {
            match answers.recv_timeout(Duration::from_secs(5)) {
                Ok(m) if f(&m) => return Ok(m),
                Ok(_) => {}
                Err(_) => return Err(std::io::Error::other("no answer")),
            }
        }
    };
    let m = match what {
        "liars" => {
            w.send(&hello)?;
            w.send(&Msg::Peers(vec![qchain::compact::FEATURE.into()]))?;
            let (mut k, mut begin) = (0u64, None::<Instant>);
            while Instant::now() < end {
                if begin.is_none_or(|b| b.elapsed() > Duration::from_secs(5)) {
                    begin = Some(Instant::now());
                    for _ in 0..20 {
                        let id = |i: u64| {
                            let x = (n as u64) << 40 | (k + i);
                            qchain::crypto::sha3(&x.to_le_bytes())
                        };
                        w.send(&Msg::HaveTxs((0..1000).map(id).collect()))?;
                        k += 1000;
                    }
                    w.send(&Msg::GetStatus)?;
                }
                match answers.recv_timeout(Duration::from_millis(100)) {
                    Ok(Msg::HaveTxs(l)) => w.send(&Msg::HaveTxs(l))?,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(std::io::Error::other("closed"));
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        "free" => {
            let v = ask(&mut w, Msg::GetValidators, &|m| {
                matches!(m, Msg::Validators { .. })
            })?;
            let Msg::Validators { height, list, .. } = v else {
                unreachable!()
            };
            w.send(&hello)?;
            while Instant::now() < end {
                let e = Evidence {
                    offender: list[0].0,
                    kind: VoteKind::Prevote,
                    height,
                    round: 0,
                    hash_a: None,
                    sig_a: vec![1; 3309],
                    hash_b: Some([1; 32]),
                    sig_b: vec![2; 3309],
                };
                let kind = TxKind::Evidence(Box::new(e));
                w.send(&Msg::Tx(Tx::build(&Keypair::generate(), kind, 0, 5, chain)))?;
                std::thread::sleep(Duration::from_millis(3));
            }
            return Ok(());
        }
        "large" => {
            w.send(&hello)?;
            let dir = std::path::PathBuf::from(name.expect("a folder"));
            for i in 0..40 {
                let k = Keypair::from_seed(&qchain::node::load_seed(&dir, &format!("w{i}")));
                for nonce in 1..=64u8 {
                    let mut code = vec![nonce; 64 << 10];
                    code[0] = i;
                    let kind = TxKind::Deploy {
                        code,
                        input: vec![],
                        gas: 1,
                        admin: None,
                    };
                    w.send(&Msg::Tx(Tx::build(&k, kind, 1, nonce as u64, chain)))?;
                }
            }
            std::thread::sleep(end.saturating_duration_since(Instant::now()));
            return Ok(());
        }
        "silent" => {
            while Instant::now() < end {
                match answers.recv_timeout(Duration::from_millis(200)) {
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(std::io::Error::other("closed"));
                    }
                    _ => continue,
                }
            }
            return Ok(());
        }
        "addresses" | "liar" => {
            w.send(&hello)?;
            for k in 0..(if what == "liar" { 0 } else { 20 }) {
                let l = (0..50)
                    .map(|i| format!("1.{}.{k}.{i}:9", n % 200))
                    .collect();
                w.send(&Msg::Peers(l))?;
            }
            while Instant::now() < end {
                w.send(&Msg::GetStatus)?;
                std::thread::sleep(Duration::from_secs(2));
            }
            return Ok(());
        }
        "hoard" | "blocks" => Msg::GetBlocks { from: 1 },
        "badtx" => {
            let k = Keypair::generate();
            let mut t = Tx::new(&k, [7; 32], 1, 1, 0, chain);
            t.sig[100] ^= 1;
            Msg::Tx(t)
        }
        "badvote" | "badcommit" => {
            let Msg::Validators { height, list, .. } = ask(&mut w, Msg::GetValidators, &|m| {
                matches!(m, Msg::Validators { .. })
            })?
            else {
                unreachable!()
            };
            if what == "badcommit" {
                let Msg::Blocks(l) = ask(
                    &mut w,
                    Msg::GetBlocks {
                        from: height.max(2) - 1,
                    },
                    &|m| matches!(m, Msg::Blocks(_)),
                )?
                else {
                    unreachable!()
                };
                let mut b = l
                    .into_iter()
                    .max_by_key(|b| b.votes.len() + b.last_commit.len())
                    .unwrap();
                if b.votes.is_empty() {
                    b.votes = b.last_commit.clone();
                }
                w.send(&hello)?;
                let mut seen = height;
                while Instant::now() < end {
                    // the height must be the next one, or it costs the node nothing
                    while let Ok(m) = answers.try_recv() {
                        if let Msg::Status { height, .. } = m {
                            seen = height;
                        }
                    }
                    b.header.height = seen + 1;
                    for _ in 0..40 {
                        w.send(&Msg::Commit(b.clone()))?;
                    }
                    w.send(&Msg::GetStatus)?;
                    std::thread::sleep(Duration::from_millis(90));
                }
                return Ok(());
            }
            Msg::Vote(SignedVote {
                validator: list[n % list.len()].0,
                kind: VoteKind::Prevote,
                height: height + 1,
                round: 0,
                hash: Some([n as u8; 32]),
                sig: vec![9; 3309],
            })
        }
        _ => panic!("what?"),
    };
    w.send(&hello)?;
    let (mut m, mut sent, begin) = (m, 0u64, Instant::now());
    // just below what a node allows one connection
    let cost = if matches!(m, Msg::GetBlocks { .. }) {
        20.0
    } else {
        1.0
    };
    let mut height = 0;
    while Instant::now() < end {
        while (sent as f64) * cost > 1500.0 + 480.0 * begin.elapsed().as_secs_f64() {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Msg::Vote(v) = &mut m {
            while let Ok(a) = answers.try_recv() {
                match a {
                    Msg::Status { height: h, .. } => height = h,
                    Msg::CompactCommit(c) => height = c.block.header.height,
                    _ => {}
                }
            }
            v.height = v.height.max(height + 1);
            if sent % 200 == 0 {
                w.send(&Msg::GetStatus)?;
            }
        } else {
            while answers.try_recv().is_ok() {}
        }
        if let Msg::Tx(t) = &mut m {
            t.body.nonce = sent; // another transaction each time
        }
        w.send(&m)?;
        sent += 1;
    }
    Ok(())
}
