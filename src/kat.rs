//! Known-answer tests: qchain's cryptography against official NIST ACVP test vectors
//! (tests/vectors/nist-acvp-subset.json, extracted from github.com/usnistgov/ACVP-Server; the
//! source commit is recorded in the file) and the RFC 7748 X25519 vectors.
//!
//! Every check compares OUR output byte-for-byte with the published expected value, through the
//! same functions and crates the node uses: `crypto::Keypair::from_seed` / `crypto::verify`
//! (ML-DSA-65, FIPS 204), `fips203::ml_kem_768` (FIPS 203, used by p2p.rs), `crypto::sha3`
//! (SHA3-256, FIPS 202) and `x25519_dalek` (RFC 7748, used by p2p.rs).
//!
//!   cargo test --release kat -- --nocapture             (all except the 15 GiB SHA3 long-message test)
//!   cargo test --release kat_sha3_ldt -- --ignored --nocapture

use crate::crypto::*;
use fips203::ml_kem_768;
use fips203::traits::{Decaps, Encaps, KeyGen as KemKeyGen, SerDes as KemSerDes};
use fips204::ml_dsa_65;
use fips204::traits::{KeyGen, SerDes, Signer};
use serde_json::Value;

fn vectors() -> Value {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/vectors/nist-acvp-subset.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).expect("vector file")).unwrap()
}
fn h(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().unwrap()).unwrap()
}
fn a32(v: &Value) -> [u8; 32] {
    h(v).try_into().unwrap()
}
fn groups<'a>(v: &'a Value, k: &str) -> &'a Vec<Value> {
    v[k].as_array().unwrap()
}
fn tests(g: &Value) -> &Vec<Value> {
    g["tests"].as_array().unwrap()
}

#[test]
fn kat_mldsa65_keygen() {
    let v = vectors();
    let mut n = 0;
    for g in groups(&v, "mldsa_keygen") {
        for t in tests(g) {
            let seed = a32(&t["seed"]);
            // the node's own key derivation
            assert_eq!(
                Keypair::from_seed(&seed).pk,
                h(&t["pk"]),
                "pk tc {}",
                t["tcId"]
            );
            let (_, sk) = ml_dsa_65::KG::keygen_from_seed(&seed);
            assert_eq!(sk.into_bytes().to_vec(), h(&t["sk"]), "sk tc {}", t["tcId"]);
            n += 1;
        }
    }
    println!("ML-DSA-65 keyGen: {n}/{n} NIST vectors match (public and private key)");
    assert_eq!(n, 25);
}

#[test]
fn kat_mldsa65_siggen() {
    let v = vectors();
    let (mut det, mut hedged) = (0, 0);
    for g in groups(&v, "mldsa_siggen") {
        let deterministic = g["deterministic"].as_bool().unwrap();
        for t in tests(g) {
            let sk = ml_dsa_65::PrivateKey::try_from_bytes(h(&t["sk"]).try_into().unwrap())
                .expect("NIST sk parses");
            let rnd = if deterministic {
                [0u8; 32] // FIPS 204: deterministic variant uses rnd = 0^32
            } else {
                a32(&t["rnd"])
            };
            let sig = sk
                .try_sign_with_seed(&rnd, &h(&t["message"]), &h(&t["context"]))
                .unwrap();
            assert_eq!(sig.to_vec(), h(&t["signature"]), "tc {}", t["tcId"]);
            // and the node's verifier accepts it under the NIST public key
            assert!(verify(
                &h(&t["pk"]),
                &h(&t["message"]),
                &sig,
                &h(&t["context"])
            ));
            if deterministic { det += 1 } else { hedged += 1 }
        }
    }
    println!(
        "ML-DSA-65 sigGen (pure, with context): {det} deterministic + {hedged} hedged NIST vectors \
         match byte-for-byte"
    );
    assert_eq!((det, hedged), (15, 15));
}

#[test]
fn kat_mldsa65_sigver() {
    let v = vectors();
    let (mut ok, mut bad) = (0, 0);
    for g in groups(&v, "mldsa_sigver") {
        for t in tests(g) {
            // the exact function nodes use to check every transaction, vote and handshake
            let got = verify(
                &h(&t["pk"]),
                &h(&t["message"]),
                &h(&t["signature"]),
                &h(&t["context"]),
            );
            assert_eq!(
                got,
                t["testPassed"].as_bool().unwrap(),
                "tc {} ({})",
                t["tcId"],
                t["reason"]
            );
            if got { ok += 1 } else { bad += 1 }
        }
    }
    println!(
        "ML-DSA-65 sigVer: {ok} valid signatures accepted, {bad} invalid ones rejected \
         (modified message / commitment / z / hint), as NIST expects"
    );
    assert_eq!(ok + bad, 15);
}

#[test]
fn kat_mlkem768() {
    let v = vectors();
    let mut kg = 0;
    for g in groups(&v, "mlkem_keygen") {
        for t in tests(g) {
            let (ek, dk) = ml_kem_768::KG::keygen_from_seed(a32(&t["d"]), a32(&t["z"]));
            assert_eq!(ek.into_bytes().to_vec(), h(&t["ek"]), "ek tc {}", t["tcId"]);
            assert_eq!(dk.into_bytes().to_vec(), h(&t["dk"]), "dk tc {}", t["tcId"]);
            kg += 1;
        }
    }
    let (mut enc, mut dec, mut ekc, mut dkc) = (0, 0, 0, 0);
    for g in groups(&v, "mlkem_encdec") {
        let f = g["function"].as_str().unwrap();
        for t in tests(g) {
            match f {
                "encapsulation" => {
                    let ek = ml_kem_768::EncapsKey::try_from_bytes(h(&t["ek"]).try_into().unwrap())
                        .unwrap();
                    let (k, c) = ek.encaps_from_seed(&a32(&t["m"]));
                    assert_eq!(c.into_bytes().to_vec(), h(&t["c"]), "c tc {}", t["tcId"]);
                    assert_eq!(k.into_bytes().to_vec(), h(&t["k"]), "k tc {}", t["tcId"]);
                    // and decapsulation recovers the same key
                    let dk = ml_kem_768::DecapsKey::try_from_bytes(h(&t["dk"]).try_into().unwrap())
                        .unwrap();
                    let ct = ml_kem_768::CipherText::try_from_bytes(h(&t["c"]).try_into().unwrap())
                        .unwrap();
                    assert_eq!(
                        dk.try_decaps(&ct).unwrap().into_bytes().to_vec(),
                        h(&t["k"])
                    );
                    enc += 1;
                }
                "decapsulation" => {
                    // valid AND modified ciphertexts: for a modified one FIPS 203 returns the
                    // implicit-rejection key, which NIST also publishes
                    let dk = ml_kem_768::DecapsKey::try_from_bytes(h(&t["dk"]).try_into().unwrap())
                        .unwrap();
                    let ct = ml_kem_768::CipherText::try_from_bytes(h(&t["c"]).try_into().unwrap())
                        .unwrap();
                    assert_eq!(
                        dk.try_decaps(&ct).unwrap().into_bytes().to_vec(),
                        h(&t["k"]),
                        "tc {} ({})",
                        t["tcId"],
                        t["reason"]
                    );
                    dec += 1;
                }
                "encapsulationKeyCheck" => {
                    let r = ml_kem_768::EncapsKey::try_from_bytes(h(&t["ek"]).try_into().unwrap());
                    assert_eq!(
                        r.is_ok(),
                        t["testPassed"].as_bool().unwrap(),
                        "tc {} ({})",
                        t["tcId"],
                        t["reason"]
                    );
                    ekc += 1;
                }
                "decapsulationKeyCheck" => {
                    let r = ml_kem_768::DecapsKey::try_from_bytes(h(&t["dk"]).try_into().unwrap());
                    assert_eq!(
                        r.is_ok(),
                        t["testPassed"].as_bool().unwrap(),
                        "tc {} ({})",
                        t["tcId"],
                        t["reason"]
                    );
                    dkc += 1;
                }
                other => panic!("unexpected group {other}"),
            }
        }
    }
    println!(
        "ML-KEM-768: keyGen {kg}/25, encaps {enc}/25, decaps {dec}/10 (incl. implicit rejection), \
         encaps-key check {ekc}/10, decaps-key check {dkc}/10: all match NIST"
    );
    assert_eq!((kg, enc, dec, ekc, dkc), (25, 25, 10, 10, 10));
}

#[test]
fn kat_sha3_256() {
    let v = vectors();
    let g = groups(&v, "sha3_256");
    // AFT: qchain only ever hashes whole bytes, so the byte-aligned vectors are the relevant ones
    let (mut aft, mut skipped) = (0, 0);
    for t in tests(&g[0]) {
        if t["len"].as_u64().unwrap() % 8 != 0 {
            skipped += 1;
            continue;
        }
        let msg = h(&t["msg"]);
        assert_eq!(sha3(&msg).to_vec(), h(&t["md"]), "tc {}", t["tcId"]);
        aft += 1;
    }
    // MCT (standard): 100 outer x 1000 inner chained hashes
    let t = &tests(&g[1])[0];
    let mut md = h(&t["msg"]);
    let results = t["resultsArray"].as_array().unwrap();
    for r in results {
        for _ in 0..1000 {
            md = sha3(&md).to_vec();
        }
        assert_eq!(md, h(&r["md"]), "MCT");
    }
    println!(
        "SHA3-256: {aft} byte-oriented message vectors match ({skipped} bit-length vectors not \
         applicable: qchain hashes whole bytes); Monte Carlo test {} x 1000 chained hashes match",
        results.len()
    );
    assert!(aft > 100);
}

/// 4 NIST long-message tests: 1, 2, 4 and 8 GiB (15 GiB total, streamed).
#[test]
#[ignore]
fn kat_sha3_ldt() {
    use sha3::{Digest, Sha3_256};
    let v = vectors();
    for t in tests(&groups(&v, "sha3_256")[2]) {
        let lm = &t["largeMsg"];
        let content = h(&lm["content"]);
        let total_bytes = lm["fullLength"].as_u64().unwrap() / 8;
        let chunk: Vec<u8> = content.iter().cycle().take(1 << 20).copied().collect();
        assert_eq!((1 << 20) % content.len(), 0);
        let mut hs = Sha3_256::new();
        let mut done = 0u64;
        while done < total_bytes {
            let n = (total_bytes - done).min(chunk.len() as u64) as usize;
            hs.update(&chunk[..n]);
            done += n as u64;
        }
        assert_eq!(hs.finalize().to_vec(), h(&t["md"]), "LDT tc {}", t["tcId"]);
        println!(
            "SHA3-256 long message {} GiB: matches NIST",
            total_bytes >> 30
        );
    }
}

/// RFC 7748 section 5.2 (iterated scalar multiplication) and section 6.1 (Diffie-Hellman).
#[test]
fn kat_x25519_rfc7748() {
    use x25519_dalek::{PublicKey, StaticSecret, x25519};
    let a = |s: &str| -> [u8; 32] { hex::decode(s).unwrap().try_into().unwrap() };
    let alice = StaticSecret::from(a(
        "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
    ));
    let bob = StaticSecret::from(a(
        "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb",
    ));
    assert_eq!(
        PublicKey::from(&alice).to_bytes(),
        a("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
    );
    assert_eq!(
        PublicKey::from(&bob).to_bytes(),
        a("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
    );
    let shared = a("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    assert_eq!(
        alice.diffie_hellman(&PublicKey::from(&bob)).to_bytes(),
        shared
    );
    assert_eq!(
        bob.diffie_hellman(&PublicKey::from(&alice)).to_bytes(),
        shared
    );
    // section 5.2: k = u = 9, iterate k, u = x25519(k, u), k
    let (mut k, mut u) = ([0u8; 32], [0u8; 32]);
    k[0] = 9;
    u[0] = 9;
    for i in 1..=1000 {
        let r = x25519(k, u);
        u = k;
        k = r;
        if i == 1 {
            assert_eq!(
                k,
                a("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079")
            );
        }
    }
    assert_eq!(
        k,
        a("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51")
    );
    println!("X25519: RFC 7748 Diffie-Hellman vectors and 1,000-iteration test match");
}

/// ChaCha20-Poly1305 (RFC 8439), the cipher for all node traffic, through the same
/// `chacha20poly1305` crate and API p2p.rs uses, against Google's Project Wycheproof vectors
/// (tests/vectors/wycheproof-chacha20-poly1305.json; includes the RFC 8439 example).
/// Valid vectors: our encryption must give exactly the expected ciphertext and tag, and decryption
/// the plaintext. Invalid vectors (modified tags, edge cases): decryption must refuse them.
#[test]
fn kat_chacha20poly1305_wycheproof() {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/vectors/wycheproof-chacha20-poly1305.json"
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    let (mut valid, mut invalid, mut other_nonce) = (0, 0, 0);
    for g in v["testGroups"].as_array().unwrap() {
        for t in tests(g) {
            let iv = h(&t["iv"]);
            if iv.len() != 12 {
                // qchain only ever builds 96-bit nonces (p2p::nonce); other sizes cannot be expressed
                assert_eq!(t["result"], "invalid");
                other_nonce += 1;
                continue;
            }
            let c = ChaCha20Poly1305::new(Key::from_slice(&h(&t["key"])));
            let n = Nonce::from_slice(&iv);
            let (msg, aad) = (h(&t["msg"]), h(&t["aad"]));
            let mut ct_tag = h(&t["ct"]);
            ct_tag.extend(h(&t["tag"]));
            let dec = c.decrypt(
                n,
                Payload {
                    msg: &ct_tag,
                    aad: &aad,
                },
            );
            match t["result"].as_str().unwrap() {
                "valid" => {
                    let enc = c
                        .encrypt(
                            n,
                            Payload {
                                msg: &msg,
                                aad: &aad,
                            },
                        )
                        .unwrap();
                    assert_eq!(enc, ct_tag, "encrypt tc {}", t["tcId"]);
                    assert_eq!(dec.unwrap(), msg, "decrypt tc {}", t["tcId"]);
                    valid += 1;
                }
                _ => {
                    assert!(
                        dec.is_err(),
                        "accepted invalid tc {} {}",
                        t["tcId"],
                        t["comment"]
                    );
                    invalid += 1;
                }
            }
        }
    }
    println!(
        "ChaCha20-Poly1305: {valid} valid vectors encrypt and decrypt exactly (incl. RFC 8439); \
         {invalid} forged/modified ones rejected; {other_nonce} non-96-bit-nonce cases not expressible"
    );
    assert_eq!((valid, invalid), (256, 60));
}
