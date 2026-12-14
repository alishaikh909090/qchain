//! Bitcoin anchoring: periodic checkpoints of qchain written into Bitcoin OP_RETURN outputs.
//!
//! Why: proof-of-stake chains have a "long-range" weakness. Validators who unstaked long ago
//! still hold keys that once signed valid blocks; with enough old keys an attacker could forge
//! an alternative history that a brand-new node can't tell from the real one. Bitcoin's
//! proof-of-work (hash-based, quantum-safe) gives an independent, timestamped record of the
//! real history. A node that holds a Bitcoin-anchored checkpoint refuses any history that
//! disagrees with it.
//!
//! Payload v2 (48 bytes, fits the 80-byte standard OP_RETURN limit):
//!     "QCH2" | chain_id (u32 BE) | height (u64 BE) | block hash (32 bytes)
//! The block hash commits to the whole history before it and to the full state (state_root).
//! The chain id is part of the payload so an anchor made for one network (a testnet, say) can
//! never be presented as evidence about another one (replay across chains).
//!
//! What this module does NOT do: it never talks to Bitcoin. It cannot prove that a transaction
//! is confirmed, or even that it exists; whoever feeds `verify` a raw transaction must have
//! obtained it from a Bitcoin node they trust (or checked an SPV proof, which is not
//! implemented). Publishing needs a funded Bitcoin wallet and is deliberately left to the
//! operator (see DEPLOY.md): putting a Bitcoin signing key inside a network-facing node would
//! be a worse risk than the manual step it saves.

use crate::crypto::Hash;
use std::collections::BTreeMap;

pub const ANCHOR_INTERVAL: u64 = 10;
pub const MAGIC: &[u8; 4] = b"QCH2";
pub const PAYLOAD_LEN: usize = 48;
/// Standard relay policy allows one OP_RETURN output of at most 80 data bytes.
const MAX_TX_OUTPUTS: u64 = 1000;
const MAX_TX_INPUTS: u64 = 10_000;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Anchor {
    pub chain_id: u32,
    pub height: u64,
    pub hash: Hash,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AnchorError {
    /// not a well-formed Bitcoin transaction
    Malformed(&'static str),
    /// parsed, but contains no qchain anchor
    NoAnchor,
    /// an anchor for a different qchain network
    WrongChain { expected: u32, got: u32 },
}

pub fn payload(chain_id: u32, height: u64, hash: &Hash) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.extend_from_slice(&chain_id.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(hash);
    v
}

pub fn parse_payload(p: &[u8]) -> Option<Anchor> {
    if p.len() != PAYLOAD_LEN || &p[..4] != MAGIC {
        return None;
    }
    Some(Anchor {
        chain_id: u32::from_be_bytes(p[4..8].try_into().ok()?),
        height: u64::from_be_bytes(p[8..16].try_into().ok()?),
        hash: p[16..48].try_into().ok()?,
    })
}

/// Parse a raw Bitcoin transaction and return every qchain anchor for `chain_id` in it.
/// Strict: truncated or trailing bytes are errors, and an anchor for another chain is an error
/// (not silently skipped) so the operator notices a mix-up.
pub fn anchors_in_tx(raw: &[u8], chain_id: u32) -> Result<Vec<Anchor>, AnchorError> {
    let datas = op_returns(raw).ok_or(AnchorError::Malformed("not a valid transaction"))?;
    let mut out = vec![];
    for d in datas {
        if let Some(a) = parse_payload(&d) {
            if a.chain_id != chain_id {
                return Err(AnchorError::WrongChain {
                    expected: chain_id,
                    got: a.chain_id,
                });
            }
            if a.height == 0 {
                return Err(AnchorError::Malformed("anchor for height 0"));
            }
            out.push(a);
        }
    }
    if out.is_empty() {
        Err(AnchorError::NoAnchor)
    } else {
        Ok(out)
    }
}

/// Parse a `checkpoints.txt`: one `<height> <hex block hash>` per line; blank lines and `#`
/// comments are allowed. FAILS CLOSED: a malformed line or two different hashes for one height
/// is an error, never silently ignored or "last one wins" (a trust anchor must not quietly
/// degrade).
pub fn parse_checkpoints(text: &str) -> Result<BTreeMap<u64, Hash>, String> {
    let mut m = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let l = line.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let mut it = l.split_whitespace();
        let (Some(h), Some(x), None) = (it.next(), it.next(), it.next()) else {
            return Err(format!("line {}: expected '<height> <hex hash>'", n + 1));
        };
        let h: u64 = h
            .parse()
            .map_err(|_| format!("line {}: bad height", n + 1))?;
        if h == 0 {
            return Err(format!("line {}: height 0 is the genesis block", n + 1));
        }
        let x: Hash = hex::decode(x)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| format!("line {}: hash must be 64 hex characters", n + 1))?;
        if let Some(old) = m.insert(h, x)
            && old != x
        {
            return Err(format!(
                "line {}: conflicting checkpoints for height {h}",
                n + 1
            ));
        }
    }
    Ok(m)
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
    let s = b.get(*i..*i + n)?;
    *i += n;
    Some(s.iter().rev().fold(0u64, |a, x| (a << 8) | *x as u64))
}

/// Extract the data pushed by every OP_RETURN output of a raw Bitcoin transaction (legacy or
/// segwit). Returns None for anything truncated, oversized or with trailing garbage.
pub fn op_returns(raw: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut i = 4; // version
    let segwit = raw.get(4) == Some(&0) && raw.get(5) == Some(&1);
    if segwit {
        i = 6; // marker + flag
    }
    let n_in = varint(raw, &mut i)?;
    if n_in == 0 || n_in > MAX_TX_INPUTS {
        return None;
    }
    for _ in 0..n_in {
        i = i.checked_add(36)?; // outpoint
        let sl = varint(raw, &mut i)? as usize;
        i = i.checked_add(sl)?.checked_add(4)?; // script + sequence
        if i > raw.len() {
            return None;
        }
    }
    let n_out = varint(raw, &mut i)?;
    if n_out == 0 || n_out > MAX_TX_OUTPUTS {
        return None;
    }
    let mut out = vec![];
    for _ in 0..n_out {
        i = i.checked_add(8)?; // value
        let sl = varint(raw, &mut i)? as usize;
        let end = i.checked_add(sl)?;
        let script = raw.get(i..end)?;
        i = end;
        if script.first() == Some(&0x6a) {
            // OP_RETURN <direct push> | OP_PUSHDATA1 <len> <data>
            let (len, at) = match script.get(1) {
                Some(n @ 1..=75) => (*n as usize, 2),
                Some(0x4c) => (*script.get(2)? as usize, 3),
                _ => continue,
            };
            if script.len() == at + len {
                out.push(script[at..].to_vec());
            }
        }
    }
    if segwit {
        // witness data for each input: item count, then (length, bytes) items
        for _ in 0..n_in {
            for _ in 0..varint(raw, &mut i)? {
                let l = varint(raw, &mut i)? as usize;
                i = i.checked_add(l)?;
                if i > raw.len() {
                    return None;
                }
            }
        }
    }
    i = i.checked_add(4)?; // locktime
    if i != raw.len() {
        return None; // truncated, or trailing bytes
    }
    Some(out)
}

/// A minimal valid raw transaction carrying `data` in an OP_RETURN output (test fixture and
/// proof that the format matches what bitcoin-cli's {"data": ...} output produces).
pub fn raw_tx_with_data(data: &[u8]) -> Vec<u8> {
    let mut t = vec![2, 0, 0, 0, 1]; // version 2, 1 input
    t.extend_from_slice(&[7u8; 32]); // prev txid
    t.extend_from_slice(&[0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]); // vout 0, empty script, sequence
    t.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0]); // 1 output, value 0
    let mut s = vec![0x6a, data.len() as u8];
    s.extend_from_slice(data);
    t.push(s.len() as u8);
    t.extend_from_slice(&s);
    t.extend_from_slice(&[0, 0, 0, 0]); // locktime
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: u8) -> Hash {
        [n; 32]
    }

    #[test]
    fn payload_roundtrip_through_a_bitcoin_transaction() {
        let p = payload(7777, 120, &h(9));
        assert_eq!(p.len(), PAYLOAD_LEN);
        let raw = raw_tx_with_data(&p);
        let got = anchors_in_tx(&raw, 7777).unwrap();
        assert_eq!(
            got,
            vec![Anchor {
                chain_id: 7777,
                height: 120,
                hash: h(9)
            }]
        );
    }

    #[test]
    fn anchor_for_another_chain_is_rejected_not_skipped() {
        let raw = raw_tx_with_data(&payload(1, 10, &h(1)));
        assert_eq!(
            anchors_in_tx(&raw, 2),
            Err(AnchorError::WrongChain {
                expected: 2,
                got: 1
            })
        );
    }

    #[test]
    fn tx_without_anchor() {
        let raw = raw_tx_with_data(b"hello bitcoin");
        assert_eq!(anchors_in_tx(&raw, 1), Err(AnchorError::NoAnchor));
    }

    #[test]
    fn every_truncation_and_trailing_byte_is_rejected_without_panic() {
        let raw = raw_tx_with_data(&payload(1, 10, &h(1)));
        for n in 0..raw.len() {
            assert!(op_returns(&raw[..n]).is_none(), "prefix {n} accepted");
        }
        let mut extra = raw.clone();
        extra.push(0);
        assert!(op_returns(&extra).is_none());
        assert!(op_returns(&raw).is_some());
    }

    #[test]
    fn garbage_never_panics() {
        let mut x = 0x1234_5678_9abc_def1u64;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let len = (x % 120) as usize;
            let mut v = vec![0u8; len];
            for b in v.iter_mut() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
            let _ = op_returns(&v);
            let _ = parse_payload(&v);
        }
    }

    #[test]
    fn huge_counts_do_not_hang() {
        // 0xff varint = 8-byte count 2^64-1 for inputs, then nothing
        let mut raw = vec![2, 0, 0, 0, 0xff];
        raw.extend_from_slice(&[0xff; 8]);
        assert!(op_returns(&raw).is_none());
    }

    #[test]
    fn payload_with_wrong_length_or_magic_is_not_an_anchor() {
        let p = payload(1, 10, &h(1));
        assert!(parse_payload(&p[..47]).is_none());
        let mut q = p.clone();
        q.push(0);
        assert!(parse_payload(&q).is_none());
        let mut m = p.clone();
        m[0] = b'X';
        assert!(parse_payload(&m).is_none());
    }

    #[test]
    fn height_zero_anchor_rejected() {
        let raw = raw_tx_with_data(&payload(1, 0, &h(1)));
        assert!(matches!(
            anchors_in_tx(&raw, 1),
            Err(AnchorError::Malformed(_))
        ));
    }

    #[test]
    fn checkpoint_file_fails_closed() {
        let a = hex::encode(h(1));
        let b = hex::encode(h(2));
        let ok = format!("# anchors\n10 {a}\n\n20 {b}  # second\n10 {a}\n");
        let m = parse_checkpoints(&ok).unwrap();
        assert_eq!(m.len(), 2);
        assert!(
            parse_checkpoints(&format!("10 {a}\n10 {b}\n")).is_err(),
            "conflict"
        );
        assert!(parse_checkpoints("10 abc\n").is_err(), "short hash");
        assert!(
            parse_checkpoints(&format!("x {a}\n")).is_err(),
            "bad height"
        );
        assert!(parse_checkpoints(&format!("0 {a}\n")).is_err(), "genesis");
        assert!(
            parse_checkpoints(&format!("10 {a} extra\n")).is_err(),
            "extra field"
        );
        assert!(parse_checkpoints("10\n").is_err(), "missing hash");
    }
}
