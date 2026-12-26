//! The blocks of a chain: the newest in memory, older ones read back from the node's block log.
//!
//! Until v0.19 every block stayed in memory for the life of the process (about 13 KB per idle block,
//! ~1.1 GB a day at one block per second; AUDIT_PREP.md O16). A `BlockLog` keeps the genesis block
//! and the newest blocks that fit in a byte budget in memory, and remembers, for every older height,
//! that it is in the block log; reading one back costs a lookup, a seek and a decode. With a
//! budget of 0 (tests, the self-test, tools) every block stays in memory, exactly as before.
//!
//! The budget counts an estimate of each block's heap size (`heap_bytes`: its encoded size plus a
//! fixed allowance per allocation), taken when the block is pushed. A count limit would not bound
//! memory: 1,024 full blocks are over 1 GB, 1,024 idle ones 14 MB.
//!
//! Older blocks come from a `BlockReader`: the node's block log (`store.rs`), which holds blocks
//! 1, 2, 3, … in order, each without its finality votes (the next block's `last_commit` carries
//! them). It is written by `node.rs`; this type only reads it. Nothing here is consensus: which
//! blocks sit in memory never changes what the chain accepts.

use crate::chain::Block;
use std::collections::VecDeque;
use std::sync::Arc;

/// Where blocks no longer in memory are read from.
pub trait BlockReader: Send + Sync {
    /// Blocks of heights `start..end`, in order, or an error (never fewer without one).
    fn read_range(&self, start: usize, end: usize) -> std::io::Result<Vec<Block>>;
}

/// Estimated heap bytes of a block: its encoded size (every byte of every vector it holds) plus 64
/// bytes per allocation (each transaction and vote owns a few vectors) and the struct itself.
/// Never smaller than the real figure by more than allocator rounding.
pub fn heap_bytes(b: &Block) -> usize {
    let enc = crate::codec::to_vec(b).map(|v| v.len()).unwrap_or(0);
    let allocs = 4 + 4 * b.txs.len() + 2 * (b.votes.len() + b.last_commit.len());
    std::mem::size_of::<Block>() + enc + 64 * allocs
}

/// The blocks as they are now, for another thread: taken in no time, and what is not in memory is read from the disk by whoever asks (`reads`).
#[derive(Clone)]
pub struct BlockView {
    genesis: Arc<Block>,
    /// Height of `mem[0]` (at least 1 once any block was pushed).
    base: usize,
    mem: imbl::Vector<Arc<Block>>,
    /// The block log, and how many heights (1..=n) it holds.
    disk: Option<(Arc<dyn BlockReader>, usize)>,
}

pub struct BlockLog {
    v: BlockView,
    /// `heap_bytes` of each block in `mem` when it was pushed, and their sum.
    sizes: VecDeque<usize>,
    held: usize,
    /// Most bytes of blocks after genesis kept in memory; 0 = no limit (everything stays).
    budget: usize,
}

impl std::ops::Deref for BlockLog {
    type Target = BlockView;
    fn deref(&self) -> &BlockView {
        &self.v
    }
}

impl BlockView {
    /// Number of heights, genesis included (tip height + 1).
    pub fn len(&self) -> usize {
        self.base + self.mem.len()
    }

    /// Never empty: there is always a genesis block.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn last(&self) -> &Block {
        self.mem.back().unwrap_or(&self.genesis)
    }

    fn in_mem(&self, h: usize) -> Option<&Arc<Block>> {
        if h == 0 {
            return Some(&self.genesis);
        }
        h.checked_sub(self.base).and_then(|i| self.mem.get(i))
    }

    /// The block at height `h` if it is in memory.
    pub fn get_ref(&self, h: usize) -> Option<&Block> {
        self.in_mem(h).map(|b| &**b)
    }

    /// The block at height `h`, from memory or, if it was evicted, from the block log.
    pub fn get(&self, h: usize) -> Option<Arc<Block>> {
        if let Some(b) = self.in_mem(h) {
            return Some(b.clone());
        }
        self.read_range(h, h + 1).ok()?.pop().map(Arc::new)
    }

    /// `get`, with the certificate of the block: of all but the newest it is in the next one.
    pub fn full(&self, h: usize) -> Option<Block> {
        let mut b = (*self.get(h)?).clone();
        if h >= 1
            && let Some(next) = self.get(h + 1)
        {
            b.votes = next.last_commit.clone();
        }
        Some(b)
    }

    /// Blocks `start..end` (heights), in order; stops early at the tip.
    pub fn range(&self, start: usize, end: usize) -> Vec<Block> {
        let end = end.min(self.len());
        if start >= end {
            return vec![];
        }
        let mut out = vec![];
        if start == 0 {
            out.push((*self.genesis).clone());
        }
        // heights below the memory window come from disk, in one sequential read
        let (disk_lo, disk_hi) = (start.max(1), end.min(self.base));
        if disk_lo < disk_hi {
            match self.read_range(disk_lo, disk_hi) {
                Ok(v) => out.extend(v),
                Err(_) => return out,
            }
        }
        for h in start.max(self.base).max(1)..end {
            match self.get_ref(h) {
                Some(b) => out.push(b.clone()),
                None => break,
            }
        }
        out
    }

    /// The newest blocks in memory, newest first (the explorer's lists use these).
    pub fn recent(&self) -> impl Iterator<Item = &Block> {
        (self.mem.iter().rev())
            .chain(std::iter::once(&self.genesis))
            .map(|b| &**b)
    }

    /// Heights in the block log (they are 1..=this).
    pub fn on_disk(&self) -> usize {
        self.disk.as_ref().map_or(0, |(_, n)| *n)
    }

    /// Blocks after genesis now held in memory (for tests and the status page).
    pub fn in_memory(&self) -> usize {
        self.mem.len()
    }

    fn read_range(&self, start: usize, end: usize) -> std::io::Result<Vec<Block>> {
        let bad = |w: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, w.to_string());
        let (reader, n) = self.disk.as_ref().ok_or_else(|| bad("no block log"))?;
        if start == 0 || end > n + 1 || start >= end {
            return Err(bad("height not on disk"));
        }
        let v = reader.read_range(start, end)?;
        if v.len() != end - start
            || v.iter()
                .zip(start..)
                .any(|(b, h)| b.header.height as usize != h)
        {
            return Err(bad("block log returned other heights"));
        }
        Ok(v)
    }
}

impl BlockLog {
    pub fn new(genesis: Block) -> BlockLog {
        BlockLog {
            v: BlockView {
                genesis: Arc::new(genesis),
                base: 1,
                mem: imbl::Vector::new(),
                disk: None,
            },
            sizes: VecDeque::new(),
            held: 0,
            budget: 0,
        }
    }

    pub fn view(&self) -> BlockView {
        self.v.clone()
    }

    pub fn push(&mut self, b: Block) {
        if self.v.mem.is_empty() {
            self.v.base = b.header.height as usize;
        }
        let n = if self.budget > 0 { heap_bytes(&b) } else { 0 };
        self.sizes.push_back(n);
        self.held += n;
        self.v.mem.push_back(Arc::new(b));
    }

    /// Drop block `h`'s own votes (once the next block's `last_commit` carries its certificate)
    /// and count its smaller size against the budget. Votes are most of an idle block's bytes.
    pub fn drop_votes(&mut self, h: usize) {
        let Some(i) = h.checked_sub(self.base) else {
            return;
        };
        if let Some(b) = self.v.mem.get_mut(i) {
            Arc::make_mut(b).votes = vec![];
            if self.budget > 0 {
                let n = heap_bytes(b);
                let old = std::mem::replace(&mut self.sizes[i], n);
                self.held = self.held - old + n;
            }
        }
    }

    /// Read heights the memory no longer holds from `reader`, which holds heights 1..=`on_disk`;
    /// `budget` = most bytes of blocks after genesis kept in memory (0 = no limit).
    pub fn attach_disk(&mut self, reader: Arc<dyn BlockReader>, on_disk: usize, budget: usize) {
        self.v.disk = Some((reader, on_disk));
        self.budget = budget;
        // blocks pushed before the budget was set were not measured
        self.sizes = self.mem.iter().map(|b| heap_bytes(b)).collect();
        self.held = self.sizes.iter().sum();
        self.prune();
    }

    /// Height `h` is now in the block log.
    pub fn note_written(&mut self, h: usize) {
        if let Some((_, n)) = &mut self.v.disk
            && h == *n + 1
        {
            *n = h;
        }
        self.prune();
    }

    /// The block log was cut back to heights 1..=n.
    pub fn truncate_disk(&mut self, n: usize) {
        if let Some((_, on)) = &mut self.v.disk {
            *on = (*on).min(n);
        }
    }

    /// Estimated heap bytes of the blocks after genesis held in memory (0 when there is no budget).
    pub fn bytes_in_memory(&self) -> usize {
        self.held
    }

    /// Drop the oldest blocks from memory, once they are on disk, until the rest fit the budget.
    /// The tip and the block before it always stay (consensus reads both): at most two maximum-size
    /// blocks (2 x 8 MiB) above the budget.
    fn prune(&mut self) {
        if self.budget == 0 {
            return;
        }
        while self.mem.len() > 2 && self.held > self.budget && self.base <= self.on_disk() {
            self.v.mem.pop_front();
            self.held -= self.sizes.pop_front().unwrap_or(0);
            self.v.base += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::Header;
    use std::sync::Mutex;

    /// Blocks "on disk" for the tests: kept encoded, decoded on every read.
    #[derive(Default)]
    struct Mem(Mutex<Vec<Vec<u8>>>);
    impl Mem {
        fn write(&self, b: &Block) {
            self.0
                .lock()
                .unwrap()
                .push(crate::codec::to_vec(b).unwrap());
        }
    }
    impl BlockReader for Mem {
        fn read_range(&self, start: usize, end: usize) -> std::io::Result<Vec<Block>> {
            let v = self.0.lock().unwrap();
            (start..end)
                .map(|h| {
                    v.get(h - 1)
                        .and_then(|b| crate::crypto::de(b))
                        .ok_or_else(|| std::io::Error::other("missing"))
                })
                .collect()
        }
    }

    fn block(h: u64) -> Block {
        Block {
            header: Header {
                chain_id: 1,
                height: h,
                round: 0,
                prev: [h as u8; 32],
                tx_root: [0; 32],
                last_commit_root: [0; 32],
                state_root: [0; 32],
                proposer: [0; 32],
                time: h,
            },
            txs: vec![],
            last_commit: vec![],
            votes: vec![],
        }
    }

    /// Memory stays at `keep` blocks while every height still reads back, from memory or disk,
    /// identical to what was pushed.
    #[test]
    fn memory_is_bounded_and_every_height_reads_back() {
        let disk = Arc::new(Mem::default());
        let mut log = BlockLog::new(block(0));
        let budget = 10 * heap_bytes(&block(1));
        log.attach_disk(disk.clone(), 0, budget);
        for h in 1..=500u64 {
            log.push(block(h));
            // the node writes the block before the tip (it has no votes any more)
            if h >= 2 {
                disk.write(&block(h - 1));
                log.note_written((h - 1) as usize);
            }
            assert!(
                log.bytes_in_memory() <= budget && log.in_memory() <= 10,
                "height {h}: {} blocks, {} bytes in memory",
                log.in_memory(),
                log.bytes_in_memory()
            );
        }
        assert_eq!(log.len(), 501);
        assert_eq!(log.last().header.height, 500);
        for h in [0usize, 1, 2, 250, 489, 490, 491, 499, 500] {
            assert_eq!(log.get(h).unwrap().header.height as usize, h, "height {h}");
        }
        assert!(log.get(501).is_none());
        let r = log.range(480, 500);
        assert_eq!(r.len(), 20);
        assert!(
            r.iter()
                .enumerate()
                .all(|(i, b)| b.header.height as usize == 480 + i)
        );
        assert_eq!(log.range(0, 3).len(), 3);
        assert_eq!(log.range(495, 900).len(), 6, "stops at the tip");
    }

    /// The budget is in bytes: a few large blocks push out many small ones, and the two newest
    /// blocks stay even when they alone exceed it.
    #[test]
    fn the_limit_is_bytes_not_blocks() {
        let disk = Arc::new(Mem::default());
        let big = |h: u64| {
            let mut b = block(h);
            b.last_commit = (0..50)
                .map(|i| crate::chain::Vote {
                    validator: [i as u8; 32],
                    round: 0,
                    sig: vec![7; 3309],
                })
                .collect();
            b
        };
        let small = heap_bytes(&block(1));
        let large = heap_bytes(&big(1));
        assert!(large > 50 * small);
        let budget = 3 * large;
        let mut log = BlockLog::new(block(0));
        log.attach_disk(disk.clone(), 0, budget);
        let mut stored = vec![];
        for h in 1..=200u64 {
            let b = if h % 10 == 0 { big(h) } else { block(h) };
            stored.push(b.clone());
            log.push(b);
            if h >= 2 {
                disk.write(&stored[h as usize - 2]);
                log.note_written((h - 1) as usize);
            }
            assert!(
                log.bytes_in_memory() <= budget || log.in_memory() <= 2,
                "height {h}"
            );
        }
        for h in 1..=200usize {
            assert_eq!(
                crate::codec::to_vec(&log.get(h).unwrap()).unwrap(),
                crate::codec::to_vec(&stored[h - 1]).unwrap(),
                "height {h}"
            );
        }
        // a budget smaller than one block still keeps the tip and the block before it
        let mut tiny = BlockLog::new(block(0));
        tiny.attach_disk(Arc::new(Mem::default()), 0, 1);
        for h in 1..=5 {
            tiny.push(big(h));
        }
        assert_eq!(
            tiny.in_memory(),
            5,
            "nothing on disk yet: nothing may be dropped"
        );
    }

    #[test]
    fn without_a_disk_everything_stays_in_memory() {
        let mut log = BlockLog::new(block(0));
        for h in 1..=50 {
            log.push(block(h));
        }
        assert_eq!(log.in_memory(), 50);
        assert_eq!(log.get(1).unwrap().header.height, 1);
        assert_eq!(log.range(0, 51).len(), 51);
    }
}
