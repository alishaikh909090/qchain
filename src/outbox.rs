//! What waits to be sent to one peer. Consensus messages, blocks and answers go first, relayed transactions when
//! nothing else waits: on a slow line a vote must not stand behind megabytes of transactions, or no block
//! becomes final while there is load (found between two home connections, BENCHMARKS.md 2026-12-23).
use crate::p2p::Msg;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

/// Messages of each kind that may wait. More of the first kind: the peer is too slow and is dropped.
/// More transactions: the new one is not relayed to it. If it is put in a block, the peer asks for it.
pub const CAPACITY: usize = 4096;

#[derive(Default)]
struct Queue {
    first: VecDeque<Msg>,
    txs: VecDeque<Msg>,
    senders: usize,
    closed: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

/// The sending half; when the last one is dropped, `Drain` ends after what must still go out.
pub struct Outbox(Shared);
/// The connection's half: an iterator that waits for the next message.
pub struct Drain(Shared);

/// The queue is full: the peer cannot keep up.
#[derive(Debug, PartialEq)]
pub struct Full;

pub fn outbox() -> (Outbox, Drain) {
    let s = Shared::default();
    s.0.lock().unwrap().senders = 1;
    (Outbox(s.clone()), Drain(s))
}

impl Outbox {
    pub fn send(&self, m: Msg) -> Result<(), Full> {
        let mut q = self.0.0.lock().unwrap();
        if q.closed {
            return Ok(()); // the connection is over; the node hears of that separately
        }
        if matches!(m, Msg::Tx(_) | Msg::Txs(..)) {
            if q.txs.len() < CAPACITY {
                q.txs.push_back(m);
            }
        } else if q.first.len() < CAPACITY {
            q.first.push_back(m);
        } else {
            return Err(Full);
        }
        self.0.1.notify_one();
        Ok(())
    }
    /// Messages of the first kind that wait: 0 on a line that keeps up.
    pub fn waiting(&self) -> usize {
        self.0.0.lock().unwrap().first.len()
    }
}

impl Clone for Outbox {
    fn clone(&self) -> Outbox {
        self.0.0.lock().unwrap().senders += 1;
        Outbox(self.0.clone())
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        if let Ok(mut q) = self.0.0.lock() {
            q.senders -= 1;
        }
        self.0.1.notify_one();
    }
}

impl Iterator for Drain {
    type Item = Msg;
    fn next(&mut self) -> Option<Msg> {
        let mut q = self.0.0.lock().unwrap();
        loop {
            if let Some(m) = q.first.pop_front() {
                return Some(m);
            }
            if q.senders == 0 {
                return None;
            }
            if let Some(m) = q.txs.pop_front() {
                return Some(m);
            }
            q = self.0.1.wait(q).unwrap();
        }
    }
}

impl Drop for Drain {
    fn drop(&mut self) {
        if let Ok(mut q) = self.0.0.lock() {
            q.closed = true;
            q.first.clear();
            q.txs.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::Tx;
    use crate::crypto::Keypair;

    #[test]
    fn transactions_wait_for_everything_else() {
        let k = Keypair::generate();
        let tx = || Msg::Tx(Tx::new(&k, [1; 32], 1, 1, 0, 7));
        let (o, mut d) = outbox();
        for _ in 0..3 {
            o.send(tx()).unwrap();
        }
        o.send(Msg::GetPeers).unwrap();
        o.send(Msg::GetStatus).unwrap();
        assert_eq!(o.waiting(), 2);
        assert!(matches!(d.next(), Some(Msg::GetPeers)));
        assert!(matches!(d.next(), Some(Msg::GetStatus)));
        assert!(matches!(d.next(), Some(Msg::Tx(_))));
        o.send(Msg::GetPeers).unwrap();
        assert!(matches!(d.next(), Some(Msg::GetPeers)));
        assert!(matches!(d.next(), Some(Msg::Tx(_))));
        // too many transactions are left out, too much of the rest is an error
        for _ in 0..CAPACITY + 5 {
            o.send(tx()).unwrap();
        }
        for _ in 0..CAPACITY {
            o.send(Msg::GetPeers).unwrap();
        }
        assert_eq!(o.send(Msg::GetPeers), Err(Full));
        // when no sender is left, what must go out still does
        let again = o.clone();
        drop(o);
        drop(again);
        assert_eq!(d.by_ref().count(), CAPACITY);
        // and nothing is kept for a connection that ended
        let (o, d) = outbox();
        drop(d);
        o.send(Msg::GetPeers).unwrap();
        assert_eq!(o.waiting(), 0);
        // a waiting connection is woken by a message and by the end
        let (o, d) = outbox();
        let t = std::thread::spawn(move || d.count());
        std::thread::sleep(std::time::Duration::from_millis(50));
        o.send(tx()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(o);
        assert_eq!(t.join().unwrap(), 1);
    }
}
