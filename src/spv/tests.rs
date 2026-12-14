use super::*;
use crate::anchor;

// Real Bitcoin mainnet data. Each vector checks itself: the header hashes must come out to the
// block hashes every block explorer shows, and the coinbase txid must equal the merkle root.
const GENESIS_HEADER: &str = "0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa4b1e5e4a29ab5f49ffff001d1dac2b7c";
const GENESIS_HASH: &str = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
const GENESIS_COINBASE: &str = "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff4d04ffff001d0104455468652054696d65732030332f4a616e2f32303039204368616e63656c6c6f72206f6e206272696e6b206f66207365636f6e64206261696c6f757420666f722062616e6b73ffffffff0100f2052a01000000434104678afdb0fe5548271967f1a67130b7105cd6a828e03909a67962e0ea1f61deb649f6bc3f4cef38c4f35504e51ec112de5c384df7ba0b8d578a4c702b6bf11d5fac00000000";
const GENESIS_TXID: &str = "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";
const BLOCK1_HEADER: &str = "010000006fe28c0ab6f1b372c1a6a246ae63f74f931e8365e15a089c68d6190000000000982051fd1e4ba744bbbe680e1fee14677ba1a3c3540bf7b1cdb606e857233e0e61bc6649ffff001d01e36299";
const BLOCK1_HASH: &str = "00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048";

fn hdr(hexs: &str) -> Header {
    Header::from_bytes(&hex::decode(hexs).unwrap()).unwrap()
}

#[test]
fn real_mainnet_vectors_hash_correctly() {
    let g = hdr(GENESIS_HEADER);
    assert_eq!(display_hex(&g.hash()), GENESIS_HASH);
    let cb = hex::decode(GENESIS_COINBASE).unwrap();
    let id = txid(&cb).unwrap();
    assert_eq!(display_hex(&id), GENESIS_TXID);
    assert_eq!(id, g.merkle_root());
    assert_eq!(merkle_root(&[id]), id);
    let b1 = hdr(BLOCK1_HEADER);
    assert_eq!(display_hex(&b1.hash()), BLOCK1_HASH);
    assert_eq!(b1.prev(), g.hash());
    // both meet mainnet proof-of-work at difficulty 1 (about 2^32 hashes each)
    let w = g.check_pow(Network::Mainnet).unwrap();
    assert!((w - 32.0).abs() < 0.01, "{w}");
    assert!(b1.check_pow(Network::Mainnet).is_ok());
}

#[test]
fn genesis_coinbase_proof_verifies_and_the_mainnet_work_floor_is_enforced() {
    let g = hdr(GENESIS_HEADER);
    let cb = hex::decode(GENESIS_COINBASE).unwrap();
    let mb = build_merkle_block(g, &[txid(&cb).unwrap()], &[0]).serialize();
    let chain = [g, hdr(BLOCK1_HEADER)];
    let ok = verify(&cb, &mb, &chain, Network::Mainnet, 2, 0.0).unwrap();
    assert_eq!(ok.confirmations, 2);
    assert_eq!(display_hex(&ok.block_hash), GENESIS_HASH);
    assert!((ok.work_log2 - 33.0).abs() < 0.02);
    // two difficulty-1 blocks are cheap to fake today: the default mainnet floor refuses them
    assert!(matches!(
        verify(
            &cb,
            &mb,
            &chain,
            Network::Mainnet,
            2,
            Network::Mainnet.default_min_work_log2()
        ),
        Err(SpvError::TooLittleWork { .. })
    ));
    assert_eq!(
        verify(&cb, &mb, &chain, Network::Mainnet, 3, 0.0),
        Err(SpvError::TooFewConfirmations { have: 2, need: 3 })
    );
    // headers in the wrong order do not link
    assert_eq!(
        verify(&cb, &mb, &[g, g], Network::Mainnet, 1, 0.0),
        Err(SpvError::BrokenChain(1))
    );
}

#[test]
fn compact_targets() {
    let t = target_from_bits(0x1d00ffff).unwrap();
    assert_eq!(hex::encode(t), format!("00000000ffff{}", "0".repeat(52)));
    let r = target_from_bits(0x207fffff).unwrap();
    assert_eq!(hex::encode(&r[..3]), "7fffff");
    assert_eq!(&r[3..], &[0u8; 29]);
    assert_eq!(
        target_from_bits(0x03123456).unwrap()[29..],
        [0x12, 0x34, 0x56]
    );
    assert_eq!(target_from_bits(0x01123456).unwrap()[31], 0x12);
    assert_eq!(target_from_bits(0x22000001).unwrap()[0], 1);
    assert!(target_from_bits(0x04923456).is_none(), "negative");
    assert!(target_from_bits(0x1d000000).is_none(), "zero");
    assert!(target_from_bits(0x23010000).is_none(), "overflow");
    assert!(
        target_from_bits(0x21010000).is_none(),
        "overflow (as in Bitcoin Core)"
    );
    assert!(target_from_bits(0x2100ffff).is_some());
}

fn mine(prev: H256, root: H256, bits: u32, time: u32) -> Header {
    let mut raw = [0u8; 80];
    raw[..4].copy_from_slice(&0x2000_0000u32.to_le_bytes());
    raw[4..36].copy_from_slice(&prev);
    raw[36..68].copy_from_slice(&root);
    raw[68..72].copy_from_slice(&time.to_le_bytes());
    raw[72..76].copy_from_slice(&bits.to_le_bytes());
    for nonce in 0u32.. {
        raw[76..80].copy_from_slice(&nonce.to_le_bytes());
        let h = Header { raw };
        if h.check_pow(Network::Regtest).is_ok() {
            return h;
        }
    }
    unreachable!()
}

/// A regtest block holding an anchor transaction among filler txids, plus `extra` headers on top.
fn fixture(n_txs: usize, at: usize, extra: usize) -> (Vec<u8>, Vec<u8>, Vec<Header>) {
    let tx = anchor::raw_tx_with_data(&anchor::payload(7777, 120, &[9; 32]));
    let mut ids: Vec<H256> = (0..n_txs)
        .map(|i| sha256d(&(i as u64).to_le_bytes()))
        .collect();
    ids[at] = txid(&tx).unwrap();
    let mut chain = vec![mine([3; 32], merkle_root(&ids), 0x207fffff, 1_700_000_000)];
    for k in 0..extra {
        let p = chain.last().unwrap().hash();
        chain.push(mine(p, [k as u8; 32], 0x207fffff, 1_700_000_600 + k as u32));
    }
    let mb = build_merkle_block(chain[0], &ids, &[at]).serialize();
    (tx, mb, chain)
}

#[test]
fn anchor_tx_proof_verifies_with_confirmations() {
    let (tx, mb, chain) = fixture(11, 5, 5);
    let ok = verify(&tx, &mb, &chain, Network::Regtest, 6, 0.0).unwrap();
    assert_eq!(ok.confirmations, 6);
    assert_eq!(ok.txid, txid(&tx).unwrap());
    assert_eq!(
        verify(&tx, &mb, &chain, Network::Regtest, 7, 0.0),
        Err(SpvError::TooFewConfirmations { have: 6, need: 7 })
    );
    // the same headers are far too easy for mainnet or testnet
    assert_eq!(
        verify(&tx, &mb, &chain, Network::Mainnet, 1, 0.0),
        Err(SpvError::TargetAboveLimit)
    );
    // a different transaction is not proven by this branch
    let other = anchor::raw_tx_with_data(&anchor::payload(7777, 130, &[9; 32]));
    assert_eq!(
        verify(&other, &mb, &chain, Network::Regtest, 1, 0.0),
        Err(SpvError::TxNotInProof)
    );
}

#[test]
fn partial_trees_match_full_roots_for_every_size_and_position() {
    for total in 1..=40usize {
        let ids: Vec<H256> = (0..total)
            .map(|i| sha256d(&[i as u8, total as u8]))
            .collect();
        let root = merkle_root(&ids);
        let h = Header { raw: [0; 80] };
        for at in 0..total {
            let mb = build_merkle_block(h, &ids, &[at]);
            let bytes = mb.serialize();
            assert_eq!(MerkleBlock::parse(&bytes).unwrap(), mb);
            let (r, m) = mb.extract().unwrap();
            assert_eq!(r, root, "total {total} at {at}");
            assert_eq!(m, vec![ids[at]]);
        }
        // several matches at once
        let all: Vec<usize> = (0..total).step_by(3).collect();
        let (r, m) = build_merkle_block(h, &ids, &all).extract().unwrap();
        assert_eq!(r, root);
        assert_eq!(m.len(), all.len());
    }
}

#[test]
fn every_single_byte_change_to_the_proof_is_caught() {
    let (tx, mb, chain) = fixture(11, 5, 2);
    let good = verify(&tx, &mb, &chain, Network::Regtest, 3, 0.0).unwrap();
    for i in 0..mb.len() {
        for flip in [0x01u8, 0x80] {
            let mut bad = mb.clone();
            bad[i] ^= flip;
            match verify(&tx, &bad, &chain, Network::Regtest, 3, 0.0) {
                Err(_) => {}
                // The transaction count (bytes 80..84) is not committed to by the merkle root, so
                // a changed count can still describe a tree with the same root and the same leaf.
                // That proves nothing new: the result must be identical.
                Ok(r) if (80..84).contains(&i) => assert_eq!(r, good, "byte {i}"),
                Ok(_) => panic!("byte {i} flip {flip:#x} accepted"),
            }
        }
    }
    for i in 0..tx.len() {
        let mut bad = tx.clone();
        bad[i] ^= 1;
        assert!(
            verify(&bad, &mb, &chain, Network::Regtest, 3, 0.0).is_err(),
            "tx byte {i}"
        );
    }
    // truncation and trailing bytes
    for n in 0..mb.len() {
        assert!(verify(&tx, &mb[..n], &chain, Network::Regtest, 1, 0.0).is_err());
    }
    let mut longer = mb.clone();
    longer.push(0);
    assert!(verify(&tx, &longer, &chain, Network::Regtest, 1, 0.0).is_err());
}

#[test]
fn header_chain_must_link_and_carry_work() {
    let (tx, mb, chain) = fixture(4, 1, 4);
    // drop a middle header
    let mut gap = chain.clone();
    gap.remove(2);
    assert_eq!(
        verify(&tx, &mb, &gap, Network::Regtest, 1, 0.0),
        Err(SpvError::BrokenChain(2))
    );
    // a header that does not meet its own target
    let mut weak = chain.clone();
    let mut raw = weak[3].raw;
    loop {
        raw[76] = raw[76].wrapping_add(1);
        if (Header { raw }).check_pow(Network::Regtest).is_err() {
            break;
        }
    }
    weak[3] = Header { raw };
    assert!(verify(&tx, &mb, &weak, Network::Regtest, 1, 0.0).is_err());
    // the proof's block must be the first header
    assert_eq!(
        verify(&tx, &mb, &chain[1..], Network::Regtest, 1, 0.0),
        Err(SpvError::HeaderMismatch)
    );
    assert!(verify(&tx, &mb, &[], Network::Regtest, 0, 0.0).is_err());
    // a work floor the headers do not reach
    assert!(matches!(
        verify(&tx, &mb, &chain, Network::Regtest, 1, 10.0),
        Err(SpvError::TooLittleWork { .. })
    ));
}

#[test]
fn duplicate_subtree_ambiguity_is_refused() {
    // CVE-2012-2459: [a, b, c] and [a, b, c, c] have the same merkle root.
    let ids: Vec<H256> = (0..3u8).map(|i| sha256d(&[i])).collect();
    let mut dup = ids.clone();
    dup.push(ids[2]);
    assert_eq!(merkle_root(&ids), merkle_root(&dup));
    let h = Header { raw: [0; 80] };
    assert!(build_merkle_block(h, &ids, &[2]).extract().is_ok());
    assert_eq!(
        build_merkle_block(h, &dup, &[2]).extract(),
        Err(SpvError::BadMerkleTree("duplicate sibling hashes"))
    );
}

#[test]
fn sixty_four_byte_transactions_are_refused() {
    let mut t = vec![1, 0, 0, 0, 1]; // version, 1 input
    t.extend_from_slice(&[0u8; 36]); // outpoint
    t.extend_from_slice(&[0, 0xff, 0xff, 0xff, 0xff]); // empty script, sequence
    t.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 4]); // 1 output, value 0, 4-byte script
    t.extend_from_slice(&[0x51; 4]);
    t.extend_from_slice(&[0; 4]); // locktime
    assert_eq!(t.len(), 64);
    assert!(strip_witness(&t).is_ok());
    assert_eq!(txid(&t), Err(SpvError::Ambiguous64ByteTx));
}

#[test]
fn segwit_txid_ignores_the_witness() {
    let legacy = anchor::raw_tx_with_data(&anchor::payload(1, 10, &[1; 32]));
    let mut sw = legacy[..4].to_vec();
    sw.extend_from_slice(&[0, 1]); // marker, flag
    sw.extend_from_slice(&legacy[4..legacy.len() - 4]);
    sw.extend_from_slice(&[2, 3, 0xaa, 0xbb, 0xcc, 1, 0xdd]); // witness: 2 items
    sw.extend_from_slice(&legacy[legacy.len() - 4..]);
    assert_eq!(txid(&sw).unwrap(), txid(&legacy).unwrap());
    // and the anchor parser reads the same anchor from it
    assert_eq!(
        anchor::anchors_in_tx(&sw, 1).unwrap(),
        anchor::anchors_in_tx(&legacy, 1).unwrap()
    );
    // segwit marker with all-empty witnesses is invalid
    let mut empty = sw.clone();
    let w = empty.len() - 4 - 7;
    empty.splice(w..w + 7, [0u8]);
    assert!(strip_witness(&empty).is_err());
}

#[test]
fn header_files_parse_with_comments_and_fail_closed() {
    let text = format!("# block 0\n{GENESIS_HEADER}\n\n{BLOCK1_HEADER}  # block 1\n");
    let hs = parse_headers(&text).unwrap();
    assert_eq!(hs.len(), 2);
    assert!(parse_headers(&GENESIS_HEADER[..158]).is_err());
    assert!(parse_headers("zz").is_err());
    assert!(parse_headers("").is_err());
}

#[test]
fn display_hex_roundtrip() {
    let h = hash_from_display_hex(GENESIS_HASH).unwrap();
    assert_eq!(h, hdr(GENESIS_HEADER).hash());
    assert_eq!(display_hex(&h), GENESIS_HASH);
    assert!(hash_from_display_hex("abcd").is_none());
}

#[test]
fn garbage_never_panics() {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..30_000 {
        let len = (next() % 200) as usize;
        let v: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if let Ok(mb) = MerkleBlock::parse(&v) {
            let _ = mb.extract();
        }
        let _ = strip_witness(&v);
        let _ = target_from_bits(next() as u32);
        let _ = parse_headers(&hex::encode(&v));
    }
    // a huge claimed transaction count with few hashes must not loop or allocate wildly
    let mut mb = vec![0u8; 80];
    mb.extend_from_slice(&u32::MAX.to_le_bytes());
    mb.extend_from_slice(&[1]);
    mb.extend_from_slice(&[0; 32]);
    mb.extend_from_slice(&[1, 1]);
    assert!(MerkleBlock::parse(&mb).unwrap().extract().is_err());
}
