//! The encrypted-transport handshake over real loopback TCP, with a hostile peer on the other end.
//!   mode 0: hostile INITIATOR — our `accept` reads attacker bytes (raw stream)
//!   mode 1: hostile INITIATOR, framed — attacker chooses the payloads of handshake messages 1 and 3
//!   mode 2: hostile RESPONDER — our `connect` sends a real message 1 and reads attacker bytes back
//! Property: never panics, never hangs (the peer closes after sending), never completes a session
//! (the attacker has no valid signature).
#![no_main]
use libfuzzer_sys::fuzz_target;
use qchain::crypto::Keypair;
use qchain::p2p;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::thread;

fn key() -> &'static Keypair {
    static K: OnceLock<Keypair> = OnceLock::new();
    K.get_or_init(|| Keypair::from_seed(&[9; 32]))
}

fn framed(parts: &[&[u8]]) -> Vec<u8> {
    let mut v = vec![];
    for p in parts {
        v.extend_from_slice(&(p.len() as u32).to_be_bytes());
        v.extend_from_slice(p);
    }
    v
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, d)) = data.split_first() else { return };
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = l.local_addr().unwrap();
    match mode % 3 {
        0 | 1 => {
            let bytes = if mode % 3 == 0 {
                d.to_vec()
            } else {
                let cut = d.first().map(|&c| c as usize * d.len() / 256).unwrap_or(0).min(d.len());
                framed(&[&d[..cut], &d[cut..]])
            };
            let peer = thread::spawn(move || {
                let mut c = TcpStream::connect(at).unwrap();
                let _ = c.write_all(&bytes);
                let _ = c.shutdown(Shutdown::Write);
                let mut sink = vec![];
                let _ = c.read_to_end(&mut sink);
            });
            let (s, _) = l.accept().unwrap();
            let r = p2p::accept(s, key(), 77);
            assert!(r.is_err(), "handshake completed with an unauthenticated peer");
            drop(r);
            peer.join().unwrap();
        }
        _ => {
            let bytes = d.to_vec();
            let peer = thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let mut len = [0u8; 4];
                if s.read_exact(&mut len).is_ok() {
                    let mut hs1 = vec![0u8; u32::from_be_bytes(len) as usize];
                    let _ = s.read_exact(&mut hs1);
                }
                let _ = s.write_all(&bytes);
                let _ = s.shutdown(Shutdown::Write);
                let mut sink = vec![];
                let _ = s.read_to_end(&mut sink);
            });
            let c = TcpStream::connect(at).unwrap();
            let r = p2p::connect(c, key(), 77);
            assert!(r.is_err(), "handshake completed with an unauthenticated responder");
            drop(r);
            peer.join().unwrap();
        }
    }
});
