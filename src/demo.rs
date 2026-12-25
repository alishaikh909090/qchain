//! Offline self-test: consensus rules, tx/block attacks, staking and slashing, supply accounting.

use crate::chain::*;
use crate::consensus::VoteKind;
use crate::crypto::*;
use std::time::Instant;

pub(crate) const CID: u32 = 7777;

/// A round-`round` precommit certificate entry for block `hh` at `height`.
pub(crate) fn precommit(k: &Keypair, height: u64, round: u32, hh: Hash) -> Vote {
    Vote {
        validator: k.address(),
        round,
        sig: k.sign(
            &vote_bytes(CID, VoteKind::Precommit, height, round, Some(hh)),
            CTX_VOTE,
        ),
    }
}

/// Two conflicting prevotes by `k` (same height and round, different blocks).
fn double_sign(k: &Keypair, height: u64) -> Evidence {
    let (a, b) = ([0x11u8; 32], [0x22u8; 32]);
    let ba = vote_bytes(CID, VoteKind::Prevote, height, 0, Some(a));
    let bb = vote_bytes(CID, VoteKind::Prevote, height, 0, Some(b));
    Evidence {
        offender: k.address(),
        kind: VoteKind::Prevote,
        height,
        round: 0,
        hash_a: Some(a),
        sig_a: k.sign(&ba, CTX_VOTE),
        hash_b: Some(b),
        sig_b: k.sign(&bb, CTX_VOTE),
    }
}

pub(crate) fn finalize(vals: &[Keypair], mut b: Block, voters: &[usize]) -> Block {
    let hh = b.header.hash();
    for &i in voters {
        b.votes.push(precommit(&vals[i], b.header.height, 0, hh));
    }
    b
}

/// Build the next block from the current leader with full votes from `voters`.
pub(crate) fn next(
    c: &Chain,
    vals: &[Keypair],
    txs: &[Tx],
    voters: &[usize],
) -> (Block, Vec<(Hash, Reject)>) {
    let leader = c.proposer_for(c.height() + 1, 0);
    let lc = c.tip().votes.clone();
    let (b, d) = c.propose(leader, 0, txs, lc, c.height() + 1);
    (finalize(vals, b, voters), d)
}

fn check(label: &str, r: Result<State, Reject>) {
    match r {
        Ok(_) => panic!("{label}: ACCEPTED (bug!)"),
        Err(e) => println!("  {label:<36} -> {e:?}"),
    }
}

pub fn selftest() {
    println!("== qchain selftest: post-quantum proof-of-stake ==\n");
    let t = Instant::now();
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let (alice, bob, carol, dave) = (
        Keypair::generate(),
        Keypair::generate(),
        Keypair::generate(),
        Keypair::generate(),
    );
    println!(
        "8 ML-DSA-65 keypairs in {:?}; pk {} B, sig {} B",
        t.elapsed(),
        alice.pk.len(),
        alice.sign(b"x", CTX_TX).len()
    );

    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![
            (alice.address(), 1_000_000),
            (bob.address(), 50_000),
            (dave.address(), 500_000),
        ],
    };
    let mut c = Chain::from_genesis(&g);
    let genesis_supply = c.state.supply();
    let all = [0, 1, 2, 3];

    // block 1: transfers
    let txs = vec![
        Tx::new(&alice, bob.address(), 250_000, 10, 0, CID),
        Tx::new(&alice, carol.address(), 100_000, 10, 1, CID),
    ];
    let (b, d) = next(&c, &vals, &txs, &all);
    assert!(d.is_empty());
    c.commit(b).unwrap();
    println!("block 1 final: 2 transfers, 4/4 votes");

    // block 2: malicious mempool
    let mut forged = Tx::new(&alice, bob.address(), 1, 1, 2, CID);
    forged.body.kind = TxKind::Transfer {
        to: carol.address(),
        amount: 600_000,
    };
    let pool = vec![
        txs[0].clone(),
        forged,
        Tx::new(&carol, bob.address(), 10_000_000, 1, 0, CID),
        Tx::new(&alice, bob.address(), 1, 1, 2, 1),
        Tx::build(&bob, TxKind::Unstake { amount: 5 }, 1, 0, CID),
        Tx::new(&carol, alice.address(), 5_000, 1, 0, CID),
    ];
    let labels = [
        "replay",
        "tampered after signing",
        "overspend",
        "cross-chain replay",
        "unstake w/o stake",
        "valid",
    ];
    let (b, d) = next(&c, &vals, &pool, &[0, 2, 3]);
    println!("\nblock 2 mempool (6 txs, 5 malicious), 1 validator offline:");
    for (i, tx) in pool.iter().enumerate() {
        match d.iter().find(|(id, _)| *id == tx.id()) {
            Some((_, e)) => println!("  REJECTED {:<26} -> {:?}", labels[i], e),
            None => println!("  accepted {:<26}", labels[i]),
        }
    }
    c.commit(b).unwrap();

    println!("\nblock-level attacks on height 3:");
    let tx = [Tx::new(&bob, carol.address(), 1_000, 1, 0, CID)];
    check(
        "2/4 stake votes (below 2/3)",
        c.validate(&next(&c, &vals, &tx, &[0, 1]).0),
    );
    let mut b = next(&c, &vals, &tx, &all).0;
    b.txs[0].body.kind = TxKind::Transfer {
        to: carol.address(),
        amount: 40_000,
    };
    check("tx modified after votes", c.validate(&b));
    let leader = c.proposer_for(3, 0);
    let (mut b, _) = c.propose(leader, 0, &tx, c.tip().votes.clone(), 3);
    b.header.state_root[0] ^= 1;
    check("lying state root", c.validate(&finalize(&vals, b, &all)));
    let mut b = next(&c, &vals, &tx, &[0, 1, 2]).0;
    b.votes.push(b.votes[0].clone());
    check("duplicated vote", c.validate(&b));
    let wrong = vals
        .iter()
        .map(|v| v.address())
        .find(|a| *a != leader)
        .unwrap();
    let (b, _) = c.propose(wrong, 0, &tx, c.tip().votes.clone(), 3);
    check(
        "wrong proposer for slot",
        c.validate(&finalize(&vals, b, &all)),
    );
    let mut b = next(&c, &vals, &tx, &all).0;
    b.last_commit
        .push(precommit(&alice, c.height(), 0, c.tip().header.hash()));
    check("fake last_commit entry", c.validate(&b));
    let (b, _) = next(&c, &vals, &tx, &all);
    c.commit(b).unwrap();
    println!("  honest block                         -> committed #3");

    // staking: dave joins
    println!("\nstaking:");
    let (b, d) = next(
        &c,
        &vals,
        &[Tx::build(
            &dave,
            TxKind::Stake { amount: 200_000 },
            1,
            0,
            CID,
        )],
        &all,
    );
    assert!(d.is_empty());
    c.commit(b).unwrap();
    let mut vals = vals;
    vals.push(dave);
    println!(
        "  dave stakes 200000 -> active validators={} total stake={}",
        c.state.active_set().len(),
        c.state.total_power()
    );
    let (b, _) = next(&c, &vals, &[], &[0, 1, 2]);
    check("3 validators, 300k of 600k stake", c.validate(&b));
    let (b, _) = next(&c, &vals, &[], &[0, 1, 4]);
    check("400k of 600k = exactly 2/3", c.validate(&b));
    let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 4]);
    c.commit(b).unwrap();
    println!("  500k of 600k stake                   -> committed #5");

    // double-sign slashing
    println!("\ndouble-sign slashing:");
    let ev = double_sign(&vals[3], c.height() + 1);
    let mut fake = ev.clone();
    fake.sig_b = bob.sign(
        &vote_bytes(CID, VoteKind::Prevote, fake.height, 0, fake.hash_b),
        CTX_VOTE,
    );
    let bob_before = c.state.acct(&bob.address()).balance;
    let pool = [
        Tx::build(&bob, TxKind::Evidence(Box::new(fake)), 0, 1, CID),
        Tx::build(&bob, TxKind::Evidence(Box::new(ev.clone())), 0, 1, CID),
        Tx::build(&carol, TxKind::Evidence(Box::new(ev)), 0, 1, CID),
    ];
    let (b, d) = next(&c, &vals, &pool, &[0, 1, 2, 4]);
    for (id, e) in &d {
        let which = if *id == pool[0].id() {
            "forged evidence"
        } else {
            "same evidence twice"
        };
        println!("  REJECTED {which:<26} -> {e:?}");
    }
    c.commit(b).unwrap();
    let v3 = &c.state.validators[&vals[3].address()];
    println!(
        "  val3 status={} stake={}   reporter bob +{}   burned={}",
        v3.status(c.state.rules()),
        v3.stake,
        c.state.acct(&bob.address()).balance - bob_before,
        c.state.burned
    );
    let (b, _) = next(&c, &vals, &[], &[0, 1, 3, 4]);
    check("slashed val3 still voting", c.validate(&b));
    let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 4]);
    c.commit(b).unwrap();

    // unbonding + downtime
    println!("\nunbonding + downtime:");
    let (b, _) = next(
        &c,
        &vals,
        &[Tx::build(
            &vals[4],
            TxKind::Unstake { amount: 50_000 },
            0,
            1,
            CID,
        )],
        &[0, 1, 2, 4],
    );
    c.commit(b).unwrap();
    let unstake_h = c.height();
    let dave_bal = c.state.acct(&vals[4].address()).balance;
    // val2 goes offline for JAIL_AFTER_MISSED blocks
    // block k's state transition counts who signed block k-1, hence the +1
    for _ in 0..=JAIL_AFTER_MISSED {
        let (b, _) = next(&c, &vals, &[], &[0, 1, 4]);
        c.commit(b).unwrap();
    }
    println!(
        "  val2 offline {} blocks -> {} stake={}",
        JAIL_AFTER_MISSED,
        c.state.validators[&vals[2].address()].status(c.state.rules()),
        c.state.validators[&vals[2].address()].stake
    );
    let (b, d) = next(
        &c,
        &vals,
        &[Tx::build(&vals[2], TxKind::Unjail, 0, 0, CID)],
        &[0, 1, 4],
    );
    println!("  early unjail                         -> {:?}", d[0].1);
    c.commit(b).unwrap();
    while c.height() < unstake_h + UNBOND_BLOCKS {
        let (b, _) = next(&c, &vals, &[], &[0, 1, 4]);
        c.commit(b).unwrap();
    }
    let gained = c.state.acct(&vals[4].address()).balance - dave_bal;
    println!(
        "  dave's 50000 unbonded after {UNBOND_BLOCKS} blocks; balance +{gained} (unbond + rewards)"
    );
    let release = c.state.validators[&vals[2].address()].jail_release;
    while c.height() + 1 < release {
        let (b, _) = next(&c, &vals, &[], &[0, 1, 4]);
        c.commit(b).unwrap();
    }
    let (b, d) = next(
        &c,
        &vals,
        &[Tx::build(&vals[2], TxKind::Unjail, 0, 0, CID)],
        &[0, 1, 4],
    );
    assert!(d.is_empty(), "{d:?}");
    c.commit(b).unwrap();
    println!(
        "  val2 unjails after jail period       -> {}",
        c.state.validators[&vals[2].address()].status(c.state.rules())
    );

    // accounting + resync
    let s = &c.state;
    println!(
        "\nsupply: genesis {} + minted {} - burned {} = {}  (on-chain total {})",
        genesis_supply,
        s.minted,
        s.burned,
        genesis_supply + s.minted - s.burned,
        s.supply()
    );
    assert_eq!(genesis_supply + s.minted - s.burned, s.supply());
    let t = Instant::now();
    c.replay_verify(&g).expect("resync");
    let bytes: usize = c
        .blocks
        .range(0, c.blocks.len())
        .iter()
        .map(|b| crate::codec::to_vec(b).unwrap().len())
        .sum();
    dedupe_test(&g, &vals);
    println!(
        "fresh-node resync: {} blocks re-verified in {:?} ({} KB)",
        c.blocks.len(),
        t.elapsed(),
        bytes / 1024
    );
    anchor_test();
    delegation_test();
    pubkey_test();
    contracts_test();
    println!("ALL CHECKS PASSED");
}

/// Protocol 3: a token contract through real blocks, a failing call that keeps only its fee, and a
/// contract that never stops, stopped by gas.
fn contracts_test() {
    println!("\nsmart contracts (protocol 3, WebAssembly):");
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let (alice, bob) = (Keypair::generate(), Keypair::generate());
    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![(alice.address(), 1_000_000), (bob.address(), 1_000_000)],
    };
    let supply = 400_000 + 2_000_000;
    let mut c = Chain::from_genesis_protocol(&g, 3);
    let gas = 2_000_000;
    let fee = crate::vm::gas_fee(gas);
    let run = |c: &mut Chain, k: &Keypair, kind: TxKind| -> crate::vm::Receipt {
        let tx = Tx::build(k, kind, fee, c.state.acct(&k.address()).nonce, CID);
        let (b, d) = next(c, &vals, std::slice::from_ref(&tx), &[0, 1, 2, 3]);
        assert!(d.is_empty(), "dropped {d:?}");
        c.commit(b).expect("commit");
        invariants(c, supply);
        c.state.v3.receipts[0].clone()
    };
    let token = include_bytes!("../contracts/build/token.wasm");
    let mut init = 1_000_000u64.to_le_bytes().to_vec();
    init.extend_from_slice(b"QTK");
    let addr = crate::vm::contract_address(&alice.address(), 0);
    let r = run(
        &mut c,
        &alice,
        TxKind::Deploy {
            code: token.to_vec(),
            input: init,
            gas,
            admin: None,
        },
    );
    assert!(r.ok);
    println!(
        "  token deployed: {} bytes of WebAssembly at {}, gas {}",
        token.len(),
        short(&addr),
        r.gas_used
    );
    let mut arg = bob.address().to_vec();
    arg.extend(250_000u64.to_le_bytes());
    let call = |input: Vec<u8>| TxKind::Call {
        contract: addr,
        method: "transfer".into(),
        input,
        amount: 0,
        gas,
    };
    let r = run(&mut c, &alice, call(arg));
    assert!(r.ok);
    let bal = |c: &Chain, a: &Keypair| {
        let o = view_call(
            &c.state,
            &addr,
            "balance_of",
            a.address().to_vec(),
            [0; 32],
            0,
        )
        .unwrap();
        u64::from_le_bytes(o.ret.try_into().unwrap())
    };
    println!(
        "  alice -> bob 250,000 QTK: balances {} / {} (gas {})",
        bal(&c, &alice),
        bal(&c, &bob),
        r.gas_used
    );
    assert_eq!((bal(&c, &alice), bal(&c, &bob)), (750_000, 250_000));
    let before = c.state.acct(&bob.address()).balance;
    let mut arg = alice.address().to_vec();
    arg.extend(300_000u64.to_le_bytes());
    let r = run(&mut c, &bob, call(arg));
    assert!(!r.ok && bal(&c, &bob) == 250_000);
    assert_eq!(c.state.acct(&bob.address()).balance, before - fee);
    println!(
        "  bob overspends: {:?}; tokens unchanged, he paid only the {fee}-coin fee",
        r.error
    );
    let spin = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x07\x08\x01\x04spin\0\0\x0a\x09\x01\x07\0\x03\x40\x0c\0\x0b\x0b";
    let r = run(
        &mut c,
        &bob,
        TxKind::Deploy {
            code: spin.to_vec(),
            input: vec![],
            gas,
            admin: None,
        },
    );
    assert!(r.ok);
    let looper = crate::vm::contract_address(&bob.address(), 1);
    let r = run(
        &mut c,
        &bob,
        TxKind::Call {
            contract: looper,
            method: "spin".into(),
            input: vec![],
            amount: 0,
            gas,
        },
    );
    assert_eq!(
        (r.ok, r.error.as_str(), r.gas_used),
        (false, "out of gas", gas)
    );
    println!("  endless loop: stopped at its gas limit ({gas}), every validator agreed");
}

/// Long-range attack: all genesis validators (who later unstaked) secretly sign a different
/// history. A fresh node cannot tell the forks apart, unless it holds a Bitcoin-anchored checkpoint.
fn anchor_test() {
    use crate::anchor::*;
    println!("\nBitcoin anchoring + long-range attack:");
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let (alice, mallory) = (Keypair::generate(), Keypair::generate());
    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![(alice.address(), 1_000_000)],
    };
    let all = [0, 1, 2, 3];
    let build = |tx_to: Address| {
        let mut c = Chain::from_genesis(&g);
        for i in 0..ANCHOR_INTERVAL {
            let txs = if i == 2 {
                vec![Tx::new(&alice, tx_to, 500_000, 1, 0, CID)]
            } else {
                vec![]
            };
            let (b, _) = next(&c, &vals, &txs, &all);
            c.commit(b).unwrap();
        }
        c
    };
    let honest = build(Address::default());
    let forged = build(mallory.address()); // same keys, different history: alice's coins go to mallory
    let (h, hh) = (ANCHOR_INTERVAL, honest.tip().header.hash());
    println!("  two complete, fully-valid histories exist; both pass every signature check");
    println!(
        "  honest block {h} = {}   forged block {h} = {}",
        short(&hh),
        short(&forged.tip().header.hash())
    );
    assert_ne!(hh, forged.tip().header.hash());
    forged
        .replay_verify(&g)
        .expect("forged chain is internally valid");

    // payload round trip, through a real-format Bitcoin transaction
    let p = payload(CID, h, &hh);
    let raw = raw_tx_with_data(&p);
    let found = anchors_in_tx(&raw, CID).unwrap();
    assert_eq!((found[0].height, found[0].hash), (h, hh));
    assert!(
        anchors_in_tx(&raw, CID + 1).is_err(),
        "anchor must not replay across chains"
    );
    println!(
        "  anchor payload ({} B) -> Bitcoin tx -> parsed back: height {h}, hash {}",
        p.len(),
        short(&hh)
    );

    // a new node that trusts the anchored checkpoint
    let mut fresh = Chain::from_genesis(&g);
    fresh.checkpoints.insert(h, hh);
    let mut rejected_at = None;
    for b in &forged.full_blocks()[1..] {
        if let Err(e) = fresh.commit(b.clone()) {
            rejected_at = Some((b.header.height, e));
            break;
        }
    }
    let (rh, e) = rejected_at.expect("forged history must be refused");
    println!(
        "  node WITHOUT checkpoint accepts the forged history; node WITH it -> block {rh} refused: {e:?}"
    );
    assert!(matches!(e, Reject::CheckpointMismatch));
    let mut ok = Chain::from_genesis(&g);
    ok.checkpoints.insert(h, hh);
    for b in &honest.full_blocks()[1..] {
        ok.commit(b.clone()).unwrap();
    }
    println!(
        "  honest history still accepted by the checkpointed node ({} blocks)",
        ok.blocks.len() - 1
    );
}

/// Whose deposits are kept for contract storage, counted entry by entry (needs the storage in memory).
pub(crate) fn deposits(s: &State) -> std::collections::BTreeMap<Address, u64> {
    let (r, mut m) = (s.rules(), std::collections::BTreeMap::new());
    if r.deposit_per_byte > 0 {
        for (k, v) in s.v3.storage.iter().flat_map(|(_, st)| st.iter()) {
            let payer: Address = v[..32].try_into().unwrap();
            // the payer's 32 bytes and 32 more for the entry itself
            *m.entry(payer).or_default() += (k.len() + v.len() + 32) as u64 * r.deposit_per_byte;
        }
    }
    m
}

pub(crate) fn invariants(c: &Chain, g_supply: u64) {
    let s = &c.state;
    assert_eq!(deposits(s).values().sum::<u64>(), s.v5.deposits, "deposits");
    for (a, v) in &s.validators {
        let sum: u64 = s
            .delegations
            .range((*a, [0u8; 32])..=(*a, [255u8; 32]))
            .map(|(_, x)| *x)
            .sum();
        assert_eq!(
            sum,
            v.delegated,
            "delegations of {} must sum to its delegated total",
            short(a)
        );
        assert!(v.delegated <= v.stake);
    }
    assert_eq!(
        g_supply + s.minted - s.burned,
        s.supply(),
        "supply conservation"
    );
    // the incrementally maintained root equals a root computed from scratch (decoding rebuilds
    // every Merkle tree from its map)
    let fresh: State = crate::codec::from_slice(&crate::codec::to_vec(s).unwrap()).unwrap();
    assert_eq!(state_root(&fresh), state_root(s), "incremental state root");
}

fn delegation_test() {
    println!("\ndelegation:");
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let (alice, bob, carol) = (
        Keypair::generate(),
        Keypair::generate(),
        Keypair::generate(),
    );
    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![
            (alice.address(), 1_000_000),
            (bob.address(), 1_000_000),
            (carol.address(), 10_000),
            (vals[0].address(), 1000),
        ],
    };
    let mut c = Chain::from_genesis(&g);
    let g_supply = c.state.supply();
    let all = [0, 1, 2, 3];
    let (v0, v1) = (vals[0].address(), vals[1].address());
    let run = |c: &mut Chain, txs: &[Tx], voters: &[usize]| -> Vec<(Hash, Reject)> {
        let (b, d) = next(c, &vals, txs, voters);
        c.commit(b).unwrap();
        d
    };

    run(
        &mut c,
        &[
            Tx::build(
                &alice,
                TxKind::Delegate {
                    validator: v0,
                    amount: 100_000,
                },
                1,
                0,
                CID,
            ),
            Tx::build(
                &bob,
                TxKind::Delegate {
                    validator: v1,
                    amount: 50_000,
                },
                1,
                0,
                CID,
            ),
        ],
        &all,
    );
    let s = &c.state.validators[&v0];
    println!(
        "  alice delegates 100000 to val0 -> val0 stake {} (own {} + delegated {}), commission {}%",
        s.stake,
        s.stake - s.delegated,
        s.delegated,
        s.commission_bps / 100
    );
    invariants(&c, g_supply);

    // rule checks
    let bad = [
        (
            Tx::build(
                &alice,
                TxKind::Delegate {
                    validator: carol.address(),
                    amount: 5,
                },
                1,
                1,
                CID,
            ),
            "delegate to a non-validator",
        ),
        (
            Tx::build(
                &vals[0],
                TxKind::Delegate {
                    validator: v0,
                    amount: 1,
                },
                1,
                0,
                CID,
            ),
            "validator delegating to itself",
        ),
        (
            Tx::build(
                &alice,
                TxKind::Undelegate {
                    validator: v0,
                    amount: 100_001,
                },
                1,
                1,
                CID,
            ),
            "undelegate more than delegated",
        ),
        (
            Tx::build(
                &carol,
                TxKind::Undelegate {
                    validator: v0,
                    amount: 1,
                },
                1,
                0,
                CID,
            ),
            "undelegate without delegating",
        ),
        (
            Tx::build(&vals[0], TxKind::Unstake { amount: 150_000 }, 1, 0, CID),
            "validator withdraws delegators' coins",
        ),
        (
            Tx::build(&vals[0], TxKind::SetCommission { bps: 6000 }, 1, 0, CID),
            "commission above 50%",
        ),
    ];
    let pool: Vec<Tx> = bad.iter().map(|(t, _)| t.clone()).collect();
    let d = run(&mut c, &pool, &all);
    for (t, label) in &bad {
        let e = d
            .iter()
            .find(|(id, _)| *id == t.id())
            .map(|(_, e)| format!("{e:?}"))
            .expect("must be rejected");
        println!("  REJECTED {label:<38} -> {e}");
    }
    let d = run(
        &mut c,
        &[Tx::build(
            &vals[0],
            TxKind::SetCommission { bps: 2000 },
            1,
            0,
            CID,
        )],
        &all,
    );
    assert!(d.is_empty());
    let vi = &c.state.validators[&v0];
    assert_eq!(vi.commission_bps, 1000);
    assert!(
        vi.pending_commission
            .is_some_and(|(b, at)| b == 2000 && at == c.height() + COMMISSION_DELAY)
    );
    println!(
        "  val0 announces 20% (was 10%): still 10% now, takes effect at block #{} ({COMMISSION_DELAY} blocks notice)",
        c.height() + COMMISSION_DELAY
    );

    // rewards: run until val0 proposes several times
    let (a0, v0b0) = (
        c.state.acct(&alice.address()).balance,
        c.state.acct(&v0).balance,
    );
    let mut v0_blocks = 0;
    for _ in 0..40 {
        let leader = c.proposer_for(c.height() + 1, 0);
        if leader == v0 {
            v0_blocks += 1;
        }
        run(&mut c, &[], &all);
    }
    let (a1, v0b1) = (
        c.state.acct(&alice.address()).balance,
        c.state.acct(&v0).balance,
    );
    println!(
        "  40 blocks, val0 proposed {v0_blocks}: alice earned {} (no server needed), val0 earned {} (own share + 20% commission)",
        a1 - a0,
        v0b1 - v0b0
    );
    assert!(a1 > a0 && v0b1 > v0b0 || v0_blocks == 0);
    assert_eq!(c.state.validators[&v0].commission_bps, 2000);
    assert!(c.state.validators[&v0].pending_commission.is_none());
    println!("  after the notice period the 20% commission is live");
    run(
        &mut c,
        &[Tx::build(
            &vals[0],
            TxKind::SetCommission { bps: 1500 },
            1,
            1,
            CID,
        )],
        &all,
    );
    assert_eq!(c.state.validators[&v0].commission_bps, 1500);
    println!("  val0 lowers it to 15%: applies immediately");
    run(
        &mut c,
        &[Tx::build(
            &vals[0],
            TxKind::SetCommission { bps: 4000 },
            1,
            2,
            CID,
        )],
        &all,
    );
    run(
        &mut c,
        &[Tx::build(
            &vals[0],
            TxKind::SetCommission { bps: 1000 },
            1,
            3,
            CID,
        )],
        &all,
    );
    let vi = &c.state.validators[&v0];
    assert!(vi.commission_bps == 1000 && vi.pending_commission.is_none());
    println!("  announcing 40% then lowering to 10% cancels the pending raise");
    invariants(&c, g_supply);

    // undelegate -> unbonding
    let before = c.state.acct(&alice.address()).balance;
    run(
        &mut c,
        &[Tx::build(
            &alice,
            TxKind::Undelegate {
                validator: v0,
                amount: 40_000,
            },
            1,
            1,
            CID,
        )],
        &all,
    );
    let s = &c.state.validators[&v0];
    println!(
        "  alice undelegates 40000 -> val0 stake {} , coins locked {UNBOND_BLOCKS} blocks",
        s.stake
    );
    let uh = c.height();
    while c.height() < uh + UNBOND_BLOCKS {
        run(&mut c, &[], &all);
    }
    println!(
        "  after unbonding alice balance +{} (40000 back plus rewards, minus fee)",
        c.state.acct(&alice.address()).balance - before
    );
    invariants(&c, g_supply);

    // downtime: val1 offline, its delegator pays 1% too
    let burned0 = c.state.burned;
    for _ in 0..=JAIL_AFTER_MISSED {
        run(&mut c, &[], &[0, 2, 3]);
    }
    let s = &c.state.validators[&v1];
    let bob_d = c.state.delegations[&(v1, bob.address())];
    println!(
        "  val1 offline -> {} ; bob's delegation 50000 -> {bob_d} ; burned {}",
        s.status(c.state.rules()),
        c.state.burned - burned0
    );
    assert_eq!(bob_d, 49_500);
    invariants(&c, g_supply);

    // double-sign: delegators lose everything delegated to the cheater
    let alice_stake_left = c.state.delegations[&(v0, alice.address())];
    let ev = double_sign(&vals[0], c.height() + 1);
    let burned1 = c.state.burned;
    let bob_before = c.state.acct(&bob.address()).balance;
    let total = c.state.validators[&v0].stake;
    run(
        &mut c,
        &[Tx::build(&bob, TxKind::Evidence(Box::new(ev)), 0, 1, CID)],
        &[0, 2, 3],
    );
    let s = &c.state.validators[&v0];
    println!(
        "  val0 double-signs: {} stake {} ; alice's remaining {alice_stake_left} delegation GONE ({} entries left)",
        s.status(c.state.rules()),
        s.stake,
        c.state
            .delegations
            .range((v0, [0u8; 32])..=(v0, [255u8; 32]))
            .count()
    );
    println!(
        "  of {total} slashed: reporter bob +{} (10%), burned +{}",
        (c.state.acct(&bob.address()).balance - bob_before),
        c.state.burned - burned1
    );
    assert_eq!(s.stake, 0);
    assert_eq!(
        c.state
            .delegations
            .range((v0, [0u8; 32])..=(v0, [255u8; 32]))
            .count(),
        0
    );
    let d = run(
        &mut c,
        &[Tx::build(
            &alice,
            TxKind::Delegate {
                validator: v0,
                amount: 10,
            },
            1,
            2,
            CID,
        )],
        &[2, 3],
    );
    println!("  delegating to the slashed validator -> {:?}", d[0].1);
    invariants(&c, g_supply);
    println!("  delegations sum to delegated totals; supply = genesis + minted - burned: holds");
}

fn ser<T: serde::Serialize>(t: &T) -> usize {
    crate::codec::to_vec(t).unwrap().len()
}

/// Where do the bytes go? Builds blocks of 10 transfers (4 validators) and breaks the last one down.
pub fn sizes() {
    println!(
        "== block size breakdown (4 validators, 10 transfers per block, archived form: votes stored once) ==\n"
    );
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let users: Vec<Keypair> = (0..10).map(|_| Keypair::generate()).collect();
    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: users.iter().map(|u| (u.address(), 1_000_000)).collect(),
    };
    let mut c = Chain::from_genesis(&g);
    let to = Address::default();
    let mut first: Option<Block> = None;
    for round in 0..4u64 {
        let txs: Vec<Tx> = users
            .iter()
            .map(|u| {
                let t = Tx::new(u, to, 10, 1, round, CID);
                if round > 0 { t.without_pk() } else { t }
            })
            .collect();
        let (b, d) = next(&c, &vals, &txs, &[0, 1, 2, 3]);
        assert!(d.is_empty());
        c.commit(b).unwrap();
        if round == 0 {
            let mut f = c.tip().clone();
            f.votes.clear(); // archived form: the certificate lives in the next block's last_commit
            first = Some(f);
        }
    }
    let show = |label: &str, b: &Block| {
        let total = ser(b);
        let tx_total: usize = b.txs.iter().map(ser).sum();
        let sigs: usize = b.txs.iter().map(|t| t.sig.len()).sum();
        let pks: usize = b.txs.iter().map(pk_bytes).sum();
        let votes = ser(&b.votes);
        let lc = ser(&b.last_commit);
        let hdr = ser(&b.header);
        println!("{label}: {total} bytes total");
        println!(
            "  header                     {hdr:>7}  {:>5.1}%",
            hdr as f64 * 100.0 / total as f64
        );
        println!(
            "  {} txs                     {tx_total:>7}  {:>5.1}%   ({} B per tx)",
            b.txs.len(),
            tx_total as f64 * 100.0 / total as f64,
            tx_total / b.txs.len().max(1)
        );
        println!("     of which signatures     {sigs:>7}");
        println!("     of which public keys    {pks:>7}");
        println!(
            "  finality votes ({})         {votes:>7}  {:>5.1}%",
            b.votes.len(),
            votes as f64 * 100.0 / total as f64
        );
        println!(
            "  last_commit votes ({})      {lc:>7}  {:>5.1}%",
            b.last_commit.len(),
            lc as f64 * 100.0 / total as f64
        );
        total
    };
    let a = show("block with first-time senders", first.as_ref().unwrap());
    println!();
    let b = show(
        "block with returning senders ",
        &c.blocks.get(c.blocks.len() - 2).unwrap(),
    );
    println!(
        "\nA plain transfer carries ~{} bytes of cryptography; Bitcoin's is ~100.",
        {
            let t = &c.tip().txs[0];
            t.sig.len() + pk_bytes(t)
        }
    );
    let _ = (a, b);
}

fn pk_bytes(t: &Tx) -> usize {
    t.pk.as_ref().map(|p| p.len()).unwrap_or(0)
}

fn pubkey_test() {
    println!("\npublic key revealed once:");
    let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
    let (alice, eve) = (Keypair::generate(), Keypair::generate());
    let g = Genesis {
        chain_id: CID,
        validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
        alloc: vec![(alice.address(), 1_000_000)],
    };
    let mut c = Chain::from_genesis(&g);
    let to = Address::default();
    let first = Tx::new(&alice, to, 10, 1, 0, CID);
    let compact_early = Tx::new(&alice, to, 10, 1, 0, CID).without_pk();
    // eve signs, but claims alice's address and supplies alice's real key
    let mut spoof = Tx::new(&eve, to, 10, 1, 0, CID);
    spoof.body.from = alice.address();
    spoof.pk = Some(alice.pk.clone());
    // alice's address but eve's key
    let mut swap = Tx::new(&eve, to, 10, 1, 0, CID);
    swap.body.from = alice.address();
    let d = next(
        &c,
        &vals,
        &[compact_early.clone(), spoof, swap],
        &[0, 1, 2, 3],
    )
    .1;
    for (label, (_, e)) in [
        "no key on first spend",
        "alice's address, eve's signature",
        "alice's address, eve's key",
    ]
    .iter()
    .zip(&d)
    {
        println!("  REJECTED {label:<36} -> {e:?}");
    }
    assert_eq!(d.len(), 3);
    let (b, d) = next(&c, &vals, std::slice::from_ref(&first), &[0, 1, 2, 3]);
    assert!(d.is_empty());
    let first_len = ser(&b.txs[0]);
    c.commit(b).unwrap();
    assert!(c.state.acct(&alice.address()).pk.as_deref() == Some(&alice.pk[..]));
    let second = Tx::new(&alice, to, 10, 1, 1, CID).without_pk();
    let (b, d) = next(&c, &vals, &[second], &[0, 1, 2, 3]);
    assert!(d.is_empty());
    let second_len = ser(&b.txs[0]);
    c.commit(b).unwrap();
    println!(
        "  first spend {first_len} B (carries key), later spends {second_len} B (chain remembers it): {} B saved each",
        first_len - second_len
    );
    c.replay_verify(&g).expect("resync with compact txs");
}

/// Vote deduplication: the certificate of block N lives in block N+1's last_commit.
fn dedupe_test(g: &Genesis, vals: &[Keypair]) {
    println!("\nvote deduplication (certificate stored once):");
    let mut c = Chain::from_genesis(g);
    for _ in 0..6 {
        let (b, _) = next(&c, vals, &[], &[0, 1, 2, 3]);
        c.commit(b).unwrap();
    }
    let stripped = c
        .blocks
        .range(1, c.blocks.len() - 1)
        .iter()
        .all(|b| b.votes.is_empty());
    assert!(stripped && !c.tip().votes.is_empty());
    println!("  old blocks keep no votes of their own; tip keeps its votes   -> ok");
    let stored: usize = c
        .blocks
        .range(0, c.blocks.len())
        .iter()
        .map(|b| crate::codec::to_vec(b).unwrap().len())
        .sum();
    let full: usize = c
        .full_blocks()
        .iter()
        .map(|b| crate::codec::to_vec(b).unwrap().len())
        .sum();
    println!(
        "  6 empty blocks: {} B stored vs {} B with duplicated votes ({:.0}% smaller)",
        stored,
        full,
        100.0 - stored as f64 * 100.0 / full as f64
    );
    c.replay_verify(g).expect("replay from stripped storage");
    println!("  full replay from stripped blocks                              -> ok");

    // a proposer must carry a real quorum certificate for the tip
    let leader = c.proposer_for(c.height() + 1, 0);
    let few: Vec<Vote> = c.tip().votes.iter().take(2).cloned().collect(); // 2/4 stake
    let (b, _) = c.propose(leader, 0, &[], few, 99);
    check("last_commit below 2/3", c.validate_proposal(&b));
    let (b, _) = c.propose(leader, 0, &[], vec![], 99);
    check("empty last_commit", c.validate_proposal(&b));

    // sync: a stripped batch can be completed from the following block
    let mut fresh = Chain::from_genesis(g);
    let mut batch: Vec<Block> = c.blocks.range(1, c.blocks.len());
    for i in 0..batch.len() - 1 {
        if batch[i].votes.is_empty() {
            batch[i].votes = batch[i + 1].last_commit.clone();
        }
    }
    for b in batch {
        fresh.commit(b).unwrap();
    }
    assert_eq!(fresh.tip().header.hash(), c.tip().header.hash());
    println!(
        "  fresh node synced {} blocks from stripped batch               -> ok",
        fresh.height()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p;
    use std::net::{TcpListener, TcpStream};

    fn setup() -> (Chain, Vec<Keypair>, Keypair) {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let alice = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![(alice.address(), 1_000_000)],
        };
        (Chain::from_genesis(&g), vals, alice)
    }

    fn chain_with(stakes: &[u64]) -> (Chain, Vec<Keypair>) {
        let vals: Vec<Keypair> = stakes.iter().map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals
                .iter()
                .zip(stakes)
                .map(|(v, s)| (v.pk.clone(), *s))
                .collect(),
            alloc: vec![(Keypair::generate().address(), 1_000)],
        };
        (Chain::from_genesis(&g), vals)
    }

    /// More eligible validators than MAX_ACTIVE_VALIDATORS: only the ones with the most stake are
    /// active (ties: lower address). An inactive validator's precommit does not count toward
    /// finality (it makes the certificate invalid), and it is not punished for not signing.
    #[test]
    fn active_set_is_capped_by_stake() {
        let n = MAX_ACTIVE_VALIDATORS + 3;
        // stakes: the last three are the smallest; two of the top ones tie
        let stakes: Vec<u64> = (0..n)
            .map(|i| {
                if i >= MAX_ACTIVE_VALIDATORS {
                    20_000 + i as u64
                } else {
                    200_000 - (i as u64 % 50)
                }
            })
            .collect();
        let (mut c, vals) = chain_with(&stakes);
        let act = c.state.active_set();
        assert_eq!(act.len(), MAX_ACTIVE_VALIDATORS);
        let low: Vec<Address> = vals[MAX_ACTIVE_VALIDATORS..]
            .iter()
            .map(|k| k.address())
            .collect();
        for a in &low {
            assert!(!c.state.is_active(a), "a lowest-stake validator is active");
        }
        assert!(
            act.windows(2).all(|w| w[0].0 < w[1].0),
            "active set must be in address order"
        );
        // total power counts only the active set
        let top: u64 = stakes[..MAX_ACTIVE_VALIDATORS].iter().sum();
        assert_eq!(c.state.total_power(), top);
        // a certificate signed by every active validator commits; adding an inactive one's vote is refused
        let idx: Vec<usize> = (0..MAX_ACTIVE_VALIDATORS).collect();
        let (b, _) = next(&c, &vals, &[], &idx);
        let mut with_inactive = b.clone();
        with_inactive
            .votes
            .push(precommit(&vals[n - 1], 1, 0, b.header.hash()));
        assert!(matches!(c.validate(&with_inactive), Err(Reject::BadVote)));
        c.commit(b).unwrap();
        // inactive validators never sign, but are never jailed for it
        for _ in 0..(JAIL_AFTER_MISSED + 2) {
            let (b, _) = next(&c, &vals, &[], &idx);
            c.commit(b).unwrap();
        }
        for a in &low {
            assert!(
                !c.state.validators[a].jailed,
                "inactive validator jailed for downtime"
            );
        }
    }

    fn chain_v(stakes: &[u64], protocol: u32, rich: &Keypair) -> (Chain, Vec<Keypair>) {
        let vals: Vec<Keypair> = stakes.iter().map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals
                .iter()
                .zip(stakes)
                .map(|(v, s)| (v.pk.clone(), *s))
                .collect(),
            alloc: vec![(rich.address(), 1_000_000)],
        };
        (Chain::from_genesis_protocol(&g, protocol), vals)
    }

    /// Protocol 2 pays delegators through a reward index (no per-block loop over delegators). Each
    /// block v0 proposes owes alice her share of the delegators' pool, minus commission: with
    /// 50,000 of v0's 150,000 delegated, 1,000 * 1/3 = 333, minus 10% = 300. Under both protocols
    /// alice receives 300 per such block (protocol 2: when she claims, up to rounding), and the
    /// supply identity holds throughout.
    #[test]
    fn protocol2_reward_index_matches_protocol1_payouts() {
        let alice = Keypair::generate();
        for protocol in [1, 2] {
            let (mut c, vals) = chain_v(&[100_000; 4], protocol, &alice);
            let g_supply = c.state.supply();
            let v0 = vals[0].address();
            let all: Vec<usize> = (0..4).collect();
            let d = Tx::build(
                &alice,
                TxKind::Delegate {
                    validator: v0,
                    amount: 50_000,
                },
                1,
                0,
                CID,
            );
            let (b, dropped) = next(&c, &vals, &[d], &all);
            assert!(dropped.is_empty(), "{dropped:?}");
            c.commit(b).unwrap();
            let before = c.state.acct(&alice.address()).balance;
            let mut by_v0 = 0u64;
            for _ in 0..40 {
                let (b, _) = next(&c, &vals, &[], &all);
                by_v0 += (b.header.proposer == v0) as u64;
                c.commit(b).unwrap();
                assert_eq!(
                    c.state.supply() as u128 + c.state.burned as u128,
                    g_supply as u128 + c.state.minted as u128
                );
            }
            let got = if protocol == 2 {
                assert_eq!(
                    c.state.acct(&alice.address()).balance,
                    before,
                    "nothing paid until claimed"
                );
                let claim = Tx::build(&alice, TxKind::ClaimRewards { validator: v0 }, 1, 1, CID);
                let (b, dropped) = next(&c, &vals, &[claim], &all);
                assert!(dropped.is_empty(), "{dropped:?}");
                by_v0 += (b.header.proposer == v0) as u64; // its reward is indexed before the claim runs
                c.commit(b).unwrap();
                assert_eq!(c.state.pending_reward(&v0, &alice.address()), 0);
                c.state.acct(&alice.address()).balance + 1 - before // + the claim's fee
            } else {
                c.state.acct(&alice.address()).balance - before
            };
            assert!(by_v0 > 0);
            let want = 300 * by_v0;
            assert!(
                got <= want && got + 2 >= want,
                "protocol {protocol}: alice got {got}, expected {want} for {by_v0} blocks"
            );
        }
    }

    /// Under protocol 1 ten missed blocks in a row jail a validator; under protocol 2 the same ten
    /// do not (a few proposers leaving its signature out cannot jail it), but missing more than half
    /// of the last 100 does.
    #[test]
    fn protocol2_downtime_window() {
        let rich = Keypair::generate();
        for protocol in [1, 2] {
            let (mut c, vals) = chain_v(&[100_000; 4], protocol, &rich);
            let lazy = vals[3].address();
            let without: Vec<usize> = vec![0, 1, 2];
            let mut jailed_at = None;
            for i in 0..80u32 {
                let (b, _) = next(&c, &vals, &[], &without);
                c.commit(b).unwrap();
                if jailed_at.is_none() && c.state.validators[&lazy].jailed {
                    jailed_at = Some(i);
                }
            }
            match protocol {
                1 => assert!(
                    jailed_at.is_some_and(|i| i <= JAIL_AFTER_MISSED + 2),
                    "{jailed_at:?}"
                ),
                _ => assert!(
                    jailed_at.is_some_and(|i| i > JAIL_AFTER_MISSED + 30),
                    "protocol 2 jailed at {jailed_at:?}"
                ),
            }
        }
        // protocol 2: an honest validator whose signature is left out of 10 blocks in a row is not jailed
        let (mut c, vals) = chain_v(&[100_000; 4], 2, &rich);
        let all: Vec<usize> = (0..4).collect();
        for i in 0..60 {
            let voters: Vec<usize> = if (20..32).contains(&i) {
                vec![0, 1, 2]
            } else {
                all.clone()
            };
            let (b, _) = next(&c, &vals, &[], &voters);
            c.commit(b).unwrap();
        }
        assert!(!c.state.validators[&vals[3].address()].jailed);
    }

    #[test]
    fn claim_rewards_needs_protocol2_and_genesis_records_protocol() {
        let alice = Keypair::generate();
        let (c, vals) = chain_v(&[100_000; 3], 1, &alice);
        let mut s = c.state.clone();
        let v0 = vals[0].address();
        let claim = Tx::build(&alice, TxKind::ClaimRewards { validator: v0 }, 1, 0, CID);
        assert!(matches!(
            apply_tx(&mut s, &claim, CID, &v0, 1),
            Err(Reject::NotSupported)
        ));
        let g = Genesis {
            chain_id: 5,
            validators: vec![(vec![1, 2], 7)],
            alloc: vec![([3; 32], 9)],
        };
        for p in [1, 2] {
            let (back, proto) = genesis_from_bytes(&genesis_to_bytes(&g, p)).unwrap();
            assert_eq!((back.chain_id, proto), (5, p));
        }
        assert_eq!(
            genesis_to_bytes(&g, 1),
            crate::codec::to_vec(&g).unwrap(),
            "protocol 1 = old format"
        );
        assert!(
            genesis_from_bytes(&genesis_to_bytes(&g, 9)).is_none(),
            "unknown protocol refused"
        );
        // protocol 1 state roots ignore the protocol-2 fields entirely
        let mut s1 = Chain::from_genesis(&g).state;
        let r = state_root(&s1);
        s1.v2.reward_pool = 0;
        assert_eq!(state_root(&s1), r);
    }

    /// Delegations below MIN_DELEGATION are refused (each one adds a payout to every block the
    /// validator proposes); exactly MIN_DELEGATION is accepted.
    #[test]
    fn delegation_minimum() {
        let (c, vals) = chain_with(&[100_000, 100_000, 100_000]);
        let mut s = c.state.clone();
        let user = Keypair::generate();
        s.accounts.insert(
            user.address(),
            Account {
                balance: 10_000,
                nonce: 0,
                pk: None,
            },
        );
        let v0 = vals[0].address();
        let small = Tx::build(
            &user,
            TxKind::Delegate {
                validator: v0,
                amount: MIN_DELEGATION - 1,
            },
            1,
            0,
            CID,
        );
        assert!(matches!(
            apply_tx(&mut s, &small, CID, &v0, 1),
            Err(Reject::DelegationTooSmall)
        ));
        let ok = Tx::build(
            &user,
            TxKind::Delegate {
                validator: v0,
                amount: MIN_DELEGATION,
            },
            1,
            0,
            CID,
        );
        apply_tx(&mut s, &ok, CID, &v0, 1).unwrap();
        assert_eq!(s.delegations[&(v0, user.address())], MIN_DELEGATION);
    }

    #[test]
    fn active_cap_ties_go_to_the_lower_address() {
        let vi = |stake| ValInfo {
            pk: vec![],
            stake,
            delegated: 0,
            commission_bps: 0,
            pending_commission: None,
            missed: 0,
            jailed: false,
            jail_release: 0,
            tombstoned: false,
        };
        // MAX_ACTIVE_VALIDATORS - 1 big ones, then two equal ones competing for the last seat
        let mut m = std::collections::BTreeMap::new();
        for i in 0..MAX_ACTIVE_VALIDATORS - 1 {
            let mut a = [0u8; 32];
            a[0] = 10;
            a[1] = i as u8;
            m.insert(a, vi(500_000));
        }
        m.insert([200; 32], vi(20_000));
        m.insert([100; 32], vi(20_000));
        m.insert([50; 32], vi(5_000)); // below MIN_STAKE: never eligible
        let act = select_active(m.iter(), crate::rules::rules(3));
        assert_eq!(act.len(), MAX_ACTIVE_VALIDATORS);
        assert!(
            act.iter().any(|(a, _)| *a == [100; 32]),
            "lower address wins the tie"
        );
        assert!(!act.iter().any(|(a, _)| *a == [200; 32]));
        assert!(!act.iter().any(|(a, _)| *a == [50; 32]));
    }

    /// Finality needs precommits from validators holding STRICTLY more than 2/3 of the bonded
    /// stake. Exactly 2/3 is not enough, and the head count of validators does not matter: three
    /// of four validators are refused when they hold only 3/7 of the stake, two of four are
    /// accepted when they hold 5/7. Once a block is final, no other block can be committed at
    /// that height.
    #[test]
    fn finality_needs_more_than_two_thirds_of_stake() {
        let cases: &[(&[u64], &[usize], bool, &str)] = &[
            (
                &[100_000, 100_000, 100_000],
                &[0, 1],
                false,
                "exactly 2/3 of stake",
            ),
            (
                &[100_000, 100_000, 100_000],
                &[0, 1, 2],
                true,
                "3/3 of stake",
            ),
            (&[100_000; 4], &[0, 1], false, "1/2 of stake"),
            (&[100_000; 4], &[0, 1, 2], true, "3/4 of stake"),
            (
                &[400_000, 100_000, 100_000, 100_000],
                &[1, 2, 3],
                false,
                "3 of 4 validators but 3/7 of stake",
            ),
            (
                &[400_000, 100_000, 100_000, 100_000],
                &[0, 1],
                true,
                "2 of 4 validators but 5/7 of stake",
            ),
            (
                &[400_000, 100_000, 100_000, 100_000],
                &[0],
                false,
                "largest validator alone, 4/7",
            ),
        ];
        for (stakes, voters, final_ok, what) in cases {
            let (mut c, vals) = chain_with(stakes);
            let (b, _) = next(&c, &vals, &[], voters);
            let r = c.commit(b);
            assert_eq!(r.is_ok(), *final_ok, "{what}: {r:?}");
            if !final_ok {
                assert!(matches!(r, Err(Reject::NoQuorum { .. })), "{what}: {r:?}");
                assert_eq!(c.height(), 0, "{what}: nothing may be finalized");
            }
            println!(
                "  {what:<40} -> {}",
                if *final_ok { "FINAL" } else { "refused" }
            );
        }
        // after finality, a conflicting block for the same height is refused
        let (mut c, vals) = chain_with(&[100_000; 4]);
        let (b, _) = next(&c, &vals, &[], &[0, 1, 2]);
        let mut other = b.clone();
        other.header.time += 1; // a different block at height 1
        c.commit(b).unwrap();
        assert!(c.commit(other).is_err());
    }

    fn signed_proposal(k: &Keypair, h: u64, r: u32, pol: Option<u32>, hash: Hash) -> Vec<u8> {
        k.sign(&proposal_bytes(CID, h, r, pol, hash), CTX_PROPOSAL)
    }

    /// A leader that signs two different proposals for one height/round is slashed in full
    /// (own stake + delegations + unbonding), tombstoned, and the reporter is paid; malformed,
    /// mis-signed, identical, stale and repeated evidence is refused.
    #[test]
    fn leader_equivocation_is_slashable() {
        let (mut c, vals, alice) = setup();
        let off = &vals[1];
        let h = 1u64;
        let ev = |pol_b: Option<u32>, hash_b: Hash, signer: &Keypair, ctx_ok: bool| {
            let sig_b = if ctx_ok {
                signed_proposal(signer, h, 0, pol_b, hash_b)
            } else {
                signer.sign(&proposal_bytes(CID, h, 0, pol_b, hash_b), CTX_VOTE)
            };
            ProposalEvidence {
                offender: off.address(),
                height: h,
                round: 0,
                pol_a: None,
                hash_a: [0xAA; 32],
                sig_a: signed_proposal(off, h, 0, None, [0xAA; 32]),
                pol_b,
                hash_b,
                sig_b,
            }
        };
        let tx = |e: ProposalEvidence, nonce: u64| {
            Tx::build(&alice, TxKind::ProposalEvidence(Box::new(e)), 1, nonce, CID)
        };
        // refused: identical proposal, wrong signing context, someone else's signature
        let bad = [
            (ev(None, [0xAA; 32], off, true), "same proposal"),
            (ev(None, [0xBB; 32], off, false), "signature invalid"),
            (ev(None, [0xBB; 32], &vals[2], true), "signature invalid"),
        ];
        for (e, why) in bad {
            let mut s = c.state.clone();
            let r = apply_tx(&mut s, &tx(e, 0), CID, &vals[0].address(), h);
            assert!(
                matches!(r, Err(Reject::BadEvidence(w)) if w == why),
                "expected {why}, got {r:?}"
            );
        }
        // accepted: same block hash but a different proof-of-lock round is still two proposals
        let burned0 = c.state.burned;
        let bal0 = c.state.acct(&alice.address()).balance;
        let stake0 = c.state.validators[&off.address()].stake;
        let (b, d) = next(
            &c,
            &vals,
            &[tx(ev(Some(0), [0xAA; 32], off, true), 0)],
            &[0, 1, 2, 3],
        );
        assert!(d.is_empty(), "{d:?}");
        c.commit(b).unwrap();
        let v = &c.state.validators[&off.address()];
        assert!(v.tombstoned && v.stake == 0);
        let reward = stake0 * REPORTER_REWARD_PCT / 100;
        assert_eq!(c.state.burned - burned0, stake0 - reward);
        assert_eq!(c.state.acct(&alice.address()).balance, bal0 - 1 + reward);
        // repeated evidence for an already-slashed validator is refused
        let mut s = c.state.clone();
        let r = apply_tx(
            &mut s,
            &tx(ev(None, [0xCC; 32], off, true), 1),
            CID,
            &vals[0].address(),
            2,
        );
        assert!(
            matches!(r, Err(Reject::BadEvidence("already slashed"))),
            "{r:?}"
        );
        // evidence older than the unbonding window is refused
        let mut s = c.state.clone();
        let mut e = ev(None, [0xDD; 32], &vals[2], true);
        e.offender = vals[2].address();
        e.sig_a = signed_proposal(&vals[2], h, 0, None, [0xAA; 32]);
        let r = apply_tx(
            &mut s,
            &tx(e, 1),
            CID,
            &vals[0].address(),
            h + UNBOND_BLOCKS + 1,
        );
        assert!(
            matches!(r, Err(Reject::BadEvidence("outside evidence window"))),
            "{r:?}"
        );
    }

    /// Consensus rules added with the load tests: a block may not carry more than MAX_BLOCK_TXS
    /// transactions, and its time may not go backwards.
    #[test]
    fn block_size_cap_and_monotonic_time() {
        let (mut c, vals, alice) = setup();
        let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
        let mut big = b.clone();
        let t = Tx::new(&alice, vals[0].address(), 1, 1, 0, CID);
        big.txs = vec![t; MAX_BLOCK_TXS + 1];
        assert!(matches!(c.validate_proposal(&big), Err(Reject::TooManyTxs)));
        c.commit(b).unwrap();
        let (mut b2, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
        assert!(c.validate_proposal(&b2).is_ok());
        b2.header.time = c.tip().header.time - 1;
        assert!(matches!(c.validate_proposal(&b2), Err(Reject::BadTime)));
        b2.header.time = c.tip().header.time; // equal is allowed
        assert!(!matches!(c.validate_proposal(&b2), Err(Reject::BadTime)));
        // a leader whose clock is behind the block before proposes a valid block all the same
        let leader = c.proposer_for(2, 0);
        let (b3, _) = c.propose(leader, 0, &[], c.tip().votes.clone(), 0);
        assert_eq!(b3.header.time, c.tip().header.time);
        assert!(c.validate_proposal(&b3).is_ok());
    }

    /// The state root commits to an account's key only through its address, which is safe only
    /// if every stored key hashes to that address. Check the invariant after the full scenario
    /// suite's kind of activity, and that every committed field changes the root.
    #[test]
    fn state_root_commits_to_every_field() {
        let (mut c, vals, alice) = setup();
        let bob = Keypair::generate();
        let txs = vec![
            Tx::new(&alice, bob.address(), 500, 1, 0, CID),
            Tx::build(&alice, TxKind::Stake { amount: 20_000 }, 1, 1, CID),
        ];
        let (b, d) = next(&c, &vals, &txs, &[0, 1, 2, 3]);
        assert!(d.is_empty());
        c.commit(b).unwrap();
        for (a, acct) in &c.state.accounts {
            if let Some(pk) = &acct.pk {
                assert_eq!(address_of(pk), *a, "stored key must hash to its address");
            }
        }
        let base = state_root(&c.state);
        assert_eq!(base, state_root(&c.state.clone()));
        let a = alice.address();
        let mut s = c.state.clone();
        s.accounts.get_mut(&a).unwrap().balance += 1;
        assert_ne!(state_root(&s), base);
        let mut s = c.state.clone();
        s.accounts.get_mut(&a).unwrap().nonce += 1;
        assert_ne!(state_root(&s), base);
        let mut s = c.state.clone();
        s.accounts.get_mut(&a).unwrap().pk = None;
        assert_ne!(state_root(&s), base);
        let mut s = c.state.clone();
        s.accounts.remove(&bob.address());
        assert_ne!(state_root(&s), base);
        let mut s = c.state.clone();
        s.validators.get_mut(&vals[0].address()).unwrap().missed += 1;
        assert_ne!(state_root(&s), base);
        let mut s = c.state.clone();
        s.minted += 1;
        assert_ne!(state_root(&s), base);
    }

    /// commit_validated (reuse of the state computed by validate_proposal) must end in exactly the
    /// same chain state as a full commit, and must still refuse a body or certificate that does not
    /// match the header.
    #[test]
    fn commit_validated_matches_full_commit() {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let alice = Keypair::generate();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![(alice.address(), 1_000_000)],
        };
        let mut c1 = Chain::from_genesis(&g);
        let mut c2 = Chain::from_genesis(&g);
        let bob = Keypair::generate();
        for round in 0..3u64 {
            let txs: Vec<Tx> = (0..5)
                .map(|i| Tx::new(&alice, bob.address(), 10 + i, 1, round * 5 + i, CID))
                .collect();
            let (b, d) = next(&c1, &vals, &txs, &[0, 1, 2, 3]);
            assert!(d.is_empty());
            // tampered body: one tx dropped, header unchanged
            let post = c2.validate_proposal(&b).unwrap();
            let mut bad = b.clone();
            bad.txs.pop();
            assert!(matches!(
                c2.commit_validated(bad, post.clone()),
                Err(Reject::BadTxRoot)
            ));
            // missing certificate
            let mut novotes = b.clone();
            novotes.votes.clear();
            assert!(c2.commit_validated(novotes, post.clone()).is_err());
            assert_eq!(
                c2.height(),
                c1.height(),
                "a refused commit must not change the chain"
            );
            c1.commit(b.clone()).unwrap();
            c2.commit_validated(b, post).unwrap();
            assert_eq!(state_root(&c1.state), state_root(&c2.state));
            assert_eq!(c1.tip().header.hash(), c2.tip().header.hash());
        }
        // a post-state from another tip is refused by height/parent checks
        let (b, _) = next(&c1, &vals, &[], &[0, 1, 2, 3]);
        let post = c1.validate_proposal(&b).unwrap();
        c1.commit(b.clone()).unwrap();
        assert!(c1.commit_validated(b, post).is_err());
    }

    /// A block's signatures are checked on several processors first (`good_signatures`). Whatever is wrong with
    /// a block, the answer must be the one of checking its transactions one after the other.
    #[test]
    fn checking_signatures_in_parallel_changes_no_answer() {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let who: Vec<Keypair> = (0..12).map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: who.iter().map(|k| (k.address(), 1_000)).collect(),
        };
        let mut c = Chain::from_genesis(&g);
        let to = Keypair::generate().address();
        // the chain knows the keys of the first six
        let txs: Vec<Tx> = who[..6]
            .iter()
            .map(|k| Tx::new(k, to, 1, 1, 0, CID))
            .collect();
        let (b, _) = next(&c, &vals, &txs, &[0, 1, 2, 3]);
        c.commit(b).unwrap();
        // known senders send no key; the others only with their first transaction of the block
        let mut txs = vec![];
        for n in 0..3 {
            for (i, k) in who.iter().enumerate() {
                let t = Tx::new(k, to, 1, 1, n + (i < 6) as u64, CID);
                txs.push(if i >= 6 && n == 0 { t } else { t.without_pk() });
            }
        }
        let (block, dropped) = next(&c, &vals, &txs, &[0, 1, 2, 3]);
        assert!(dropped.is_empty() && block.txs.len() == 36);
        let one_by_one = |b: &Block| {
            let (mut s, h) = (c.state.clone(), &b.header);
            begin_block(
                &mut s,
                h.height,
                &b.last_commit,
                &c.prev_active,
                &h.proposer,
                h.time,
            )?;
            for t in &b.txs {
                apply_tx(&mut s, t, CID, &h.proposer, h.height)?;
            }
            match state_root(&s) == h.state_root {
                true => Ok(()),
                false => Err(Reject::BadStateRoot),
            }
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut same = |b: &mut Block| {
            b.header.tx_root = tx_root(&b.txs);
            let good = good_signatures(&c.state, &b.txs);
            for (t, good) in b.txs.iter().zip(&good) {
                assert!(!good || t.sig_ok_with(c.state.acct(&t.body.from).pk.as_deref()));
            }
            let r = c.validate_proposal(b).map(|_| ());
            let want = one_by_one(b);
            assert_eq!(format!("{r:?}"), format!("{want:?}"));
            seen.insert(format!("{r:?}").split(' ').next().unwrap().to_string());
            good.iter().filter(|g| **g).count()
        };
        let good = same(&mut block.clone());
        if std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            // all but the later ones of senders whose key the block itself brings
            assert_eq!(good, 24);
        }
        for i in 0..36 {
            for how in 0..7 {
                let mut b = block.clone();
                let t = &mut b.txs[i];
                match how {
                    0 => t.sig[i * 7] ^= 1,
                    1 => t.body.fee += 1,
                    2 => t.pk = Some(who[(i + 1) % 12].pk.clone()),
                    3 => t.pk = None,
                    4 => t.sig.truncate(100),
                    5 => b.txs.swap(i, 35 - i),
                    _ => {
                        // two faults: the first one in the block decides
                        t.sig[5] ^= 1;
                        b.txs[(i * 5 + 3) % 36].body.nonce += 1;
                    }
                }
                same(&mut b);
            }
        }
        let mut b = block.clone();
        b.header.state_root[0] ^= 1;
        same(&mut b);
        // every way to be refused that these faults can lead to was compared
        let seen: Vec<_> = seen.iter().map(String::as_str).collect();
        let want = [
            "Err(BadNonce",
            "Err(BadSignature)",
            "Err(BadStateRoot)",
            "Err(UnknownPubkey)",
            "Ok(())",
        ];
        assert_eq!(seen, want);
    }

    /// The whole offline scenario suite (tx/block attacks, staking, slashing, delegation,
    /// commission notice, vote dedupe, anchoring, supply accounting). It panics on any failure.
    #[test]
    fn selftest_scenarios() {
        selftest();
    }

    #[test]
    fn block_reward_matches_documented_value() {
        // README/WHITEPAPER state 1000 per block; this pins the constant to the docs.
        assert_eq!(BLOCK_REWARD, 1000);
        let (mut c, vals, _) = setup();
        let s0 = c.state.supply();
        let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
        c.commit(b).unwrap();
        assert_eq!(c.state.supply(), s0 + BLOCK_REWARD);
        assert_eq!(c.state.minted, BLOCK_REWARD);
    }

    #[test]
    fn replayed_transaction_is_rejected() {
        let (mut c, vals, alice) = setup();
        let tx = Tx::new(&alice, [9; 32], 1_000, 1, 0, CID);
        let (b, d) = next(&c, &vals, std::slice::from_ref(&tx), &[0, 1, 2, 3]);
        assert!(d.is_empty());
        c.commit(b).unwrap();
        // same signed tx again: nonce already used
        let (b, d) = next(&c, &vals, std::slice::from_ref(&tx), &[0, 1, 2, 3]);
        assert_eq!(d.len(), 1);
        assert!(matches!(d[0].1, Reject::BadNonce { .. }), "{:?}", d[0].1);
        assert!(b.txs.is_empty());
    }

    #[test]
    fn transaction_for_another_chain_is_rejected() {
        let (c, vals, alice) = setup();
        let tx = Tx::new(&alice, [9; 32], 1_000, 1, 0, CID + 1);
        let (_, d) = next(&c, &vals, &[tx], &[0, 1, 2, 3]);
        assert!(matches!(d[0].1, Reject::WrongChain), "{:?}", d[0].1);
    }

    #[test]
    fn invalid_and_foreign_signatures_are_rejected() {
        let (c, vals, alice) = setup();
        let eve = Keypair::generate();
        // alice's tx body, eve's signature
        let mut tx = Tx::new(&alice, [9; 32], 1_000, 1, 0, CID);
        tx.sig = eve.sign(&crate::codec::to_vec(&tx.body).unwrap(), CTX_TX);
        assert!(!tx.sig_ok_with(None));
        // flipped bit in a valid signature
        let mut tx = Tx::new(&alice, [9; 32], 1_000, 1, 0, CID);
        tx.sig[5] ^= 1;
        assert!(!tx.sig_ok_with(None));
        // truncated / empty signature and key must not panic
        assert!(!verify(&alice.pk, b"m", &[], CTX_TX));
        assert!(!verify(&[], b"m", &alice.sign(b"m", CTX_TX), CTX_TX));
        let _ = c;
        let _ = vals;
    }

    #[test]
    fn signatures_are_domain_separated() {
        let k = Keypair::generate();
        let m = b"same bytes";
        let s = k.sign(m, CTX_TX);
        assert!(verify(&k.pk, m, &s, CTX_TX));
        assert!(
            !verify(&k.pk, m, &s, CTX_VOTE),
            "tx signature valid as vote"
        );
        assert!(!verify(&k.pk, m, &s, CTX_PROPOSAL));
        assert!(!verify(&k.pk, m, &s, CTX_P2P_INIT));
        assert!(!verify(&k.pk, m, &s, CTX_P2P_RESP));
        let r = k.sign(m, CTX_P2P_RESP);
        assert!(!verify(&k.pk, m, &r, CTX_P2P_INIT), "role separation");
    }

    #[test]
    fn keys_from_seed_are_deterministic_and_distinct() {
        let a = Keypair::from_seed(&[1; 32]);
        let b = Keypair::from_seed(&[1; 32]);
        let c = Keypair::from_seed(&[2; 32]);
        assert_eq!(a.pk, b.pk);
        assert_ne!(a.pk, c.pk);
        assert_eq!(a.pk.len(), 1952);
        assert_eq!(a.sign(b"x", CTX_TX).len(), 3309);
        assert_eq!(a.address(), address_of(&a.pk));
    }

    #[test]
    fn vote_signatures_cannot_be_replayed_elsewhere() {
        let k = Keypair::generate();
        let h = [5u8; 32];
        let sv = SignedVote::sign(&k, CID, VoteKind::Precommit, 10, 0, Some(h));
        assert!(sv.verify_with(&k.pk, CID));
        assert!(!sv.verify_with(&k.pk, CID + 1), "other chain");
        for tamper in 0..4 {
            let mut x = sv.clone();
            match tamper {
                0 => x.height += 1,
                1 => x.round += 1,
                2 => x.kind = VoteKind::Prevote,
                _ => x.hash = Some([6; 32]),
            }
            assert!(!x.verify_with(&k.pk, CID), "tamper {tamper} accepted");
        }
        let mut nil = sv.clone();
        nil.hash = None;
        assert!(!nil.verify_with(&k.pk, CID));
    }

    #[test]
    fn certificate_must_be_one_round_and_over_two_thirds() {
        let (mut c, vals, _) = setup();
        let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
        let hh = b.header.hash();
        // mixed rounds in one certificate
        let mut mixed = b.clone();
        mixed.votes = vec![
            precommit(&vals[0], 1, 0, hh),
            precommit(&vals[1], 1, 1, hh),
            precommit(&vals[2], 1, 0, hh),
            precommit(&vals[3], 1, 0, hh),
        ];
        assert!(matches!(c.validate(&mixed), Err(Reject::BadVote)));
        // precommit signed for round 0 but labelled round 1
        let mut relabel = b.clone();
        relabel.votes = (0..4)
            .map(|i| {
                let mut v = precommit(&vals[i], 1, 0, hh);
                v.round = 1;
                v
            })
            .collect();
        assert!(matches!(c.validate(&relabel), Err(Reject::BadVote)));
        // prevotes are not precommits
        let mut pre = b.clone();
        pre.votes = (0..4)
            .map(|i| SignedVote::sign(&vals[i], CID, VoteKind::Prevote, 1, 0, Some(hh)).as_vote())
            .collect();
        assert!(matches!(c.validate(&pre), Err(Reject::BadVote)));
        // exactly 2/3 (2 of 3 equal validators is not enough; here 2 of 4 is half)
        let mut half = b.clone();
        half.votes = vec![precommit(&vals[0], 1, 0, hh), precommit(&vals[1], 1, 0, hh)];
        assert!(matches!(c.validate(&half), Err(Reject::NoQuorum { .. })));
        // a certificate for round 3 (after failed rounds) is valid
        let mut r3 = b.clone();
        r3.votes = (0..3).map(|i| precommit(&vals[i], 1, 3, hh)).collect();
        c.commit(r3).unwrap();
    }

    #[test]
    fn evidence_rules() {
        let (mut c, vals, alice) = setup();
        let good = double_sign(&vals[3], 1);
        let run = |c: &mut Chain, e: Evidence| {
            let tx = Tx::build(&alice, TxKind::Evidence(Box::new(e)), 0, 0, CID);
            next(c, &vals, &[tx], &[0, 1, 2, 3]).1
        };
        // same value twice is not equivocation
        let mut same = good.clone();
        same.hash_b = same.hash_a;
        same.sig_b = same.sig_a.clone();
        assert!(matches!(run(&mut c, same)[0].1, Reject::BadEvidence(_)));
        // signature over a different round than claimed
        let mut wrong_round = good.clone();
        wrong_round.round = 1;
        assert!(matches!(
            run(&mut c, wrong_round)[0].1,
            Reject::BadEvidence(_)
        ));
        // signature of another validator
        let mut other = good.clone();
        other.offender = vals[2].address();
        assert!(matches!(run(&mut c, other)[0].1, Reject::BadEvidence(_)));
        // unknown offender
        let mut unk = good.clone();
        unk.offender = [3; 32];
        assert!(matches!(run(&mut c, unk)[0].1, Reject::BadEvidence(_)));
        // from the future
        let future = double_sign(&vals[3], 999);
        assert!(matches!(run(&mut c, future)[0].1, Reject::BadEvidence(_)));
        // the offender cannot report itself (it would get the reporter reward back)
        let self_tx = Tx::build(
            &vals[3],
            TxKind::Evidence(Box::new(good.clone())),
            0,
            0,
            CID,
        );
        let (_, d) = next(&c, &vals, &[self_tx], &[0, 1, 2, 3]);
        assert!(
            matches!(d[0].1, Reject::BadEvidence(_)),
            "self-report accepted"
        );
        // the genuine one works
        assert!(run(&mut c, good).is_empty());
    }

    #[test]
    fn evidence_window_ends_before_unbonding_releases() {
        // offender equivocates at height 1; evidence is accepted while height - 1 < UNBOND_BLOCKS
        let (mut c, vals, alice) = setup();
        let e = double_sign(&vals[3], 1);
        let tx = Tx::build(&alice, TxKind::Evidence(Box::new(e)), 0, 0, CID);
        // advance to height 1 + UNBOND_BLOCKS - 1 (the next block is height 1 + UNBOND_BLOCKS)
        while c.height() < UNBOND_BLOCKS {
            let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
            c.commit(b).unwrap();
        }
        assert_eq!(c.height() + 1, 1 + UNBOND_BLOCKS);
        let (_, d) = next(&c, &vals, std::slice::from_ref(&tx), &[0, 1, 2, 3]);
        assert!(matches!(
            d[0].1,
            Reject::BadEvidence("outside evidence window")
        ));
        // one block earlier it was still inside the window
        let (mut c2, vals2, alice2) = setup();
        let e2 = double_sign(&vals2[3], 1);
        let tx2 = Tx::build(&alice2, TxKind::Evidence(Box::new(e2)), 0, 0, CID);
        while c2.height() < UNBOND_BLOCKS - 1 {
            let (b, _) = next(&c2, &vals2, &[], &[0, 1, 2, 3]);
            c2.commit(b).unwrap();
        }
        let (_, d2) = next(&c2, &vals2, &[tx2], &[0, 1, 2, 3]);
        assert!(d2.is_empty(), "{:?}", d2);
    }

    #[test]
    fn tx_id_ignores_the_unsigned_public_key() {
        let k = Keypair::generate();
        let tx = Tx::new(&k, [9; 32], 5, 1, 0, CID);
        assert!(tx.pk.is_some());
        assert_eq!(
            tx.id(),
            tx.clone().without_pk().id(),
            "a relay could change the id"
        );
        // but the id still covers the signed body and the signature
        let mut other = tx.clone();
        other.body.fee = 2;
        assert_ne!(tx.id(), other.id());
        let mut sig = tx.clone();
        sig.sig[0] ^= 1;
        assert_ne!(tx.id(), sig.id());
    }

    #[test]
    fn quorum_arithmetic_does_not_overflow() {
        let (c, _, _) = setup();
        // huge power values must not wrap: has_quorum uses u128 internally
        let all: Vec<Address> = c.state.validators.keys().copied().collect();
        assert!(c.has_quorum(all.iter().copied()));
        assert!(!c.has_quorum(std::iter::empty()));
    }

    #[test]
    #[should_panic(expected = "genesis supply")]
    fn oversized_genesis_is_refused() {
        let k = Keypair::generate();
        let g = Genesis {
            chain_id: 1,
            validators: vec![(k.pk.clone(), 100_000)],
            alloc: vec![([1; 32], u64::MAX), ([2; 32], u64::MAX)],
        };
        Chain::from_genesis(&g);
    }

    // ---------- transport ----------

    type Side = std::io::Result<(p2p::Reader, p2p::Writer, Vec<u8>)>;

    fn pair(chain_a: u32, chain_b: u32) -> (Side, Side, Vec<u8>, Vec<u8>) {
        let (ka, kb) = (Keypair::generate(), Keypair::generate());
        let (pa, pb) = (ka.pk.clone(), kb.pk.clone());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            p2p::accept(s, &kb, chain_b)
        });
        let c = p2p::connect(TcpStream::connect(addr).unwrap(), &ka, chain_a);
        (c, t.join().unwrap(), pa, pb)
    }

    #[test]
    fn handshake_authenticates_both_sides_and_carries_messages() {
        let (c, a, pa, pb) = pair(5, 5);
        let (mut cr, mut cw, got_pb) = c.unwrap();
        let (mut ar, mut aw, got_pa) = a.unwrap();
        assert_eq!(got_pb, pb);
        assert_eq!(got_pa, pa);
        cw.send(&p2p::Msg::GetStatus).unwrap();
        assert!(matches!(ar.recv().unwrap(), p2p::Msg::GetStatus));
        aw.send(&p2p::Msg::GetPeers).unwrap();
        assert!(matches!(cr.recv().unwrap(), p2p::Msg::GetPeers));
    }

    #[test]
    fn handshake_refuses_wrong_chain_id() {
        let (c, a, _, _) = pair(5, 6);
        assert!(a.is_err());
        assert!(c.is_err());
    }

    #[test]
    fn oversized_handshake_frame_is_refused_before_allocation() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let k = Keypair::generate();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            p2p::accept(s, &k, 1).is_err()
        });
        use std::io::Write;
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(&(10_000_000u32).to_be_bytes()).unwrap(); // claims a 10 MB handshake
        assert!(t.join().unwrap());
    }

    #[test]
    fn garbage_connection_is_refused() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let k = Keypair::generate();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            p2p::accept(s, &k, 1).is_err()
        });
        use std::io::Write;
        let mut s = TcpStream::connect(addr).unwrap();
        let junk = vec![0xAB; 500];
        s.write_all(&(junk.len() as u32).to_be_bytes()).unwrap();
        s.write_all(&junk).unwrap();
        assert!(t.join().unwrap());
    }

    #[test]
    fn malformed_messages_never_panic_or_over_allocate() {
        let mut x = 0xdead_beef_cafe_f00du64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        // random bytes, and valid messages with corrupted bytes / truncated
        let base = crate::codec::to_vec(&p2p::Msg::Vote(SignedVote::sign(
            &Keypair::generate(),
            1,
            VoteKind::Prevote,
            1,
            0,
            Some([1; 32]),
        )))
        .unwrap();
        for i in 0..30_000 {
            let mut v = if i % 3 == 0 {
                (0..(next() % 300) as usize).map(|_| next() as u8).collect()
            } else {
                base.clone()
            };
            if i % 3 == 1 && !v.is_empty() {
                let at = (next() as usize) % v.len();
                v[at] ^= (next() as u8) | 1;
            }
            if i % 3 == 2 {
                v.truncate((next() as usize) % (v.len() + 1));
            }
            let _ = de::<p2p::Msg>(&v);
        }
        // a length prefix claiming a gigantic vector must fail, not allocate
        let mut evil = vec![0u8; 4];
        evil.extend_from_slice(&u64::MAX.to_le_bytes());
        assert!(de::<p2p::Msg>(&evil).is_none());
    }
}

#[cfg(test)]
mod scale_probe {
    //! Timing probe (ignored by default): where does per-transaction cost come from as the account count grows?
    //! Run: cargo test --release scale_probe -- --ignored --nocapture
    use super::*;
    use std::collections::HashSet;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn per_block_mempool_costs() {
        // 10,000 accounts that have spent (pk stored), 10,000 pending transfers with pk attached
        let n = 10_000usize;
        let keys: Vec<Keypair> = (0..200).map(|_| Keypair::generate()).collect();
        let mut s = State::default();
        for i in 0..n {
            let mut a = [0u8; 32];
            a[..8].copy_from_slice(&(i as u64).to_be_bytes());
            s.accounts.insert(
                a,
                Account {
                    balance: 1_000_000,
                    nonce: 1,
                    pk: Some(vec![7u8; 1952]),
                },
            );
        }
        for k in &keys {
            s.accounts.insert(
                k.address(),
                Account {
                    balance: 1_000_000,
                    nonce: 0,
                    pk: None,
                },
            );
        }
        let pool: Vec<Tx> = (0..n)
            .map(|i| {
                Tx::new(
                    &keys[i % 200],
                    keys[(i + 1) % 200].address(),
                    1,
                    1,
                    (i / 200) as u64,
                    7777,
                )
            })
            .collect();
        let t = Instant::now();
        let ids: Vec<Hash> = pool.iter().map(|t| t.id()).collect();
        println!("tx.id() x {n}: {:?}", t.elapsed());
        let t = Instant::now();
        let mut c = pool.clone();
        println!("mempool clone: {:?}", t.elapsed());
        let t = Instant::now();
        c.sort_by_key(|t| t.body.nonce);
        println!("sort: {:?}", t.elapsed());
        let t = Instant::now();
        let mut sim = s.clone();
        println!(
            "state clone ({} accounts): {:?}",
            sim.accounts.len(),
            t.elapsed()
        );
        let t = Instant::now();
        let mut ok = 0;
        for tx in &c {
            if apply_tx_sig_checked(&mut sim, tx, 7777, &[0; 32], 1).is_ok() {
                ok += 1;
            }
        }
        println!("recheck {n} (no sig): {:?} ({ok} ok)", t.elapsed());
        let t = Instant::now();
        let set: HashSet<Hash> = ids.iter().copied().collect();
        println!("id set: {:?} ({})", t.elapsed(), set.len());
        let t = Instant::now();
        let _ = state_root(&s);
        println!("state_root: {:?}", t.elapsed());
    }

    #[test]
    #[ignore]
    fn per_tx_cost_vs_accounts() {
        let kp = Keypair::generate();
        let tx = Tx::new(&kp, Keypair::generate().address(), 5, 1, 0, 7777);
        let t = Instant::now();
        for _ in 0..200 {
            assert!(tx.sig_ok_with(None));
        }
        println!("ML-DSA-65 verify: {:?} each", t.elapsed() / 200);
        for n in [100usize, 1_000, 10_000, 50_000] {
            let mut s = State::default();
            for i in 0..n {
                let mut a = [0u8; 32];
                a[..8].copy_from_slice(&(i as u64).to_be_bytes());
                s.accounts.insert(
                    a,
                    Account {
                        balance: 1_000_000,
                        nonce: 1,
                        pk: Some(vec![7u8; 1952]), // as stored once an account has spent
                    },
                );
            }
            s.accounts.insert(
                kp.address(),
                Account {
                    balance: 1_000_000,
                    nonce: 0,
                    pk: Some(kp.pk.clone()),
                },
            );
            let t = Instant::now();
            let _ = state_root(&s);
            let root = t.elapsed();
            let reps = 20u64;
            let txs: Vec<Tx> = (0..reps)
                .map(|i| Tx::new(&kp, Keypair::generate().address(), 5, 1, i, 7777).without_pk())
                .collect();
            let t = Instant::now();
            for tx in &txs {
                apply_tx(&mut s, tx, 7777, &[1; 32], 1).unwrap();
            }
            println!(
                "{n:>6} accounts: apply_tx {:?} each, state_root {:?}",
                t.elapsed() / reps as u32,
                root
            );
        }
    }
}

#[cfg(test)]
mod fast_path_tests {
    use super::*;

    /// Original clone-and-commit logic for a transfer whose pre-checks (signature, nonce, funds) pass.
    fn apply_tx_general_for_test(
        s: &mut State,
        tx: &Tx,
        _chain_id: u32,
        proposer: &Address,
        _height: u64,
    ) -> Result<(), Reject> {
        let TxKind::Transfer { to, amount } = &tx.body.kind else {
            unreachable!()
        };
        let from = tx.sender();
        let cost = tx.body.cost().ok_or(Reject::Overflow)?;
        let mut t = s.clone();
        let a = t.accounts.entry(from).or_default();
        a.balance -= cost;
        a.nonce += 1;
        if a.pk.is_none() {
            a.pk = tx.pk.clone();
        }
        t.accounts.entry(*proposer).or_default().balance = t
            .accounts
            .get(proposer)
            .map_or(0, |x| x.balance)
            .checked_add(tx.body.fee)
            .ok_or(Reject::Overflow)?;
        let nb = t
            .accounts
            .get(to)
            .map_or(0, |x| x.balance)
            .checked_add(*amount)
            .ok_or(Reject::Overflow)?;
        t.accounts.entry(*to).or_default().balance = nb;
        *s = t;
        Ok(())
    }

    /// The in-place transfer path must give exactly the same state (or the same error and an
    /// untouched state) as the general clone-and-commit path, including overflow edge cases.
    #[test]
    fn transfer_fast_path_matches_general() {
        let a = Keypair::generate();
        let b = Keypair::generate();
        let prop = Keypair::generate();
        let cases: Vec<(u64, u64, u64, Address, u64)> = vec![
            // (sender balance, amount, fee, recipient, recipient balance)
            (1000, 10, 1, b.address(), 5),
            (1000, 10, 1, a.address(), 5),            // to self
            (1000, 999, 1, b.address(), 0),           // exact balance
            (1000, 10, 1, prop.address(), 7),         // to proposer
            (1000, 10, 1, b.address(), u64::MAX - 5), // recipient overflow
            (1000, 10, 0, b.address(), 0),            // zero fee
        ];
        for (bal, amount, fee, to, to_bal) in cases {
            for sender_is_proposer in [false, true] {
                let proposer = if sender_is_proposer {
                    a.address()
                } else {
                    prop.address()
                };
                let mut s = State::default();
                s.accounts.insert(
                    a.address(),
                    Account {
                        balance: bal,
                        nonce: 3,
                        pk: None,
                    },
                );
                if to != a.address() {
                    s.accounts.insert(
                        to,
                        Account {
                            balance: to_bal,
                            nonce: 0,
                            pk: None,
                        },
                    );
                }
                let tx = Tx::new(&a, to, amount, fee, 3, 7777);
                // reference: the general path, forced by wrapping the same transfer so the fast path is skipped
                let mut reference = s.clone();
                let ref_res = apply_tx_general_for_test(&mut reference, &tx, 7777, &proposer, 1);
                let before = s.clone();
                let res = apply_tx(&mut s, &tx, 7777, &proposer, 1);
                assert_eq!(
                    format!("{res:?}"),
                    format!("{ref_res:?}"),
                    "result differs for bal={bal} amount={amount} fee={fee}"
                );
                assert_eq!(
                    crate::codec::to_vec(&s).unwrap(),
                    crate::codec::to_vec(&reference).unwrap(),
                    "state differs for bal={bal} amount={amount} fee={fee}"
                );
                if res.is_err() {
                    assert_eq!(
                        crate::codec::to_vec(&s).unwrap(),
                        crate::codec::to_vec(&before).unwrap(),
                        "failed tx must leave state untouched"
                    );
                }
            }
        }
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod memory_tests {
    use super::*;
    use crate::blocklog::BlockReader;
    use std::sync::{Arc, Mutex};

    #[repr(C)]
    #[derive(Default)]
    struct MallInfo2 {
        arena: usize,
        ordblks: usize,
        smblks: usize,
        hblks: usize,
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }
    unsafe extern "C" {
        fn mallinfo2() -> MallInfo2;
    }
    fn heap() -> usize {
        let m = unsafe { mallinfo2() };
        m.uordblks + m.hblkhd
    }
    #[derive(Default)]
    struct Mem(Mutex<Vec<Vec<u8>>>);
    impl BlockReader for Mem {
        fn read_range(&self, s: usize, e: usize) -> std::io::Result<Vec<Block>> {
            let v = self.0.lock().unwrap();
            Ok((s..e)
                .map(|h| crate::crypto::de(&v[h - 1]).unwrap())
                .collect())
        }
    }

    /// Phase 1 review, item 2: does a chain that commits idle blocks keep growing its heap once
    /// the block cache is full, with no network and no database? (glibc heap in use, sampled.)
    #[test]
    #[ignore]
    fn chain_heap_after_the_block_cache_is_full() {
        let vals: Vec<Keypair> = (0..4).map(|_| Keypair::generate()).collect();
        let g = Genesis {
            chain_id: CID,
            validators: vals.iter().map(|v| (v.pk.clone(), 100_000)).collect(),
            alloc: vec![],
        };
        for protocol in [3u32] {
            let mut c = Chain::from_genesis_protocol(&g, protocol);
            let disk = Arc::new(Mem::default());
            c.blocks.attach_disk(disk.clone(), 0, 8 << 20);
            let mut samples = vec![];
            for h in 1..=6000u64 {
                let (b, _) = next(&c, &vals, &[], &[0, 1, 2, 3]);
                c.commit(b).unwrap();
                let n = c.blocks.len();
                if n >= 3 {
                    let mut prev = c.blocks.get_ref(n - 2).unwrap().clone();
                    prev.votes = vec![];
                    disk.0
                        .lock()
                        .unwrap()
                        .push(crate::codec::to_vec(&prev).unwrap());
                    c.blocks.note_written(n - 2);
                }
                if h % 1000 == 0 {
                    samples.push((h, heap(), c.blocks.in_memory(), c.blocks.bytes_in_memory()));
                }
            }
            // the "disk" itself grows (it is in memory here): subtract it
            let disk_bytes = |upto: u64| -> usize {
                disk.0.lock().unwrap()[..upto as usize - 2]
                    .iter()
                    .map(|v| v.capacity() + 24)
                    .sum()
            };
            for (h, hp, n, est) in &samples {
                println!(
                    "p{protocol} height {h}: heap {:.2} MiB, minus the in-memory 'disk' {:.2} MiB, cache {n} blocks / {:.2} MiB",
                    *hp as f64 / 1048576.0,
                    (*hp - disk_bytes(*h)) as f64 / 1048576.0,
                    *est as f64 / 1048576.0
                );
            }
            let (h1, a1, ..) = samples[1];
            let (h2, a2, ..) = samples[samples.len() - 1];
            let grow =
                ((a2 - disk_bytes(h2)) as f64 - (a1 - disk_bytes(h1)) as f64) / (h2 - h1) as f64;
            println!(
                "p{protocol}: heap growth without the disk, heights {h1}..{h2}: {grow:.0} bytes per block"
            );
        }
    }
}
