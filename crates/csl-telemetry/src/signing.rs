//! HMAC-SHA256 request signing for telemetry batches (see `csl_contracts::telemetry`).
//!
//! `X-CSL-Signature: v1=<lowercase hex(HMAC-SHA256(secret, "{timestamp}.{raw_body}"))>`
//! where `timestamp` is the exact `X-CSL-Timestamp` header value (Unix seconds, decimal).

use csl_contracts::telemetry::MAX_SIGNATURE_SKEW_SECS;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const SIGNATURE_VERSION_PREFIX: &str = "v1=";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SignatureError {
    #[error("malformed timestamp header")]
    BadTimestamp,
    #[error("timestamp outside allowed skew")]
    Skew,
    #[error("malformed signature header")]
    Malformed,
    #[error("signature mismatch")]
    Mismatch,
}

fn mac(secret: &[u8], timestamp: &str, body: &[u8]) -> HmacSha256 {
    // INVARIANT: HMAC accepts keys of any length.
    let mut m = HmacSha256::new_from_slice(secret).expect("hmac accepts any key length");
    m.update(timestamp.as_bytes());
    m.update(b".");
    m.update(body);
    m
}

/// Produce the `X-CSL-Signature` header value.
pub fn sign(secret: &[u8], timestamp: &str, body: &[u8]) -> String {
    let tag = mac(secret, timestamp, body).finalize().into_bytes();
    format!("{SIGNATURE_VERSION_PREFIX}{}", hex::encode(tag))
}

/// Verify a signed request. Constant-time comparison; checks skew against `now_unix_s`.
pub fn verify(
    secret: &[u8],
    timestamp: &str,
    body: &[u8],
    signature_header: &str,
    now_unix_s: i64,
) -> Result<(), SignatureError> {
    let ts: i64 = timestamp
        .trim()
        .parse()
        .map_err(|_| SignatureError::BadTimestamp)?;
    // `abs_diff` cannot overflow (SEC-015: `(now - ts).abs()` panicked/wrapped on hostile input).
    if timestamp.trim() != timestamp
        || now_unix_s.abs_diff(ts) > MAX_SIGNATURE_SKEW_SECS.unsigned_abs()
    {
        return Err(if timestamp.trim() != timestamp {
            SignatureError::BadTimestamp
        } else {
            SignatureError::Skew
        });
    }
    let hex_sig = signature_header
        .strip_prefix(SIGNATURE_VERSION_PREFIX)
        .ok_or(SignatureError::Malformed)?;
    let given = hex::decode(hex_sig).map_err(|_| SignatureError::Malformed)?;
    if given.len() != 32 {
        return Err(SignatureError::Malformed);
    }
    let expected = mac(secret, timestamp, body).finalize().into_bytes();
    if bool::from(expected.as_slice().ct_eq(&given)) {
        Ok(())
    } else {
        Err(SignatureError::Mismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_round_trip() {
        let s = sign(b"k", "1700000000", b"{}");
        assert!(s.starts_with("v1="));
        assert_eq!(verify(b"k", "1700000000", b"{}", &s, 1_700_000_100), Ok(()));
    }

    #[test]
    fn rejects_tamper_skew_and_garbage() {
        let s = sign(b"k", "1700000000", b"{}");
        assert_eq!(
            verify(b"k", "1700000000", b"{ }", &s, 1_700_000_000),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(
            verify(b"x", "1700000000", b"{}", &s, 1_700_000_000),
            Err(SignatureError::Mismatch)
        );
        assert_eq!(
            verify(b"k", "1700000000", b"{}", &s, 1_700_000_301),
            Err(SignatureError::Skew)
        );
        assert_eq!(
            verify(b"k", "abc", b"{}", &s, 0),
            Err(SignatureError::BadTimestamp)
        );
        assert_eq!(
            verify(b"k", "1700000000", b"{}", "v2=00", 1_700_000_000),
            Err(SignatureError::Malformed)
        );
        assert_eq!(
            verify(b"k", "1700000000", b"{}", "v1=zz", 1_700_000_000),
            Err(SignatureError::Malformed)
        );
    }

    #[test]
    fn matches_independent_reference() {
        let got = sign(b"test-secret", "1700000000", br#"{"a":1}"#);
        assert_eq!(got, reference());
    }

    /// Computed independently with Python: hmac.new(b"test-secret", b'1700000000.{"a":1}', sha256).
    fn reference() -> String {
        include_str!("../testdata/reference_signature.txt")
            .trim()
            .to_string()
    }
}
