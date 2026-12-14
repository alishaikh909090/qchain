//! SPV proofs that a Bitcoin transaction is confirmed (simplified payment verification).
//!
//! `anchor.rs` checks what an anchor transaction *says*. This module checks that the
//! transaction is really *in Bitcoin*, without trusting whoever supplied it:
//!
//! 1. the transaction's txid (witness stripped, double SHA-256) is in a merkle branch
//!    (`gettxoutproof` / BIP37 "merkleblock" format, as Bitcoin Core and mempool.space return it);
//! 2. that branch hashes to the merkle root of a block header;
//! 3. that header is the first of a chain of headers, each linked to the one before it and
//!    each carrying valid proof-of-work for its stated target;
//! 4. the chain is long enough (confirmations) and carries enough total work.
//!
//! What it does NOT prove: that these headers are on Bitcoin's *best* chain. An attacker who
//! can mine headers can fake a short chain, so the guarantee is economic: faking N
//! confirmations costs N blocks' worth of work at the stated difficulty. That is why a
//! minimum work is enforced per network (`Network::default_min_work_log2`). On test networks
//! (testnet3/testnet4 allow difficulty-1 blocks; signet's real security is a block signature
//! this module does not check) a proof shows the format and the plumbing, not economic security.
//!
//! Every parser here is strict: truncation, trailing bytes, inconsistent counts and the known
//! merkle-tree ambiguities (CVE-2012-2459 duplicate subtrees, 64-byte transactions) are errors.

use sha2::{Digest, Sha256};

pub type H256 = [u8; 32];

/// Bitcoin Core: MAX_BLOCK_WEIGHT / MIN_TRANSACTION_WEIGHT
const MAX_TXS_PER_BLOCK: u32 = 4_000_000 / 240;
/// More headers than this is not a plausible confirmation proof (about two weeks of blocks).
pub const MAX_HEADERS: usize = 2016;

pub fn sha256d(b: &[u8]) -> H256 {
    Sha256::digest(Sha256::digest(b)).into()
}

/// Bitcoin shows hashes byte-reversed; this turns a displayed hex hash into internal order.
pub fn hash_from_display_hex(s: &str) -> Option<H256> {
    let mut v: H256 = hex::decode(s.trim()).ok()?.try_into().ok()?;
    v.reverse();
    Some(v)
}

pub fn display_hex(h: &H256) -> String {
    let mut v = *h;
    v.reverse();
    hex::encode(v)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Testnet, // testnet3 and testnet4 share the proof-of-work limit
    Signet,
    Regtest,
}

impl Network {
    pub fn parse(s: &str) -> Option<Network> {
        match s {
            "mainnet" | "main" | "bitcoin" => Some(Network::Mainnet),
            "testnet" | "testnet3" | "testnet4" | "test" => Some(Network::Testnet),
            "signet" => Some(Network::Signet),
            "regtest" => Some(Network::Regtest),
            _ => None,
        }
    }
    /// The easiest target a header may claim (Bitcoin Core's powLimit), as compact bits.
    fn pow_limit_bits(self) -> u32 {
        match self {
            Network::Mainnet | Network::Testnet => 0x1d00ffff,
            Network::Signet => 0x1e0377ae,
            Network::Regtest => 0x207fffff,
        }
    }
    /// Default minimum total work, as log2(expected hashes), for a proof to be accepted.
    /// Mainnet: 2^80 is about two blocks at late-2026 difficulty, so faking a proof costs on the
    /// order of 20 minutes of the entire Bitcoin network's hash rate. Test networks have no
    /// economic security, so no floor (the CLI prints a warning instead).
    pub fn default_min_work_log2(self) -> f64 {
        match self {
            Network::Mainnet => 80.0,
            _ => 0.0,
        }
    }
    pub fn has_economic_security(self) -> bool {
        self == Network::Mainnet
    }
}

/// Expand compact "bits" into a 256-bit big-endian target. None for negative, zero or overflowing
/// encodings (which Bitcoin Core also rejects).
pub fn target_from_bits(bits: u32) -> Option<H256> {
    let exp = (bits >> 24) as usize;
    let mant = bits & 0x007f_ffff;
    if bits & 0x0080_0000 != 0 || mant == 0 {
        return None;
    }
    let m = [(mant >> 16) as u8, (mant >> 8) as u8, mant as u8];
    let mut t = [0u8; 32];
    // value = mant * 256^(exp-3); place the 3 mantissa bytes so the last one sits at byte (exp-1)
    // counted from the least significant end.
    for (k, byte) in m.iter().enumerate() {
        // byte k has weight 256^(exp-1-k)
        let w = exp as isize - 1 - k as isize;
        if w < 0 {
            continue; // shifted out (only for exp < 3)
        }
        if w >= 32 {
            if *byte != 0 {
                return None; // overflow
            }
            continue;
        }
        t[31 - w as usize] = *byte;
    }
    if t == [0u8; 32] { None } else { Some(t) }
}

/// log2 of the expected number of hashes to meet `target` (= 2^256 / (target + 1)).
fn work_log2(target: &H256) -> f64 {
    // target as a float: enough precision for a work estimate
    let mut f = 0f64;
    for b in target {
        f = f * 256.0 + *b as f64;
    }
    256.0 - (f + 1.0).log2()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub raw: [u8; 80],
}

impl Header {
    pub fn from_bytes(b: &[u8]) -> Option<Header> {
        Some(Header {
            raw: b.try_into().ok()?,
        })
    }
    pub fn hash(&self) -> H256 {
        sha256d(&self.raw)
    }
    pub fn prev(&self) -> H256 {
        self.raw[4..36].try_into().unwrap()
    }
    pub fn merkle_root(&self) -> H256 {
        self.raw[36..68].try_into().unwrap()
    }
    pub fn bits(&self) -> u32 {
        u32::from_le_bytes(self.raw[72..76].try_into().unwrap())
    }
    /// The header's target, if it is valid and no easier than the network allows.
    pub fn target(&self, net: Network) -> Result<H256, SpvError> {
        let t = target_from_bits(self.bits()).ok_or(SpvError::BadBits)?;
        let limit = target_from_bits(net.pow_limit_bits()).unwrap();
        if t > limit {
            return Err(SpvError::TargetAboveLimit);
        }
        Ok(t)
    }
    /// Proof-of-work: the header hash, read as a little-endian number, is at most its target.
    pub fn check_pow(&self, net: Network) -> Result<f64, SpvError> {
        let t = self.target(net)?;
        let mut h = self.hash();
        h.reverse(); // to big-endian for comparison with the target
        if h > t {
            return Err(SpvError::BadProofOfWork);
        }
        Ok(work_log2(&t))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SpvError {
    Malformed(&'static str),
    /// a 64-byte transaction can be confused with an inner merkle node; refused outright
    Ambiguous64ByteTx,
    BadMerkleTree(&'static str),
    MerkleRootMismatch,
    TxNotInProof,
    HeaderMismatch,
    BrokenChain(usize),
    BadBits,
    TargetAboveLimit,
    BadProofOfWork,
    TooFewConfirmations {
        have: usize,
        need: usize,
    },
    TooLittleWork {
        have_log2: u32,
        need_log2: u32,
    },
}

impl std::fmt::Display for SpvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpvError::Malformed(w) => write!(f, "malformed input: {w}"),
            SpvError::Ambiguous64ByteTx => {
                write!(f, "64-byte transactions are refused (merkle ambiguity)")
            }
            SpvError::BadMerkleTree(w) => write!(f, "invalid merkle proof: {w}"),
            SpvError::MerkleRootMismatch => {
                write!(f, "merkle proof does not match the block header")
            }
            SpvError::TxNotInProof => write!(
                f,
                "the transaction is not one of the proof's matched transactions"
            ),
            SpvError::HeaderMismatch => {
                write!(f, "first header is not the block the merkle proof is for")
            }
            SpvError::BrokenChain(i) => {
                write!(f, "header {i} does not link to the header before it")
            }
            SpvError::BadBits => write!(f, "a header has an invalid difficulty encoding"),
            SpvError::TargetAboveLimit => write!(
                f,
                "a header claims an easier target than this network allows"
            ),
            SpvError::BadProofOfWork => {
                write!(f, "a header does not meet its own proof-of-work target")
            }
            SpvError::TooFewConfirmations { have, need } => {
                write!(f, "only {have} confirmations, {need} required")
            }
            SpvError::TooLittleWork {
                have_log2,
                need_log2,
            } => write!(
                f,
                "headers carry about 2^{have_log2} work, at least 2^{need_log2} required"
            ),
        }
    }
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let f = *b.get(*i)?;
    *i += 1;
    let n = match f {
        0..=0xfc => return Some(f as u64),
        0xfd => 2,
        0xfe => 4,
        _ => 8,
    };
    let s = b.get(*i..i.checked_add(n)?)?;
    *i += n;
    let v = s.iter().rev().fold(0u64, |a, x| (a << 8) | *x as u64);
    // non-canonical encodings are rejected, as Bitcoin Core does
    let min = match n {
        2 => 0xfd,
        4 => 0x1_0000,
        _ => 0x1_0000_0000,
    };
    if v < min { None } else { Some(v) }
}

/// The transaction serialised without witness data (what the txid commits to). Strict: any
/// truncation or trailing byte is an error.
pub fn strip_witness(raw: &[u8]) -> Result<Vec<u8>, SpvError> {
    let bad = SpvError::Malformed("not a valid transaction");
    let segwit = raw.get(4) == Some(&0) && raw.get(5) == Some(&1);
    let mut i = if segwit { 6 } else { 4 };
    if raw.len() < 10 {
        return Err(bad);
    }
    let body_start = i;
    let n_in = varint(raw, &mut i).ok_or(SpvError::Malformed("bad input count"))?;
    if n_in == 0 || n_in > 100_000 {
        return Err(bad);
    }
    for _ in 0..n_in {
        i = i.checked_add(36).ok_or(SpvError::Malformed("overflow"))?;
        let sl = varint(raw, &mut i).ok_or(SpvError::Malformed("truncated input"))? as usize;
        i = i
            .checked_add(sl)
            .and_then(|x| x.checked_add(4))
            .ok_or(SpvError::Malformed("overflow"))?;
        if i > raw.len() {
            return Err(SpvError::Malformed("truncated input"));
        }
    }
    let n_out = varint(raw, &mut i).ok_or(SpvError::Malformed("bad output count"))?;
    if n_out > 100_000 {
        return Err(bad);
    }
    for _ in 0..n_out {
        i = i.checked_add(8).ok_or(SpvError::Malformed("overflow"))?;
        let sl = varint(raw, &mut i).ok_or(SpvError::Malformed("truncated output"))? as usize;
        i = i.checked_add(sl).ok_or(SpvError::Malformed("overflow"))?;
        if i > raw.len() {
            return Err(SpvError::Malformed("truncated output"));
        }
    }
    let body_end = i;
    if segwit {
        let mut any = false;
        for _ in 0..n_in {
            let items = varint(raw, &mut i).ok_or(SpvError::Malformed("truncated witness"))?;
            any |= items > 0;
            for _ in 0..items {
                let l =
                    varint(raw, &mut i).ok_or(SpvError::Malformed("truncated witness"))? as usize;
                i = i.checked_add(l).ok_or(SpvError::Malformed("overflow"))?;
                if i > raw.len() {
                    return Err(SpvError::Malformed("truncated witness"));
                }
            }
        }
        if !any {
            // Bitcoin Core rejects a segwit-marked transaction with empty witnesses
            return Err(SpvError::Malformed("segwit marker with no witness data"));
        }
    }
    if i.checked_add(4) != Some(raw.len()) {
        return Err(SpvError::Malformed("truncated, or trailing bytes"));
    }
    let mut out = raw[..4].to_vec();
    out.extend_from_slice(&raw[body_start..body_end]);
    out.extend_from_slice(&raw[raw.len() - 4..]);
    Ok(out)
}

pub fn txid(raw: &[u8]) -> Result<H256, SpvError> {
    let stripped = strip_witness(raw)?;
    if stripped.len() == 64 {
        return Err(SpvError::Ambiguous64ByteTx);
    }
    Ok(sha256d(&stripped))
}

/// A BIP37 merkle block: a block header plus a partial merkle tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MerkleBlock {
    pub header: Header,
    pub total: u32,
    pub hashes: Vec<H256>,
    pub flags: Vec<u8>,
}

impl MerkleBlock {
    pub fn parse(b: &[u8]) -> Result<MerkleBlock, SpvError> {
        let header = Header::from_bytes(
            b.get(..80)
                .ok_or(SpvError::Malformed("short merkle block"))?,
        )
        .unwrap();
        let total = u32::from_le_bytes(
            b.get(80..84)
                .ok_or(SpvError::Malformed("short merkle block"))?
                .try_into()
                .unwrap(),
        );
        let mut i = 84;
        let n = varint(b, &mut i).ok_or(SpvError::Malformed("bad hash count"))?;
        if n == 0 || n > total as u64 {
            return Err(SpvError::BadMerkleTree("hash count out of range"));
        }
        if n > (b.len().saturating_sub(i) / 32) as u64 {
            return Err(SpvError::Malformed("truncated hashes"));
        }
        let mut hashes = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let h = b
                .get(i..i + 32)
                .ok_or(SpvError::Malformed("truncated hashes"))?;
            hashes.push(h.try_into().unwrap());
            i += 32;
        }
        let nf = varint(b, &mut i).ok_or(SpvError::Malformed("bad flag count"))? as usize;
        let flags = b
            .get(i..i.checked_add(nf).ok_or(SpvError::Malformed("overflow"))?)
            .ok_or(SpvError::Malformed("truncated flags"))?
            .to_vec();
        if i + nf != b.len() {
            return Err(SpvError::Malformed("trailing bytes after merkle block"));
        }
        Ok(MerkleBlock {
            header,
            total,
            hashes,
            flags,
        })
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut v = self.header.raw.to_vec();
        v.extend_from_slice(&self.total.to_le_bytes());
        push_varint(&mut v, self.hashes.len() as u64);
        for h in &self.hashes {
            v.extend_from_slice(h);
        }
        push_varint(&mut v, self.flags.len() as u64);
        v.extend_from_slice(&self.flags);
        v
    }

    /// Walk the partial tree (Bitcoin Core's CPartialMerkleTree::ExtractMatches). Returns the
    /// merkle root it implies and the matched txids. Fails on every inconsistency.
    pub fn extract(&self) -> Result<(H256, Vec<H256>), SpvError> {
        if self.total == 0 {
            return Err(SpvError::BadMerkleTree("zero transactions"));
        }
        if self.total > MAX_TXS_PER_BLOCK {
            return Err(SpvError::BadMerkleTree(
                "more transactions than a block can hold",
            ));
        }
        if self.hashes.len() > self.total as usize {
            return Err(SpvError::BadMerkleTree("more hashes than transactions"));
        }
        if self.flags.len() * 8 < self.hashes.len() {
            return Err(SpvError::BadMerkleTree("fewer flag bits than hashes"));
        }
        let mut height = 0;
        while width(self.total, height) > 1 {
            height += 1;
        }
        let mut st = Walk {
            mb: self,
            bits_used: 0,
            hash_used: 0,
            matches: vec![],
        };
        let root = st.go(height, 0)?;
        if st.hash_used != self.hashes.len() {
            return Err(SpvError::BadMerkleTree("not all hashes were used"));
        }
        if st.bits_used.div_ceil(8) != self.flags.len() {
            return Err(SpvError::BadMerkleTree("not all flag bytes were used"));
        }
        // Stricter than Bitcoin Core: the unused padding bits of the last flag byte must be zero
        // (Core's encoder always writes zeros), so a proof has exactly one encoding.
        if !st.bits_used.is_multiple_of(8) && self.flags.last().unwrap() >> (st.bits_used % 8) != 0
        {
            return Err(SpvError::BadMerkleTree("nonzero padding bits"));
        }
        Ok((root, st.matches))
    }
}

fn push_varint(v: &mut Vec<u8>, n: u64) {
    match n {
        0..=0xfc => v.push(n as u8),
        0xfd..=0xffff => {
            v.push(0xfd);
            v.extend_from_slice(&(n as u16).to_le_bytes())
        }
        0x1_0000..=0xffff_ffff => {
            v.push(0xfe);
            v.extend_from_slice(&(n as u32).to_le_bytes())
        }
        _ => {
            v.push(0xff);
            v.extend_from_slice(&n.to_le_bytes())
        }
    }
}

fn width(total: u32, height: u32) -> u32 {
    (total + (1 << height) - 1) >> height
}

struct Walk<'a> {
    mb: &'a MerkleBlock,
    bits_used: usize,
    hash_used: usize,
    matches: Vec<H256>,
}

impl Walk<'_> {
    fn go(&mut self, height: u32, pos: u32) -> Result<H256, SpvError> {
        let byte = *self
            .mb
            .flags
            .get(self.bits_used / 8)
            .ok_or(SpvError::BadMerkleTree("ran out of flag bits"))?;
        let flag = (byte >> (self.bits_used % 8)) & 1 == 1;
        self.bits_used += 1;
        if height == 0 || !flag {
            let h = *self
                .mb
                .hashes
                .get(self.hash_used)
                .ok_or(SpvError::BadMerkleTree("ran out of hashes"))?;
            self.hash_used += 1;
            if height == 0 && flag {
                self.matches.push(h);
            }
            return Ok(h);
        }
        let left = self.go(height - 1, pos * 2)?;
        let right = if pos * 2 + 1 < width(self.mb.total, height - 1) {
            let r = self.go(height - 1, pos * 2 + 1)?;
            if r == left {
                // CVE-2012-2459: identical siblings let two different trees share a root
                return Err(SpvError::BadMerkleTree("duplicate sibling hashes"));
            }
            r
        } else {
            left
        };
        let mut both = [0u8; 64];
        both[..32].copy_from_slice(&left);
        both[32..].copy_from_slice(&right);
        Ok(sha256d(&both))
    }
}

/// A verified confirmation proof.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirmed {
    pub txid: H256,
    pub block_hash: H256,
    pub confirmations: usize,
    pub work_log2: f64,
}

/// Check that `raw_tx` is in the block that `merkle_block` proves, and that `headers` (starting
/// with that block, oldest first) form a linked chain with valid proof-of-work, at least
/// `min_confirmations` long and carrying at least 2^`min_work_log2` expected hashes.
pub fn verify(
    raw_tx: &[u8],
    merkle_block: &[u8],
    headers: &[Header],
    net: Network,
    min_confirmations: usize,
    min_work_log2: f64,
) -> Result<Confirmed, SpvError> {
    let id = txid(raw_tx)?;
    let mb = MerkleBlock::parse(merkle_block)?;
    let (root, matched) = mb.extract()?;
    if root != mb.header.merkle_root() {
        return Err(SpvError::MerkleRootMismatch);
    }
    if !matched.contains(&id) {
        return Err(SpvError::TxNotInProof);
    }
    if headers.is_empty() || headers.len() > MAX_HEADERS {
        return Err(SpvError::Malformed(
            "header list must hold 1 to 2016 headers",
        ));
    }
    if headers[0] != mb.header {
        return Err(SpvError::HeaderMismatch);
    }
    let mut total = 0f64;
    for (i, h) in headers.iter().enumerate() {
        if i > 0 && h.prev() != headers[i - 1].hash() {
            return Err(SpvError::BrokenChain(i));
        }
        let w = h.check_pow(net)?;
        total += w.exp2();
    }
    let work = total.log2();
    if headers.len() < min_confirmations {
        return Err(SpvError::TooFewConfirmations {
            have: headers.len(),
            need: min_confirmations,
        });
    }
    if work < min_work_log2 {
        return Err(SpvError::TooLittleWork {
            have_log2: work.floor() as u32,
            need_log2: min_work_log2.ceil() as u32,
        });
    }
    Ok(Confirmed {
        txid: id,
        block_hash: mb.header.hash(),
        confirmations: headers.len(),
        work_log2: work,
    })
}

/// Parse a headers file: 160-hex-character headers, one per line or concatenated; blank lines
/// and `#` comments allowed.
pub fn parse_headers(text: &str) -> Result<Vec<Header>, SpvError> {
    let hexes: String = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .flat_map(|l| l.chars().filter(|c| !c.is_whitespace()))
        .collect();
    let bytes = hex::decode(&hexes).map_err(|_| SpvError::Malformed("headers are not hex"))?;
    if bytes.is_empty() || bytes.len() % 80 != 0 {
        return Err(SpvError::Malformed(
            "headers must be a multiple of 80 bytes",
        ));
    }
    Ok(bytes
        .chunks(80)
        .map(|c| Header::from_bytes(c).unwrap())
        .collect())
}

/// Build a BIP37 partial merkle tree matching the transactions at `matched` (test helper and
/// reference implementation of the encoder).
pub fn build_merkle_block(header: Header, txids: &[H256], matched: &[usize]) -> MerkleBlock {
    let total = txids.len() as u32;
    let mut height = 0;
    while width(total, height) > 1 {
        height += 1;
    }
    fn node(txids: &[H256], total: u32, h: u32, pos: u32) -> H256 {
        if h == 0 {
            return txids[pos as usize];
        }
        let l = node(txids, total, h - 1, pos * 2);
        let r = if pos * 2 + 1 < width(total, h - 1) {
            node(txids, total, h - 1, pos * 2 + 1)
        } else {
            l
        };
        let mut b = [0u8; 64];
        b[..32].copy_from_slice(&l);
        b[32..].copy_from_slice(&r);
        sha256d(&b)
    }
    #[allow(clippy::too_many_arguments)]
    fn build(
        txids: &[H256],
        matched: &[usize],
        total: u32,
        h: u32,
        pos: u32,
        bits: &mut Vec<bool>,
        hashes: &mut Vec<H256>,
    ) {
        let start = (pos as usize) << h;
        let end = (((pos as usize) + 1) << h).min(total as usize);
        let parent_of_match = matched.iter().any(|m| (start..end).contains(m));
        bits.push(parent_of_match);
        if h == 0 || !parent_of_match {
            hashes.push(node(txids, total, h, pos));
        } else {
            build(txids, matched, total, h - 1, pos * 2, bits, hashes);
            if pos * 2 + 1 < width(total, h - 1) {
                build(txids, matched, total, h - 1, pos * 2 + 1, bits, hashes);
            }
        }
    }
    let (mut bits, mut hashes) = (vec![], vec![]);
    build(txids, matched, total, height, 0, &mut bits, &mut hashes);
    let mut flags = vec![0u8; bits.len().div_ceil(8)];
    for (i, b) in bits.iter().enumerate() {
        if *b {
            flags[i / 8] |= 1 << (i % 8);
        }
    }
    MerkleBlock {
        header,
        total,
        hashes,
        flags,
    }
}

/// Merkle root of a full list of txids (Bitcoin's rule: an odd last node is paired with itself).
pub fn merkle_root(txids: &[H256]) -> H256 {
    let mut level = txids.to_vec();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|c| {
                let mut b = [0u8; 64];
                b[..32].copy_from_slice(&c[0]);
                b[32..].copy_from_slice(c.get(1).unwrap_or(&c[0]));
                sha256d(&b)
            })
            .collect();
    }
    level[0]
}

#[cfg(test)]
mod tests;
