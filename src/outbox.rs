//! What waits to be sent to one peer. Consensus messages, blocks and answers go first, relayed transactions when
//! nothing else waits: on a slow line a vote must not stand behind megabytes of transactions, or no block
//! becomes final while there is load (found between two home connections, BENCHMARKS.md 2026-12-23).
use crate::p2p::Msg;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

/// Messages of each kind that may wait. More of the first kind: the peer is too slow and is dropped.
/// More transactions: the new one is not relayed to it. If it is put in a block, the peer asks for it.
pub const CAPACITY: usize = 4096;
/// Bytes of the first kind that may wait. Up to v0.33 only their number was limited, and somebody who asked for old blocks again and again and
/// read none of them made the node keep 8 MB for each (AUDIT_PREP F64).
const MAX_BYTES: usize = 32 << 20;

/// About how many bytes a message takes; what is small anyway counts a little.
fn weight(m: &Msg) -> usize {
    const TX: usize = 6000;
    const VOTE: usize = 3400;
    let block = |b: &crate::chain::Block| {
        let code: usize = b.txs.iter().map(|t| crate::chain::contract_load(t).1).sum();
        400 + b.txs.len() * TX + code + (b.votes.len() + b.last_commit.len()) * VOTE
    };
    200 + match m {
        Msg::Proposal { block: b, .. } | Msg::Commit(b) => block(b),
        Msg::Blocks(l) => l.iter().map(block).sum(),
        Msg::CompactProposal { c, .. } | Msg::CompactCommit(c) => {
            block(&c.block) + c.txs.len() * 40
        }
        Msg::BlockTxs { txs, .. } => {
            let code = |t: &crate::chain::Tx| crate::chain::contract_load(t).1;
            txs.iter().map(|(_, t)| TX + code(t)).sum()
        }
        Msg::Vote(_) => VOTE,
        Msg::Validators {
            list,
            unbonding,
            delegations,
            ..
        } => list.len() * 2200 + unbonding.len() * 100 + delegations.len() * 80,
        Msg::HaveTxs(l) | Msg::GetTxs(l) => l.len() * 32,
        Msg::Peers(l) => l.len() * 40,
        Msg::ViewResult { ret, error, .. } => ret.len() + error.len(),
        Msg::Receipt(Some((_, r))) => {
            r.ret.len() + r.events.iter().map(|e| 100 + e.data.len()).sum::<usize>()
        }
        _ => 0,
    }
}

#[derive(Default)]
struct Queue {
    first: VecDeque<Msg>,
    txs: VecDeque<Msg>,
    /// `weight` of all in `first`
    bytes: usize,
    /// what was taken last, and is on its way out, is old blocks
    blocks_out: bool,
    /// a thread is reading old blocks for this peer
    promised: bool,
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
        } else if q.first.len() < CAPACITY && (q.bytes < MAX_BYTES || q.first.is_empty()) {
            q.bytes += weight(&m);
            q.promised &= !matches!(m, Msg::Blocks(_));
            q.first.push_back(m);
        } else {
            return Err(Full);
        }
        self.0.1.notify_one();
        Ok(())
    }
    /// Old blocks are being read for this peer (or, with `false`, there are none).
    pub fn promise_blocks(&self, yes: bool) {
        self.0.0.lock().unwrap().promised = yes;
    }
    /// Old blocks that were asked for are being read or sent, or wait to be sent.
    pub fn has_blocks(&self) -> bool {
        let q = self.0.0.lock().unwrap();
        q.promised || q.blocks_out || q.first.iter().any(|m| matches!(m, Msg::Blocks(_)))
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
        q.blocks_out = false;
        loop {
            if let Some(m) = q.first.pop_front() {
                q.bytes -= weight(&m);
                q.blocks_out = matches!(m, Msg::Blocks(_));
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
    fn a_peer_that_does_not_read_costs_only_so_much() {
        let (o, mut d) = outbox();
        let large = || Msg::HaveTxs(vec![[7; 32]; 100_000]); // 3.2 MB
        let n = (0..40).take_while(|_| o.send(large()).is_ok()).count();
        assert!((10..=12).contains(&n), "{n}");
        // there is room again when it has read
        d.next().unwrap();
        d.next().unwrap();
        o.send(large()).unwrap();
        assert_eq!(d.0.0.lock().unwrap().bytes, (n - 1) * weight(&large()));
        // one that is larger than all of the room goes when nothing else waits
        let (o, _d) = outbox();
        o.send(Msg::HaveTxs(vec![[7; 32]; 2_000_000])).unwrap();
        assert_eq!(o.send(Msg::GetPeers), Err(Full));
    }

    #[test]
    fn old_blocks_are_under_way_until_they_are_sent() {
        let (o, mut d) = outbox();
        assert!(!o.has_blocks());
        o.promise_blocks(true);
        assert!(o.has_blocks()); // being read
        o.send(Msg::Blocks(vec![])).unwrap();
        o.send(Msg::GetPeers).unwrap();
        assert!(o.has_blocks()); // waiting
        assert!(matches!(d.next(), Some(Msg::Blocks(_))) && o.has_blocks()); // on the way
        assert!(matches!(d.next(), Some(Msg::GetPeers)) && !o.has_blocks());
        o.promise_blocks(true);
        o.promise_blocks(false); // there were none
        assert!(!o.has_blocks());
    }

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
