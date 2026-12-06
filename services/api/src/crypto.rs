//! Token generation/hashing and at-rest encryption of game-server HMAC secrets.
//!
//! * Tokens (access, refresh, device codes): 32 random bytes, base64url without padding.
//!   Only the SHA-256 digest is stored.
//! * Game-server secrets must be recoverable (HMAC verification needs the key), so they are
//!   stored encrypted: `version(1) || nonce(24) || XChaCha20-Poly1305(key, aad = server id)`.
//!   The key comes from `CSL_SECRET_KEY`. `version` allows key rotation later (decrypt with the
//!   key matching the version, re-encrypt lazily).

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};

const KEY_VERSION: u8 = 1;
const NONCE_LEN: usize = 24;

/// 32 random bytes as base64url (no padding).
pub fn random_token() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Alphabet without vowels and look-alikes (no 0/O/1/I/L/U).
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKMNPQRSTVWXZ23456789";

/// `XXXX-XXXX` code shown in the app and in the browser.
pub fn random_user_code() -> String {
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            out.push('-');
        }
        // Rejection sampling keeps the distribution uniform.
        let limit = 256 - (256 % USER_CODE_ALPHABET.len());
        let idx = loop {
            let mut b = [0u8; 1];
            OsRng.fill_bytes(&mut b);
            if usize::from(b[0]) < limit {
                break usize::from(b[0]) % USER_CODE_ALPHABET.len();
            }
        };
        out.push(char::from(USER_CODE_ALPHABET[idx]));
    }
    out
}

/// Normalise user input (`abcd efgh`, `abcd-efgh`) to `ABCD-EFGH`; `None` when malformed.
pub fn normalize_user_code(input: &str) -> Option<String> {
    let cleaned: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() != 8 || !cleaned.bytes().all(|b| USER_CODE_ALPHABET.contains(&b)) {
        return None;
    }
    Some(format!("{}-{}", &cleaned[..4], &cleaned[4..]))
}

#[derive(Clone)]
pub struct SecretBox {
    cipher: XChaCha20Poly1305,
}

#[derive(Debug, thiserror::Error)]
#[error("secret decryption failed")]
pub struct DecryptError;

impl SecretBox {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(key.into()),
        }
    }

    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        let ct = self
            .cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            // INVARIANT: encryption with a valid key/nonce cannot fail (no length limits hit).
            .expect("xchacha20poly1305 encryption");
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
        out.push(KEY_VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        out
    }

    pub fn open(&self, aad: &[u8], blob: &[u8]) -> Result<Vec<u8>, DecryptError> {
        if blob.len() < 1 + NONCE_LEN || blob[0] != KEY_VERSION {
            return Err(DecryptError);
        }
        let (nonce, ct) = blob[1..].split_at(NONCE_LEN);
        self.cipher
            .decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad })
            .map_err(|_| DecryptError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hash_is_stable_and_tokens_differ() {
        let a = random_token();
        let b = random_token();
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert_eq!(hash_token(&a), hash_token(&a));
        assert_ne!(hash_token(&a), hash_token(&b));
    }

    #[test]
    fn secret_box_round_trip_and_aad_binding() {
        let sb = SecretBox::new(&[9u8; 32]);
        let blob = sb.seal(b"server-1", b"top secret");
        assert_eq!(sb.open(b"server-1", &blob).unwrap(), b"top secret");
        assert!(sb.open(b"server-2", &blob).is_err());
        let mut bad = blob.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(sb.open(b"server-1", &bad).is_err());
        assert!(SecretBox::new(&[1u8; 32]).open(b"server-1", &blob).is_err());
        assert!(sb.open(b"x", &[1, 2, 3]).is_err());
        // nonce is random
        assert_ne!(blob, sb.seal(b"server-1", b"top secret"));
    }

    #[test]
    fn user_codes() {
        let c = random_user_code();
        assert_eq!(c.len(), 9);
        assert_eq!(normalize_user_code(&c.to_lowercase()), Some(c.clone()));
        assert_eq!(normalize_user_code(&c.replace('-', " ")), Some(c));
        assert_eq!(normalize_user_code("ABCD-EFG0"), None);
        assert_eq!(normalize_user_code("short"), None);
    }
}
