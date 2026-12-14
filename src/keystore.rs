//! Encrypted key files ("keystore").
//!
//! A key file is either the legacy plain form (64 hex characters = the 32-byte seed) or
//!
//! ```text
//! qchain-key-v1:<salt 16 B hex>:<nonce 12 B hex>:<ciphertext+tag hex>
//! ```
//!
//! The seed is encrypted with ChaCha20-Poly1305 under a key derived from a passphrase with
//! Argon2id (64 MiB memory, 3 passes, 1 lane; RFC 9106 parameters scaled for a server). The
//! format tag is bound as associated data, so a ciphertext cannot be re-labelled. Both primitives
//! come from the RustCrypto crates (`argon2`, `chacha20poly1305`); nothing here is custom crypto.
//!
//! The passphrase is read from the environment so that unattended nodes can start:
//! `QCHAIN_PASSPHRASE`, or `QCHAIN_PASSPHRASE_FILE` (path to a file holding it; preferred for
//! services, e.g. a systemd credential). Plain key files still load, with a warning from the node.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand_core::{OsRng, RngCore};

pub const TAG: &str = "qchain-key-v1";
pub const MIN_PASSPHRASE: usize = 12;
const M_KIB: u32 = 64 * 1024;
const T_COST: u32 = 3;

#[derive(Debug, PartialEq)]
pub enum KeyError {
    /// encrypted file but no passphrase in QCHAIN_PASSPHRASE / QCHAIN_PASSPHRASE_FILE
    NoPassphrase,
    /// authentication failed: wrong passphrase or modified file
    WrongPassphrase,
    Malformed(&'static str),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            KeyError::NoPassphrase => write!(
                f,
                "key file is encrypted: set QCHAIN_PASSPHRASE or QCHAIN_PASSPHRASE_FILE"
            ),
            KeyError::WrongPassphrase => {
                write!(f, "wrong passphrase (or the key file was modified)")
            }
            KeyError::Malformed(w) => write!(f, "malformed key file: {w}"),
        }
    }
}

fn derive(pass: &[u8], salt: &[u8]) -> [u8; 32] {
    let params = Params::new(M_KIB, T_COST, 1, Some(32)).expect("argon2 params");
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(pass, salt, &mut out)
        .expect("argon2");
    out
}

/// Encrypt a seed under a passphrase. Fresh random salt and nonce every time.
pub fn encrypt(seed: &[u8; 32], pass: &str) -> String {
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let key = derive(pass.as_bytes(), &salt);
    let ct = ChaCha20Poly1305::new((&key).into())
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: seed,
                aad: TAG.as_bytes(),
            },
        )
        .expect("encrypt");
    format!(
        "{TAG}:{}:{}:{}",
        hex::encode(salt),
        hex::encode(nonce),
        hex::encode(ct)
    )
}

pub fn is_encrypted(text: &str) -> bool {
    text.trim().starts_with(TAG)
}

/// Parse a key file's text: plain hex, or encrypted (then `pass` is required).
pub fn decode(text: &str, pass: Option<&str>) -> Result<[u8; 32], KeyError> {
    let t = text.trim();
    if !is_encrypted(t) {
        return hex::decode(t)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(KeyError::Malformed("expected 64 hex characters"));
    }
    let parts: Vec<&str> = t.split(':').collect();
    let [tag, salt, nonce, ct] = parts[..] else {
        return Err(KeyError::Malformed("expected 4 fields"));
    };
    if tag != TAG {
        return Err(KeyError::Malformed("unknown format"));
    }
    let salt = hex::decode(salt).map_err(|_| KeyError::Malformed("salt"))?;
    let nonce = hex::decode(nonce).map_err(|_| KeyError::Malformed("nonce"))?;
    let ct = hex::decode(ct).map_err(|_| KeyError::Malformed("ciphertext"))?;
    if salt.len() != 16 || nonce.len() != 12 || ct.len() != 32 + 16 {
        return Err(KeyError::Malformed("field length"));
    }
    let pass = pass.ok_or(KeyError::NoPassphrase)?;
    let key = derive(pass.as_bytes(), &salt);
    let pt = ChaCha20Poly1305::new((&key).into())
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &ct,
                aad: TAG.as_bytes(),
            },
        )
        .map_err(|_| KeyError::WrongPassphrase)?;
    pt.try_into()
        .map_err(|_| KeyError::Malformed("plaintext length"))
}

/// Passphrase from QCHAIN_PASSPHRASE_FILE (first line) or QCHAIN_PASSPHRASE.
pub fn passphrase_from_env() -> Option<String> {
    if let Ok(p) = std::env::var("QCHAIN_PASSPHRASE_FILE") {
        let s = std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("QCHAIN_PASSPHRASE_FILE={p}: {e}"));
        return Some(s.lines().next().unwrap_or("").to_string());
    }
    std::env::var("QCHAIN_PASSPHRASE").ok()
}

/// Refuse passphrases that are too short to resist offline guessing even with Argon2id.
pub fn check_new_passphrase(p: &str) -> Result<(), String> {
    if p.chars().count() < MIN_PASSPHRASE {
        return Err(format!(
            "passphrase must be at least {MIN_PASSPHRASE} characters"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_failures() {
        let seed = [7u8; 32];
        let f = encrypt(&seed, "correct horse battery");
        assert!(is_encrypted(&f));
        assert!(
            !f.contains(&hex::encode(seed)),
            "seed must not appear in the file"
        );
        assert_eq!(decode(&f, Some("correct horse battery")), Ok(seed));
        assert_eq!(
            decode(&f, Some("wrong passphrase!!")),
            Err(KeyError::WrongPassphrase)
        );
        assert_eq!(decode(&f, None), Err(KeyError::NoPassphrase));
        // two encryptions of the same seed differ (fresh salt + nonce)
        assert_ne!(f, encrypt(&seed, "correct horse battery"));
        // any modified byte of the ciphertext is detected
        let mut bad: Vec<char> = f.chars().collect();
        let i = bad.len() - 5;
        bad[i] = if bad[i] == '0' { '1' } else { '0' };
        let bad: String = bad.into_iter().collect();
        assert_eq!(
            decode(&bad, Some("correct horse battery")),
            Err(KeyError::WrongPassphrase)
        );
        // re-labelled / truncated files are rejected, not mis-parsed
        assert!(matches!(
            decode(&f.replace(TAG, "qchain-key-v9"), Some("x")),
            Err(KeyError::Malformed(_))
        ));
        assert!(matches!(
            decode(&f[..f.len() - 2], Some("correct horse battery")),
            Err(KeyError::Malformed(_))
        ));
        // legacy plain files still load
        assert_eq!(decode(&hex::encode(seed), None), Ok(seed));
        assert!(decode("zz", None).is_err());
        assert!(check_new_passphrase("short").is_err());
        assert!(check_new_passphrase("long enough pass").is_ok());
    }
}
