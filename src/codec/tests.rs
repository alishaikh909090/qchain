use super::*;
use crate::chain::*;
use crate::consensus::VoteKind;
use crate::crypto::Keypair;
use crate::p2p::Msg;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Golden vectors: the bytes bincode 1.3 (fixint, little-endian — the options qchain always used)
/// produced for these exact values, recorded from bincode itself before it was removed from the
/// build. Any change in the codec's output breaks these tests.
const GOLDEN_EVERYTHING: &str = "0101030207060504faffffffffffffff55555555555555555555555555555555ffd4fe00000080fbffffffffffffff010000000000000000000000000000800000c03fed5b47cae292c4d4c3a90a0000000000000071636861696e20e29c93030000000000000000ff070909090909000103000000000000000100020003004d0000000400000000000000000000000100000005000200000001feffffffffffffff030000000001010000000000000078020000000000000001000000000000006b010001000000000000007a02010102000000000000000000000000000000020000000000000001020304";
const GOLDEN_CHARS: [&str; 4] = ["61", "dfbf", "efbfbf", "f48fbfbf"];
const GOLDEN_TX_BODY: &str = "014df2beb33c33e527468ddb0d81cfaa41155a052861193709e2ce89e64207179e070000000101010101010101010101010101010101010101010101010101010101010101000000000500000000000000000000000102020202020202020202020202020202020202020202020202020202020202020a0000000000000003030303030303030303000a00000000000000040404040404040404040100000000000000030000000000000009000000";
const GOLDEN_HEADER: &str = "09000000030000000000000001000000010101010101010101010101010101010101010101010101010101010101010102020202020202020202020202020202020202020202020202020202020202020303030303030303030303030303030303030303030303030303030303030303040404040404040404040404040404040404040404040404040404040404040406060606060606060606060606060606060606060606060606060606060606067b68e5cf8b010000";
/// sha3-256 of the encodings (the values are a few KB)
const GOLDEN_GENESIS_SHA3: &str =
    "cd520a6202f91f31688989a75a9313eb25fa72d534a9e60a83458c0afd4691eb";
const GOLDEN_STATE_SHA3: &str = "97afcfb5bf5598edf58e9140d4f6352f024d65fb93abc06f229b6a14d59cbf19";

/// encode == golden, and decoding then re-encoding gives the same bytes
fn golden<T: Serialize + for<'a> Deserialize<'a> + std::fmt::Debug>(v: &T, want_hex: &str) {
    let ours = to_vec(v).unwrap();
    assert_eq!(hex::encode(&ours), want_hex, "encoding changed for {v:?}");
    roundtrip(v);
}
fn roundtrip<T: Serialize + for<'a> Deserialize<'a> + std::fmt::Debug>(v: &T) {
    let ours = to_vec(v).unwrap();
    let back: T = from_slice(&ours).unwrap();
    assert_eq!(to_vec(&back).unwrap(), ours, "roundtrip changed {v:?}");
}
fn sha3_hex(b: &[u8]) -> String {
    hex::encode(crate::crypto::sha3(b))
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
enum E {
    Unit,
    New(u16),
    Tup(u8, i64),
    St { a: bool, b: Option<String> },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Unit;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Newtype(u32);

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Everything {
    b: bool,
    u: (u8, u16, u32, u64, u128),
    i: (i8, i16, i32, i64, i128),
    f: (f32, f64),
    c: char,
    s: String,
    bytes: Vec<u8>,
    arr: [u8; 5],
    opt: (Option<u8>, Option<Vec<u16>>),
    unit: (),
    us: Unit,
    nt: Newtype,
    es: Vec<E>,
    map: BTreeMap<String, (u8, Option<bool>)>,
    nested: Vec<Vec<[u8; 2]>>,
}

fn everything() -> Everything {
    Everything {
        b: true,
        u: (1, 0x0203, 0x0405_0607, u64::MAX - 5, u128::MAX / 3),
        i: (-1, -300, i32::MIN, -5, i128::MIN + 1),
        f: (1.5, -2.25e100),
        c: 'é',
        s: "qchain ✓".into(),
        bytes: vec![0, 255, 7],
        arr: [9; 5],
        opt: (None, Some(vec![1, 2, 3])),
        unit: (),
        us: Unit,
        nt: Newtype(77),
        es: vec![
            E::Unit,
            E::New(5),
            E::Tup(1, -2),
            E::St {
                a: false,
                b: Some("x".into()),
            },
        ],
        map: [
            ("k".to_string(), (1, None)),
            ("z".to_string(), (2, Some(true))),
        ]
        .into_iter()
        .collect(),
        nested: vec![vec![], vec![[1, 2], [3, 4]]],
    }
}

/// Deterministic qchain values (keys from fixed seeds, no signatures) for golden vectors.
fn det_body() -> TxBody {
    TxBody {
        scheme: 1,
        from: Keypair::from_seed(&[1; 32]).address(),
        kind: TxKind::Evidence(Box::new(Evidence {
            offender: [1; 32],
            kind: VoteKind::Prevote,
            height: 5,
            round: 0,
            hash_a: Some([2; 32]),
            sig_a: vec![3; 10],
            hash_b: None,
            sig_b: vec![4; 10],
        })),
        fee: 1,
        nonce: 3,
        chain_id: 9,
    }
}
fn det_header() -> Header {
    Header {
        chain_id: 9,
        height: 3,
        round: 1,
        prev: [1; 32],
        tx_root: [2; 32],
        last_commit_root: [3; 32],
        state_root: [4; 32],
        proposer: [6; 32],
        time: 1_700_000_000_123,
    }
}
fn det_genesis() -> Genesis {
    Genesis {
        chain_id: 9,
        validators: (1..4u8)
            .map(|i| (Keypair::from_seed(&[i; 32]).pk.clone(), 100_000 * i as u64))
            .collect(),
        alloc: vec![([7; 32], 5), ([8; 32], 1 << 40)],
    }
}

#[test]
fn every_serde_shape_matches_bincode_byte_for_byte() {
    golden(&everything(), GOLDEN_EVERYTHING);
    for (c, want) in ['a', '\u{7ff}', '\u{ffff}', '\u{10ffff}']
        .iter()
        .zip(GOLDEN_CHARS)
    {
        golden(c, want);
    }
}

fn sample_block(kp: &Keypair, vals: &[Keypair]) -> Block {
    let t1 = Tx::new(kp, [5; 32], 10, 1, 0, 9);
    let t2 = Tx::build(kp, TxKind::Stake { amount: 20_000 }, 1, 1, 9).without_pk();
    let t3 = Tx::build(kp, TxKind::SetCommission { bps: 500 }, 1, 2, 9);
    let vote =
        |k: &Keypair| SignedVote::sign(k, 9, VoteKind::Precommit, 3, 1, Some([4; 32])).as_vote();
    Block {
        header: Header {
            chain_id: 9,
            height: 3,
            round: 1,
            prev: [1; 32],
            tx_root: [2; 32],
            last_commit_root: [3; 32],
            state_root: [4; 32],
            proposer: [6; 32],
            time: 1_700_000_000_123,
        },
        txs: vec![t1, t2, t3],
        last_commit: vals.iter().map(vote).collect(),
        votes: vec![vote(&vals[0])],
    }
}

#[test]
fn qchain_types_roundtrip_and_match_golden() {
    let kp = Keypair::generate();
    let vals: Vec<Keypair> = (0..3).map(|_| Keypair::generate()).collect();
    let b = sample_block(&kp, &vals);
    roundtrip(&b);
    roundtrip(&b.header);
    for t in &b.txs {
        roundtrip(t);
        roundtrip(&t.body);
    }
    // every network message shape
    let msgs = vec![
        Msg::Hello {
            height: 7,
            listen: Some("1.2.3.4:9100".into()),
        },
        Msg::GetPeers,
        Msg::Peers(vec!["a:1".into(), "b:2".into()]),
        Msg::Tx(b.txs[0].clone()),
        Msg::Proposal {
            block: b.clone(),
            round: 2,
            pol_round: Some(1),
            sig: vec![1, 2, 3],
        },
        Msg::Vote(SignedVote::sign(&vals[1], 9, VoteKind::Prevote, 4, 0, None)),
        Msg::Commit(b.clone()),
        Msg::GetBlocks { from: 12 },
        Msg::Blocks(vec![b.clone(), b.clone()]),
        Msg::GetAccount([8; 32]),
        Msg::GetStatus,
        Msg::GetValidators,
        Msg::Ack("ok".into()),
    ];
    for m in &msgs {
        let back: Msg = from_slice(&to_vec(m).unwrap()).unwrap();
        assert_eq!(to_vec(&back).unwrap(), to_vec(m).unwrap());
    }
    // evidence transactions (boxed structs inside enums)
    let ev = Tx::build(
        &kp,
        TxKind::Evidence(Box::new(Evidence {
            offender: [1; 32],
            kind: VoteKind::Prevote,
            height: 5,
            round: 0,
            hash_a: Some([2; 32]),
            sig_a: vec![3; 10],
            hash_b: None,
            sig_b: vec![4; 10],
        })),
        1,
        3,
        9,
    );
    roundtrip(&ev);
    // genesis
    let g = Genesis {
        chain_id: 9,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![(kp.address(), 5)],
    };
    roundtrip(&g);
    // a whole chain state, as snapshots store it
    let c = Chain::from_genesis(&g);
    roundtrip(&c.state);
    // golden: deterministic values (seeded keys, no signatures)
    golden(&det_body(), GOLDEN_TX_BODY);
    golden(&det_header(), GOLDEN_HEADER);
    let g = det_genesis();
    assert_eq!(sha3_hex(&to_vec(&g).unwrap()), GOLDEN_GENESIS_SHA3);
    roundtrip(&g);
    // the state as bincode wrote it up to v0.16 (State has since gained protocol-2 fields; it is
    // not stored or sent, so only these parts, which feed protocol-1 state roots, are pinned)
    let st = Chain::from_genesis(&g).state;
    let v1 = (
        &st.accounts,
        &st.validators,
        &st.unbonding,
        &st.delegations,
        st.minted,
        st.burned,
    );
    assert_eq!(sha3_hex(&to_vec(&v1).unwrap()), GOLDEN_STATE_SHA3);
    roundtrip(&st);
}

/// A real chain written by qchain v0.15.1 (bincode build): the public Bitcoin-anchor demo network
/// (genesis, 31 stored blocks, tip). Every stored record decodes and re-encodes to the exact bytes on
/// disk, and the chain replays to the block hash anchored on Bitcoin testnet4 at height 30.
#[test]
fn chain_written_by_bincode_build_loads() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chain-v0.15.1");
    let gb = std::fs::read(dir.join("genesis.bin")).unwrap();
    let g: Genesis = from_slice(&gb).unwrap();
    assert_eq!(to_vec(&g).unwrap(), gb);
    let buf = std::fs::read(dir.join("blocks.bin")).unwrap();
    let mut seq: Vec<Block> = vec![];
    let mut i = 0;
    while i < buf.len() {
        let len = u32::from_be_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
        let rec = &buf[i + 4..i + 4 + len];
        let b: Block = from_slice(rec).unwrap();
        assert_eq!(
            to_vec(&b).unwrap(),
            rec,
            "block {} re-encodes differently",
            b.header.height
        );
        seq.push(b);
        i += 4 + len;
    }
    let tb = std::fs::read(dir.join("tip.bin")).unwrap();
    let tip: Block = from_slice(&tb).unwrap();
    assert_eq!(to_vec(&tip).unwrap(), tb);
    seq.retain(|b| b.header.height < tip.header.height);
    seq.push(tip);
    for k in 0..seq.len() - 1 {
        seq[k].votes = seq[k + 1].last_commit.clone();
    }
    let mut c = Chain::from_genesis(&g);
    let mut at30 = None;
    for b in seq {
        let h = b.header.height;
        c.commit(b)
            .unwrap_or_else(|e| panic!("block {h} refused: {e:?}"));
        if h == 30 {
            at30 = Some(hex::encode(c.tip().header.hash()));
        }
    }
    assert_eq!(c.height(), 32);
    assert_eq!(
        at30.unwrap(),
        "dd2df45ddff56b9e699fc7551afdf5afb5524d54b85c99a6284eab0693b082d1"
    );
}

#[test]
fn decoding_is_strict() {
    let v: (bool, Option<u8>, String) = (true, Some(3), "hi".into());
    let b = to_vec(&v).unwrap();
    // trailing byte
    let mut t = b.clone();
    t.push(0);
    assert!(from_slice::<(bool, Option<u8>, String)>(&t).is_err());
    // every truncation
    for n in 0..b.len() {
        assert!(
            from_slice::<(bool, Option<u8>, String)>(&b[..n]).is_err(),
            "prefix {n}"
        );
    }
    // invalid bool, option tag, UTF-8
    let mut bad = b.clone();
    bad[0] = 2;
    assert!(from_slice::<(bool, Option<u8>, String)>(&bad).is_err());
    let mut bad = b.clone();
    bad[1] = 2;
    assert!(from_slice::<(bool, Option<u8>, String)>(&bad).is_err());
    let mut bad = b.clone();
    let last = bad.len() - 1;
    bad[last] = 0xff;
    assert!(from_slice::<(bool, Option<u8>, String)>(&bad).is_err());
    // unknown enum variant
    assert!(from_slice::<E>(&99u32.to_le_bytes()).is_err());
}

#[test]
fn hostile_lengths_do_not_allocate() {
    // a Vec claiming 2^60 elements in a 16-byte input is refused before any allocation
    let mut b = (1u64 << 60).to_le_bytes().to_vec();
    b.extend_from_slice(&[0; 8]);
    assert!(from_slice::<Vec<u64>>(&b).is_err());
    assert!(from_slice::<String>(&b).is_err());
    assert!(from_slice::<BTreeMap<u8, u8>>(&b).is_err());
    // a Msg::Blocks claiming u64::MAX blocks
    let mut m = 8u32.to_le_bytes().to_vec(); // variant index of Blocks
    m.extend_from_slice(&u64::MAX.to_le_bytes());
    assert!(from_slice::<Msg>(&m).is_err());
}

#[test]
fn garbage_never_panics() {
    let kp = Keypair::generate();
    let vals: Vec<Keypair> = (0..2).map(|_| Keypair::generate()).collect();
    let good = to_vec(&Msg::Commit(sample_block(&kp, &vals))).unwrap();
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..3000 {
        // random bytes
        let len = (rnd() % 300) as usize;
        let v: Vec<u8> = (0..len).map(|_| rnd() as u8).collect();
        let _ = from_slice::<Msg>(&v);
        let _ = from_slice::<Tx>(&v);
        // a valid message with a few bytes corrupted: decoding may succeed or fail, never panic,
        // and whatever it accepts re-encodes to exactly the bytes it read
        let mut c = good.clone();
        for _ in 0..3 {
            let i = (rnd() as usize) % c.len();
            c[i] = rnd() as u8;
        }
        if let Ok(m) = from_slice::<Msg>(&c) {
            assert_eq!(
                to_vec(&m).unwrap(),
                c,
                "accepted bytes do not re-encode identically"
            );
        }
    }
}
