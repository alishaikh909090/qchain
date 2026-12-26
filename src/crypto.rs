//! Post-quantum crypto layer. No elliptic curves anywhere.
//! Signatures: ML-DSA-65 (FIPS 204, NIST level 3). Hashing: SHA3-256.

use fips204::ml_dsa_65;
use fips204::traits::{KeyGen, SerDes, Signer, Verifier};
use sha3::{Digest, Sha3_256};

pub type Hash = [u8; 32];
pub type Address = [u8; 32];

/// Version byte on every key/signature: lets the scheme be swapped later (crypto agility).
pub const SCHEME_MLDSA65: u8 = 1;

/// Domain-separation contexts (passed as FIPS 204 ctx) so a tx sig can never be replayed as a vote.
pub const CTX_TX: &[u8] = b"qchain/tx/v1";
pub const CTX_VOTE: &[u8] = b"qchain/vote/v1";
pub const CTX_PROPOSAL: &[u8] = b"qchain/proposal/v1";
/// Handshake signatures are role-separated: a signature made as responder can never be
/// presented as an initiator signature or vice versa.
pub const CTX_P2P_RESP: &[u8] = b"qchain/p2p/v1/responder";
pub const CTX_P2P_INIT: &[u8] = b"qchain/p2p/v1/initiator";

pub fn sha3(data: &[u8]) -> Hash {
    Sha3_256::digest(data).into()
}

pub fn address_of(pk: &[u8]) -> Address {
    let mut v = vec![SCHEME_MLDSA65];
    v.extend_from_slice(pk);
    sha3(&v)
}

/// An address as wallets hand it out: some of its letters are capitals, and which ones follows from the address itself, so that nearly every
/// typing mistake is seen: with 24 letters, about one in 16 million is not. It is the same address in small letters.
pub fn with_check(a: &Address) -> String {
    let small = hex::encode(a);
    let h = sha3(format!("qchain/address/{small}").as_bytes());
    let up = |i: usize| h[i / 2] >> (if i.is_multiple_of(2) { 4 } else { 0 }) & 15 > 7;
    (small.char_indices())
        .map(|(i, c)| if up(i) { c.to_ascii_uppercase() } else { c })
        .collect()
}

/// Reads what somebody typed or pasted as an address. All small or all capital letters are taken as they are; a mix must be the right one.
pub fn read_address(text: &str) -> Result<Address, &'static str> {
    let a: Address = (hex::decode(text).ok())
        .and_then(|v| v.try_into().ok())
        .ok_or("an address has 64 characters, 0 to 9 and a to f")?;
    let has = |f: fn(&char) -> bool| text.chars().any(|c| f(&c));
    if has(char::is_ascii_lowercase) && has(char::is_ascii_uppercase) && text != with_check(&a) {
        return Err("this address has a typing mistake: its capitals do not fit");
    }
    Ok(a)
}

pub struct Keypair {
    sk: ml_dsa_65::PrivateKey,
    pub pk: Vec<u8>,
}

impl Keypair {
    pub fn generate() -> Self {
        let (pk, sk) = ml_dsa_65::try_keygen().expect("keygen");
        Keypair {
            sk,
            pk: pk.into_bytes().to_vec(),
        }
    }
    /// Deterministic key from a 32-byte seed (FIPS 204 ML-DSA.KeyGen_internal).
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let (pk, sk) = ml_dsa_65::KG::keygen_from_seed(seed);
        Keypair {
            sk,
            pk: pk.into_bytes().to_vec(),
        }
    }
    pub fn address(&self) -> Address {
        address_of(&self.pk)
    }
    pub fn sign(&self, msg: &[u8], ctx: &[u8]) -> Vec<u8> {
        self.sk.try_sign(msg, ctx).expect("sign").to_vec()
    }
}

pub fn verify(pk: &[u8], msg: &[u8], sig: &[u8], ctx: &[u8]) -> bool {
    let (Ok(pk), Ok(sig)) = (
        <[u8; ml_dsa_65::PK_LEN]>::try_from(pk),
        <[u8; ml_dsa_65::SIG_LEN]>::try_from(sig),
    ) else {
        return false;
    };
    match ml_dsa_65::PublicKey::try_from_bytes(pk) {
        Ok(pk) => pk.verify(msg, &sig, ctx),
        Err(_) => false,
    }
}

pub fn short(h: &[u8]) -> String {
    hex::encode(&h[..6])
}

/// Decoder for untrusted bytes: strict, bounded by the input length (see `codec`), and the whole
/// input must be one value.
pub fn de<T: serde::de::DeserializeOwned>(b: &[u8]) -> Option<T> {
    crate::codec::from_slice(b).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_shows_a_typing_mistake() {
        for i in 0..200u32 {
            let a = sha3(&i.to_le_bytes());
            let (good, small) = (with_check(&a), hex::encode(a));
            assert_eq!(good.to_lowercase(), small);
            for t in [&good, &small, &small.to_uppercase()] {
                assert_eq!(read_address(t), Ok(a));
            }
            // one character changed to any other
            let at = i as usize % 64;
            for c in "0123456789abcdef"
                .chars()
                .filter(|c| !small[at..].starts_with(*c))
            {
                let mut t = good.clone();
                t.replace_range(at..at + 1, &c.to_string());
                assert!(read_address(&t).is_err(), "{t}");
            }
            // two neighbours exchanged
            if small.as_bytes()[at] != small.as_bytes()[(at + 1) % 64] && at < 63 {
                let mut t = good.clone().into_bytes();
                t.swap(at, at + 1);
                assert!(read_address(std::str::from_utf8(&t).unwrap()).is_err());
            }
        }
        for bad in [
            "",
            "ab",
            &"g".repeat(64),
            &"a".repeat(63),
            &"a".repeat(65),
            &"é".repeat(32),
        ] {
            assert!(read_address(bad).is_err());
        }
    }
}
