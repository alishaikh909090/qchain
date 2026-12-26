//! Conformance test vectors (`docs/test-vectors.json`), for anyone writing another client and for
//! auditors checking `docs/PROTOCOL_SPEC.md` against the code.
//!
//! Every value is computed from fixed inputs, except the ML-DSA signatures: ML-DSA signing is
//! randomized (hedged), so the file stores one signature of each kind, and the check verifies it and
//! recomputes everything that depends on it (transaction id, transaction root).
//!
//! `cargo test --lib vectors` checks the file; `cargo test --lib write_test_vectors -- --ignored`
//! regenerates it (only when the protocol deliberately changes).

use crate::chain::*;
use crate::consensus::VoteKind;
use crate::crypto::*;
use serde_json::{Value, json};

fn h(b: &[u8]) -> String {
    hex::encode(b)
}

fn key(i: u8) -> Keypair {
    Keypair::from_seed(&[i; 32])
}

/// The sample transaction body (a transfer from key 1 to key 2).
fn tx_body() -> TxBody {
    TxBody {
        scheme: SCHEME_MLDSA65,
        from: key(1).address(),
        kind: TxKind::Transfer {
            to: key(2).address(),
            amount: 12_345,
        },
        fee: 1,
        nonce: 7,
        chain_id: 4242,
    }
}

fn genesis() -> Genesis {
    Genesis {
        chain_id: 4242,
        validators: vec![(key(3).pk.clone(), 100_000), (key(4).pk.clone(), 50_000)],
        alloc: vec![(key(1).address(), 1_000_000), (key(2).address(), 5)],
    }
}

/// Everything that follows from fixed inputs and from the stored signatures `tx_sig` and `vote_sig`.
fn compute(tx_sig: &[u8], vote_sig: &[u8]) -> Value {
    let body = tx_body();
    let tx = Tx {
        body: body.clone(),
        sig: tx_sig.to_vec(),
        pk: Some(key(1).pk.clone()),
    };
    let vb = vote_bytes(4242, VoteKind::Precommit, 9, 2, Some([0xab; 32]));
    let vote = Vote {
        validator: key(3).address(),
        round: 2,
        sig: vote_sig.to_vec(),
    };
    let g = genesis();
    let c1 = Chain::from_genesis_protocol(&g, 1);
    let c2 = Chain::from_genesis_protocol(&g, 2);
    let c3 = Chain::from_genesis_protocol(&g, 3);
    // protocol 5 counts millionths, so its genesis has a million times the numbers; then sixteen blocks without transactions
    let mut g4 = genesis();
    g4.validators.iter_mut().for_each(|v| v.1 *= 1_000_000);
    g4.alloc.iter_mut().for_each(|a| a.1 *= 1_000_000);
    let mut c4 = Chain::from_genesis_protocol(&g4, 5);
    let root4 = state_root(&c4.state);
    let mut run4 = vec![];
    let mut time = 1_800_000_000_000u64;
    for height in 1..=16u64 {
        let leader = c4.proposer_for(height, 0);
        time += height * height * 1_000; // from the eighth on more than a minute apart
        if height > 12 {
            time += 3 * crate::rules::DAY; // so that the first marks are given up
        }
        begin_block(&mut c4.state, height, &[], &[], &leader, time).unwrap();
        run4.push(json!([time, h(&leader)]));
    }
    let entry = (b"name", b"qchain!");
    let stored = [&key(1).address()[..], entry.1].concat();
    let mut with = c4.state.clone();
    let mut st = with.v3.storage.take(&[0x11; 32]);
    std::sync::Arc::make_mut(&mut st).insert(entry.0.to_vec(), stored.clone());
    (with.v3.storage).put_back([0x11; 32], st, [&entry.0.to_vec()]);
    with.v5.deposits = crate::vm::deposit(with.rules(), entry.0.len(), entry.1.len());
    let deploy = TxKind::Deploy {
        code: b"\0asm\x01\0\0\0".to_vec(),
        input: b"hi".to_vec(),
        gas: 2_000_000,
        admin: Some([0x22; 32]),
    };
    let upgrade = TxKind::Upgrade {
        contract: [0x11; 32],
        code: b"\0asm\x01\0\0\0".to_vec(),
        input: vec![9],
        gas: 3_000_000,
    };
    let set_admin = TxKind::SetAdmin {
        contract: [0x11; 32],
        admin: None,
    };
    let smt_entries: std::collections::BTreeMap<Hash, Hash> = (0u64..5)
        .map(|i| (sha3(&i.to_le_bytes()), sha3(&(i + 100).to_le_bytes())))
        .collect();
    let gas_fees: Vec<Value> = [1u64, 999_999, 1_000_000, 1_000_001, 20_000_000]
        .iter()
        .map(|g| json!([g, crate::vm::gas_fee(*g)]))
        .collect();
    let call = TxKind::Call {
        contract: [0x11; 32],
        method: "transfer".into(),
        input: vec![1, 2, 3],
        amount: 5,
        gas: 1_500_000,
    };
    let (i2r, r2i) = crate::p2p::session_keys(&[1; 32], &[2; 32], &[3; 32]);
    json!({
        "about": "qchain conformance vectors; see docs/PROTOCOL_SPEC.md. Keys come from 32-byte seeds: key i = ML-DSA-65 KeyGen(seed = 32 bytes of value i).",
        "keys": (1u8..=4).map(|i| json!({
            "seed_byte": i,
            "public_key": h(&key(i).pk),
            "address": h(&key(i).address()),
            "address_checked": with_check(&key(i).address()),
        })).collect::<Vec<_>>(),
        "tx": {
            "body": {"scheme": 1, "from": h(&body.from), "kind": "Transfer", "to": h(&key(2).address()),
                     "amount": 12_345, "fee": 1, "nonce": 7, "chain_id": 4242},
            "body_encoding": h(&crate::codec::to_vec(&body).unwrap()),
            "signature_context": "qchain/tx/v1",
            "signature": h(tx_sig),
            "signature_valid": tx.sig_ok_with(None),
            "tx_encoding": h(&crate::codec::to_vec(&tx).unwrap()),
            "id": h(&tx.id()),
            "tx_root_of_this_tx": h(&tx_root(std::slice::from_ref(&tx))),
        },
        "tx_root_empty": h(&tx_root(&[])),
        "vote": {
            "fields": {"chain_id": 4242, "kind": "Precommit", "height": 9, "round": 2, "hash": h(&[0xab; 32])},
            "vote_bytes": h(&vb),
            "signature_context": "qchain/vote/v1",
            "signer": h(&key(3).address()),
            "signature": h(vote_sig),
            "signature_valid": verify(&key(3).pk, &vb, vote_sig, CTX_VOTE),
            "votes_root_of_this_vote": h(&votes_root(std::slice::from_ref(&vote))),
        },
        "vote_bytes_nil_prevote": h(&vote_bytes(4242, VoteKind::Prevote, 9, 0, None)),
        "votes_root_empty": h(&votes_root(&[])),
        "proposal_bytes": h(&proposal_bytes(4242, 9, 3, Some(1), [0xcd; 32])),
        "proposal_bytes_no_pol": h(&proposal_bytes(4242, 9, 0, None, [0xcd; 32])),
        "genesis": {
            "chain_id": 4242,
            "validators": [{"key_seed_byte": 3, "stake": 100_000}, {"key_seed_byte": 4, "stake": 50_000}],
            "alloc": [{"key_seed_byte": 1, "amount": 1_000_000}, {"key_seed_byte": 2, "amount": 5}],
            "protocol_1": {
                "genesis_bin_sha3": h(&sha3(&genesis_to_bytes(&g, 1))),
                "state_root": h(&state_root(&c1.state)),
                "genesis_block_hash": h(&c1.tip().header.hash()),
                "leader_height_1_round_0": h(&c1.proposer_for(1, 0)),
                "leader_height_1_round_1": h(&c1.proposer_for(1, 1)),
            },
            "protocol_2": {
                "genesis_bin_sha3": h(&sha3(&genesis_to_bytes(&g, 2))),
                "state_root": h(&state_root(&c2.state)),
                "genesis_block_hash": h(&c2.tip().header.hash()),
            },
            "protocol_3": {
                "genesis_bin_sha3": h(&sha3(&genesis_to_bytes(&g, 3))),
                "state_root": h(&state_root(&c3.state)),
                "genesis_block_hash": h(&c3.tip().header.hash()),
            },
            "protocol_5": {
                "about": "a draft: these values can still change. Every stake and amount above times 1,000,000, then sixteen blocks without transactions and without last_commit: [time in ms, leader of round 0]",
                "genesis_bin_sha3": h(&sha3(&genesis_to_bytes(&g4, 5))),
                "state_root": h(&root4),
                "genesis_block_hash": h(&c4.tip().header.hash()),
                "blocks": run4,
                "minted": c4.state.minted,
                "gap": c4.state.v5.gap,
                "turns": c4.state.v5.turns.iter().map(|(a, n)| json!([h(a), n.to_string()])).collect::<Vec<_>>(),
                "marks": c4.state.v5.marks,
                "state_root_after": h(&state_root(&c4.state)),
                "entry": {
                    "about": "then contract 1111... stores this for key 1: what is stored, the deposit kept for it, and the state root with both (its coins are not taken here)",
                    "key": h(entry.0),
                    "value": h(entry.1),
                    "stored": h(&stored),
                    "deposit": with.v5.deposits,
                    "state_root": h(&state_root(&with)),
                },
            },
        },
        "merkle_tree": {
            "about": "smt.rs: crit-bit Merkle tree; entries are (key, value hash) with key i = SHA3(u64 LE i), value = SHA3(u64 LE i+100)",
            "entries": smt_entries.iter().map(|(k, v)| json!([h(k), h(v)])).collect::<Vec<_>>(),
            "root": h(&crate::smt::root_of(&smt_entries)),
            "tree_key_account_of_key_1": h(&crate::smt::tree_key(1, &key(1).address())),
        },
        "contracts": {
            "deploy": {"code": "0061736d01000000", "input": h(b"hi"), "gas": 2_000_000, "admin": h(&[0x22; 32]),
                       "kind_encoding": h(&crate::codec::to_vec(&deploy).unwrap())},
            "upgrade": {"contract": h(&[0x11; 32]), "code": "0061736d01000000", "input": "09", "gas": 3_000_000,
                        "kind_encoding": h(&crate::codec::to_vec(&upgrade).unwrap())},
            "set_admin_none": {"contract": h(&[0x11; 32]),
                               "kind_encoding": h(&crate::codec::to_vec(&set_admin).unwrap())},
            "call": {"contract": h(&[0x11; 32]), "method": "transfer", "input": "010203", "amount": 5, "gas": 1_500_000,
                     "kind_encoding": h(&crate::codec::to_vec(&call).unwrap())},
            "contract_address": {"deployer_seed_byte": 1, "nonce": 7,
                                 "address": h(&crate::vm::contract_address(&key(1).address(), 7))},
            "gas_fee": gas_fees,
        },
        "transport_keys": {
            "inputs": {"kem_secret": h(&[1; 32]), "x25519_secret": h(&[2; 32]), "transcript_t2": h(&[3; 32])},
            "initiator_to_responder": h(&i2r),
            "responder_to_initiator": h(&r2i),
        },
        "anchor_payload": {
            "chain_id": 20261214, "height": 30,
            "block_hash": "dd2df45ddff56b9e699fc7551afdf5afb5524d54b85c99a6284eab0693b082d1",
            "payload": h(&crate::anchor::payload(20261214, 30, &hex::decode("dd2df45ddff56b9e699fc7551afdf5afb5524d54b85c99a6284eab0693b082d1").unwrap().try_into().unwrap())),
        },
    })
}

fn path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/test-vectors.json")
}

#[test]
fn test_vectors_match_the_code() {
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path()).unwrap()).unwrap();
    let sig = |p: &str| hex::decode(file.pointer(p).unwrap().as_str().unwrap()).unwrap();
    let now = compute(&sig("/tx/signature"), &sig("/vote/signature"));
    assert_eq!(now["tx"]["signature_valid"], true);
    assert_eq!(now["vote"]["signature_valid"], true);
    assert_eq!(
        now, file,
        "docs/test-vectors.json differs from what the code computes"
    );
}

#[test]
#[ignore]
fn write_test_vectors() {
    // keep the stored signatures (ML-DSA signing is randomized); make new ones only for a new file
    let old: Option<Value> = std::fs::read_to_string(path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let stored = |p: &str| {
        old.as_ref()
            .and_then(|f| f.pointer(p)?.as_str().map(|s| hex::decode(s).unwrap()))
    };
    let body = crate::codec::to_vec(&tx_body()).unwrap();
    let tx_sig = stored("/tx/signature").unwrap_or_else(|| key(1).sign(&body, CTX_TX));
    let vb = vote_bytes(4242, VoteKind::Precommit, 9, 2, Some([0xab; 32]));
    let vote_sig = stored("/vote/signature").unwrap_or_else(|| key(3).sign(&vb, CTX_VOTE));
    let v = compute(&tx_sig, &vote_sig);
    std::fs::write(path(), serde_json::to_string_pretty(&v).unwrap() + "\n").unwrap();
}
