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

// ------------------------------------------------------------------ ADR-0017 key ring

/// Length of every token (32 bytes as unpadded base64url).
pub const TOKEN_LEN: usize = 43;

/// `true` for exactly 43 base64url characters (the shape of every token this server issues).
pub fn is_token_format(s: &str) -> bool {
    s.len() == TOKEN_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Domain label of the successor derivation (ADR-0017 Decision 3, RC-7).
const SUCCESSOR_DOMAIN: &[u8] = b"csl/refresh-successor/v2";
/// Domain label of the first-use IP MAC.
const IP_DOMAIN: &[u8] = b"csl/refresh-ip/v2";
const LABEL_ACCESS: u8 = 0x01;
const LABEL_REFRESH: u8 = 0x02;

type HmacSha256 = hmac::Hmac<Sha256>;

fn hmac_parts(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    use hmac::Mac;
    // INVARIANT: HMAC accepts keys of any length, so `new_from_slice` cannot fail.
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// A copy of one epoch key, handed out by the ring. Zeroized when dropped, `Debug` redacted.
pub struct EpochKey {
    epoch: i64,
    key: zeroize::Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for EpochKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EpochKey(<redacted>)")
    }
}

impl EpochKey {
    fn draw(avoid: Option<i64>) -> Self {
        let mut key = zeroize::Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(key.as_mut());
        // Random non-negative 63-bit epoch id; never equal to the previous key's (RE-4e).
        let epoch = loop {
            let e = i64::try_from(OsRng.next_u64() >> 1).unwrap_or(0);
            if Some(e) != avoid {
                break e;
            }
        };
        Self { epoch, key }
    }

    fn duplicate(&self) -> Self {
        Self {
            epoch: self.epoch,
            key: zeroize::Zeroizing::new(*self.key),
        }
    }

    /// Epoch id as stored on the rotated token (`successor_key_epoch`).
    pub fn epoch(&self) -> i64 {
        self.epoch
    }

    /// `HMAC(K_e, "csl/refresh-ip/v2" || 0x00 || bucket)`.
    pub fn ip_mac(&self, bucket: &str) -> [u8; 32] {
        hmac_parts(&self.key, &[IP_DOMAIN, &[0], bucket.as_bytes()])
    }

    /// Derive the successor pair of `prev_refresh` (RC-7):
    /// `T(label) = HMAC(K_e, "csl/refresh-successor/v2" || 0x00 || label || epoch_be64 || N || R0)`.
    /// `None` when `prev_refresh` is not exactly 43 base64url bytes (the rotation is not armed).
    pub fn derive_successor(&self, nonce: &[u8; 32], prev_refresh: &str) -> Option<DerivedPair> {
        if !is_token_format(prev_refresh) {
            return None;
        }
        let epoch = self.epoch.to_be_bytes();
        let t = |label: u8| {
            let mac = hmac_parts(
                &self.key,
                &[
                    SUCCESSOR_DOMAIN,
                    &[0],
                    &[label],
                    &epoch,
                    nonce,
                    prev_refresh.as_bytes(),
                ],
            );
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac)
        };
        Some(DerivedPair {
            access: t(LABEL_ACCESS),
            refresh: t(LABEL_REFRESH),
        })
    }
}

/// The derived successor tokens (secrets: never logged).
pub struct DerivedPair {
    pub access: String,
    pub refresh: String,
}

impl std::fmt::Debug for DerivedPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DerivedPair(<redacted>)")
    }
}

struct Ring {
    current: EpochKey,
    /// When `current` was drawn.
    born: std::time::Instant,
    /// The demoted key and when *it* was drawn (its lifetime runs from then, not from demotion).
    previous: Option<(EpochKey, std::time::Instant)>,
}

/// ADR-0017 Decision 3: ephemeral random derivation keys, in process memory only (never
/// persisted, logged or derived from configuration). Holds the current and the previous key and
/// rotates every `period` (= G): a key is used for derivation only while current, and every key
/// is unusable 2G after it was drawn (checked on each access, so the bound does not depend on a
/// timer). [`Self::tick`] (every [`tick_every`], from its own maintenance task so a long job
/// cannot delay it) erases expired keys from an idle process, so a
/// key is held in memory at most 2G + one tick interval.
pub struct EpochKeyRing {
    period: std::time::Duration,
    ring: std::sync::Mutex<Ring>,
}

impl std::fmt::Debug for EpochKeyRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EpochKeyRing")
            .field("period", &self.period)
            .finish_non_exhaustive()
    }
}

impl EpochKeyRing {
    pub fn new(period: std::time::Duration) -> Self {
        Self {
            period,
            ring: std::sync::Mutex::new(Ring {
                current: EpochKey::draw(None),
                born: std::time::Instant::now(),
                previous: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn rotate_locked(&self, r: &mut Ring, now: std::time::Instant) {
        // F-74: the previous key goes 2G after it was drawn, however late the demotion ran.
        if let Some((_, drawn)) = &r.previous
            && now.saturating_duration_since(*drawn) >= self.period.saturating_mul(2)
        {
            r.previous = None;
        }
        let age = now.saturating_duration_since(r.born);
        if age < self.period {
            return;
        }
        if age >= self.period.saturating_mul(2) {
            // Two or more periods elapsed: nothing may survive.
            r.previous = None;
            r.current = EpochKey::draw(None);
        } else {
            let new = EpochKey::draw(Some(r.current.epoch));
            let old = std::mem::replace(&mut r.current, new);
            r.previous = Some((old, r.born));
        }
        r.born = now;
    }

    /// The key to derive with (rotating first if due).
    pub fn current(&self) -> EpochKey {
        let mut r = self.lock();
        self.rotate_locked(&mut r, std::time::Instant::now());
        r.current.duplicate()
    }

    /// The key of `epoch` if the ring still holds it (current or previous).
    pub fn get(&self, epoch: i64) -> Option<EpochKey> {
        let mut r = self.lock();
        self.rotate_locked(&mut r, std::time::Instant::now());
        if r.current.epoch == epoch {
            return Some(r.current.duplicate());
        }
        match &r.previous {
            Some((k, _)) if k.epoch == epoch => Some(k.duplicate()),
            _ => None,
        }
    }

    /// Drive the rotation from a timer so an idle process still drops old keys.
    pub fn tick(&self) {
        let mut r = self.lock();
        self.rotate_locked(&mut r, std::time::Instant::now());
    }

    /// Drop every key and start a fresh one, as a restart would (tests).
    pub fn reset(&self) {
        let mut r = self.lock();
        r.previous = None;
        r.current = EpochKey::draw(None);
        r.born = std::time::Instant::now();
    }

    /// Rotate now regardless of the clock (tests).
    pub fn force_rotate(&self) {
        let mut r = self.lock();
        let new = EpochKey::draw(Some(r.current.epoch));
        let old = std::mem::replace(&mut r.current, new);
        r.previous = Some((old, r.born));
        r.born = std::time::Instant::now();
    }

    /// Whether the ring still holds `epoch` in memory (no rotation; tests observe the tick
    /// with it, as every other accessor rotates first).
    pub fn holds(&self, epoch: i64) -> bool {
        let r = self.lock();
        r.current.epoch == epoch || r.previous.as_ref().is_some_and(|(k, _)| k.epoch == epoch)
    }

    #[cfg(test)]
    fn tick_at(&self, now: std::time::Instant) {
        let mut r = self.lock();
        self.rotate_locked(&mut r, now);
    }

    #[cfg(test)]
    fn get_at(&self, epoch: i64, now: std::time::Instant) -> Option<EpochKey> {
        let mut r = self.lock();
        self.rotate_locked(&mut r, now);
        if r.current.epoch == epoch {
            return Some(r.current.duplicate());
        }
        match &r.previous {
            Some((k, _)) if k.epoch == epoch => Some(k.duplicate()),
            _ => None,
        }
    }
}

/// Interval of the idle-process key timer for a window of `grace_s` seconds: a quarter of G,
/// at most 5 s, at least 1 s (F-74).
pub fn tick_every(grace_s: u64) -> std::time::Duration {
    std::time::Duration::from_secs((grace_s / 4).clamp(1, 5))
}

/// Constant-time equality of two byte strings (a length mismatch is `false`).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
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

    fn key() -> EpochKey {
        EpochKey::draw(None)
    }

    #[test]
    fn derivation_is_deterministic_and_separated() {
        let k = key();
        let n = [3u8; 32];
        let r0 = random_token();
        let a = k.derive_successor(&n, &r0).unwrap();
        let b = k.derive_successor(&n, &r0).unwrap();
        assert_eq!((&a.access, &a.refresh), (&b.access, &b.refresh));
        assert_ne!(a.access, a.refresh, "labels separate the two tokens");
        assert!(is_token_format(&a.access) && is_token_format(&a.refresh));
        // the epoch (same key bytes, other id), the key, the nonce and R0 each change the output
        let other_epoch = EpochKey {
            epoch: k.epoch + 1,
            key: zeroize::Zeroizing::new(*k.key),
        };
        let refresh_of =
            |k: &EpochKey, n: &[u8; 32], r: &str| k.derive_successor(n, r).unwrap().refresh;
        assert_ne!(refresh_of(&other_epoch, &n, &r0), a.refresh);
        assert_ne!(refresh_of(&key(), &n, &r0), a.refresh);
        assert_ne!(refresh_of(&k, &[4u8; 32], &r0), a.refresh);
        assert_ne!(refresh_of(&k, &n, &random_token()), a.refresh);
    }

    #[test]
    fn derivation_needs_a_43_byte_token() {
        let k = key();
        let n = [1u8; 32];
        let plus = format!("{}+", "a".repeat(42));
        for bad in ["", "short", &"a".repeat(42), &"a".repeat(44), plus.as_str()] {
            assert!(k.derive_successor(&n, bad).is_none(), "{bad:?}");
        }
        assert!(k.derive_successor(&n, &"a".repeat(43)).is_some());
    }

    #[test]
    fn ip_mac_is_keyed_and_compares_in_constant_time_helper() {
        let k = key();
        assert_eq!(k.ip_mac("1.2.3.4"), k.ip_mac("1.2.3.4"));
        assert_ne!(k.ip_mac("1.2.3.4"), k.ip_mac("1.2.3.5"));
        assert_ne!(k.ip_mac("1.2.3.4"), key().ip_mac("1.2.3.4"));
        assert!(ct_eq(&k.ip_mac("a"), &k.ip_mac("a")));
        assert!(!ct_eq(&k.ip_mac("a"), &k.ip_mac("b")));
        assert!(!ct_eq(b"ab", b"abc"));
    }

    #[test]
    fn key_ring_holds_two_keys_and_drops_old_ones() {
        let ring = EpochKeyRing::new(std::time::Duration::from_secs(3600));
        let first = ring.current();
        assert!(first.epoch() >= 0);
        assert!(ring.get(first.epoch()).is_some());
        ring.force_rotate();
        let second = ring.current();
        assert_ne!(first.epoch(), second.epoch());
        assert!(ring.get(first.epoch()).is_some(), "previous key stays");
        assert!(ring.get(second.epoch()).is_some());
        ring.force_rotate();
        assert!(
            ring.get(first.epoch()).is_none(),
            "dropped after two rotations"
        );
        let third = ring.current();
        ring.reset();
        assert!(ring.get(second.epoch()).is_none() && ring.get(third.epoch()).is_none());
        assert_eq!(format!("{first:?}"), "EpochKey(<redacted>)");
    }

    /// F-74: whatever the timer granularity, no key is usable or held later than 2G after it was
    /// drawn (plus one tick for the idle erase).
    #[test]
    fn key_lifetime_is_bounded_by_two_periods_from_its_draw() {
        use std::time::Duration;
        let g = Duration::from_secs(30);
        let ring = EpochKeyRing::new(g);
        let t0 = std::time::Instant::now();
        let first = ring.current().epoch();
        // A late demotion (the timer fired at 1.9 G) must not extend the key's life.
        ring.tick_at(t0 + g.mul_f64(1.9));
        assert!(ring.get_at(first, t0 + g.mul_f64(1.9)).is_some());
        assert!(ring.get_at(first, t0 + g.mul_f64(1.99)).is_some());
        assert!(ring.get_at(first, t0 + g * 2).is_none(), "gone at 2G");
        // Idle: the tick erases the key at 2G + one tick interval at the latest.
        let ring = EpochKeyRing::new(g);
        let t0 = std::time::Instant::now();
        let first = ring.current().epoch();
        let tick = tick_every(30);
        assert_eq!(tick, Duration::from_secs(5));
        let mut t = Duration::ZERO;
        let mut gone_at = None;
        while t <= g * 3 {
            ring.tick_at(t0 + t);
            if gone_at.is_none() && !ring.holds(first) {
                gone_at = Some(t);
            }
            t += tick;
        }
        let gone_at = gone_at.expect("dropped");
        assert!(gone_at >= g * 2 && gone_at <= g * 2 + tick, "{gone_at:?}");
        assert_eq!(tick_every(0), Duration::from_secs(1));
        assert_eq!(tick_every(3), Duration::from_secs(1));
        assert_eq!(tick_every(600), Duration::from_secs(5));
    }

    #[test]
    fn key_ring_rotates_lazily_by_time() {
        let ring = EpochKeyRing::new(std::time::Duration::from_millis(40));
        let first = ring.current().epoch();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let second = ring.current().epoch();
        assert_ne!(first, second);
        assert!(ring.get(first).is_some());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(ring.get(first).is_none() && ring.get(second).is_none());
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
