//! One-call request verification for the backend's `POST /v1/telemetry/batch` handler.
//!
//! The handler passes its raw headers and the **raw, unparsed body bytes** (the signature is
//! computed over the exact bytes the plugin sent, so never re-serialize), a secret lookup, and
//! the current time. On success it gets a validated [`TelemetryBatch`]; replay protection is
//! then applied with [`crate::replay::filter_fresh`].
//!
//! Order of checks (cheapest/least-informative first): body size, header presence/format,
//! secret lookup, signature, JSON decode, structural validation. Parsing never happens before
//! the signature is verified.

use crate::batch::{BatchError, BatchLimits, validate_batch};
use crate::signing::{self, SignatureError};
use csl_contracts::ids::ServerId;
use csl_contracts::telemetry::{HEADER_SERVER, HEADER_SIGNATURE, HEADER_TIMESTAMP, TelemetryBatch};
use std::collections::HashMap;

/// Hard cap on the raw body (500 events x a few hundred bytes is well below this).
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Minimal read-only header access so no HTTP framework is a dependency. Lookup must be
/// case-insensitive (HTTP header names are).
pub trait Headers {
    fn get(&self, name: &str) -> Option<&str>;
}

impl Headers for HashMap<String, String> {
    fn get(&self, name: &str) -> Option<&str> {
        self.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl Headers for [(&str, &str)] {
    fn get(&self, name: &str) -> Option<&str> {
        self.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
    }
}

impl<const N: usize> Headers for [(&str, &str); N] {
    fn get(&self, name: &str) -> Option<&str> {
        Headers::get(self.as_slice(), name)
    }
}

impl Headers for Vec<(String, String)> {
    fn get(&self, name: &str) -> Option<&str> {
        self.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("request body too large")]
    BodyTooLarge,
    #[error("missing header {0}")]
    MissingHeader(&'static str),
    #[error("malformed X-CSL-Server header")]
    BadServerHeader,
    /// Unknown/disabled server. Map to the same HTTP status as a bad signature (401) so server
    /// ids cannot be enumerated.
    #[error("unknown server")]
    UnknownServer,
    #[error("signature: {0}")]
    Signature(#[from] SignatureError),
    #[error("malformed JSON body: {0}")]
    Json(String),
    #[error("invalid batch: {0}")]
    Batch(#[from] BatchError),
}

impl IngestError {
    /// Suggested HTTP status for the handler.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::BodyTooLarge => 413,
            Self::MissingHeader(_) | Self::BadServerHeader | Self::Json(_) | Self::Batch(_) => 400,
            Self::UnknownServer | Self::Signature(_) => 401,
        }
    }
}

/// A batch that passed signature verification and structural validation.
#[derive(Debug)]
pub struct VerifiedBatch {
    pub server_id: ServerId,
    pub batch: TelemetryBatch,
}

/// Verify and decode one telemetry request.
///
/// `secret_lookup(server)` returns every currently acceptable secret for the server (the
/// current one, plus the previous one during a rotation grace period), or `None` if the
/// server is unknown or disabled. `now_ms` is Unix milliseconds.
pub fn verify_request<H, F>(
    headers: &H,
    raw_body: &[u8],
    secret_lookup: F,
    now_ms: i64,
) -> Result<TelemetryBatch, IngestError>
where
    H: Headers + ?Sized,
    F: FnOnce(ServerId) -> Option<Vec<Vec<u8>>>,
{
    verify_request_with(
        headers,
        raw_body,
        secret_lookup,
        now_ms,
        &BatchLimits::default(),
    )
    .map(|v| v.batch)
}

/// As [`verify_request`] with explicit limits, returning the authenticated server id too.
pub fn verify_request_with<H, F>(
    headers: &H,
    raw_body: &[u8],
    secret_lookup: F,
    now_ms: i64,
    limits: &BatchLimits,
) -> Result<VerifiedBatch, IngestError>
where
    H: Headers + ?Sized,
    F: FnOnce(ServerId) -> Option<Vec<Vec<u8>>>,
{
    if raw_body.len() > MAX_BODY_BYTES {
        return Err(IngestError::BodyTooLarge);
    }
    let server_hdr = headers
        .get(HEADER_SERVER)
        .ok_or(IngestError::MissingHeader(HEADER_SERVER))?;
    let ts = headers
        .get(HEADER_TIMESTAMP)
        .ok_or(IngestError::MissingHeader(HEADER_TIMESTAMP))?;
    let sig = headers
        .get(HEADER_SIGNATURE)
        .ok_or(IngestError::MissingHeader(HEADER_SIGNATURE))?;
    let server_id: ServerId = server_hdr
        .trim()
        .parse()
        .map_err(|_| IngestError::BadServerHeader)?;

    let secrets = secret_lookup(server_id)
        .filter(|s| !s.is_empty())
        .ok_or(IngestError::UnknownServer)?;
    let now_s = now_ms.div_euclid(1000);
    let mut last_err = SignatureError::Mismatch;
    let mut ok = false;
    for secret in &secrets {
        match signing::verify(secret, ts, raw_body, sig, now_s) {
            Ok(()) => {
                ok = true;
                break;
            }
            // Structural problems are independent of the secret: fail fast.
            Err(
                e @ (SignatureError::BadTimestamp
                | SignatureError::Skew
                | SignatureError::Malformed),
            ) => {
                return Err(e.into());
            }
            Err(e) => last_err = e,
        }
    }
    if !ok {
        return Err(last_err.into());
    }

    let batch: TelemetryBatch =
        serde_json::from_slice(raw_body).map_err(|e| IngestError::Json(e.to_string()))?;
    validate_batch(&batch, server_id, now_ms, limits)?;
    Ok(VerifiedBatch { server_id, batch })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::PROTOCOL_VERSION;
    use csl_contracts::ids::{EventId, SteamId};
    use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};

    const NOW_MS: i64 = 1_700_000_000_000;
    const SECRET: &[u8] = b"s3cret";

    fn body(server: ServerId) -> Vec<u8> {
        let b = TelemetryBatch {
            protocol: PROTOCOL_VERSION,
            server_id: server,
            plugin_version: "t".into(),
            events: vec![TelemetryEvent {
                event_id: EventId::new(),
                seq: 1,
                occurred_at: NOW_MS - 10,
                match_key: None,
                round: None,
                kind: TelemetryEventKind::PlayerConnected {
                    player: SteamId(76561198000000001),
                    display_name: Some("Zoë 🎯".into()),
                },
            }],
        };
        serde_json::to_vec(&b).unwrap()
    }

    fn headers(server: ServerId, ts: &str, sig: &str) -> HashMap<String, String> {
        HashMap::from([
            ("x-csl-server".to_string(), server.to_string()),
            ("X-CSL-Timestamp".to_string(), ts.to_string()),
            ("X-Csl-Signature".to_string(), sig.to_string()),
        ])
    }

    fn lookup(server: ServerId) -> impl FnOnce(ServerId) -> Option<Vec<Vec<u8>>> {
        move |s| (s == server).then(|| vec![SECRET.to_vec()])
    }

    #[test]
    fn happy_path() {
        let s = ServerId::new();
        let raw = body(s);
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let h = headers(s, "1700000000", &sig);
        let b = verify_request(&h, &raw, lookup(s), NOW_MS).unwrap();
        assert_eq!(b.server_id, s);
        assert_eq!(b.events.len(), 1);
    }

    #[test]
    fn slice_headers_work() {
        let s = ServerId::new();
        let raw = body(s);
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let sid = s.to_string();
        let h = [
            ("X-CSL-Server", sid.as_str()),
            ("X-CSL-Timestamp", "1700000000"),
            ("X-CSL-Signature", sig.as_str()),
        ];
        assert!(verify_request(&h, &raw, lookup(s), NOW_MS).is_ok());
    }

    #[test]
    fn tampered_body_unknown_server_and_missing_headers() {
        let s = ServerId::new();
        let raw = body(s);
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let h = headers(s, "1700000000", &sig);
        let mut tampered = raw.clone();
        tampered.push(b' ');
        let e = verify_request(&h, &tampered, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(
            e,
            IngestError::Signature(SignatureError::Mismatch)
        ));
        assert_eq!(e.http_status(), 401);

        let e = verify_request(&h, &raw, lookup(ServerId::new()), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::UnknownServer));

        let mut h2 = h.clone();
        h2.remove("X-CSL-Timestamp");
        let e = verify_request(&h2, &raw, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::MissingHeader(_)));

        let mut h3 = h.clone();
        h3.insert("x-csl-server".into(), "not-a-uuid".into());
        let e = verify_request(&h3, &raw, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::BadServerHeader));
    }

    #[test]
    fn skew_and_rotation_grace() {
        let s = ServerId::new();
        let raw = body(s);
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let h = headers(s, "1700000000", &sig);
        let e = verify_request(&h, &raw, lookup(s), NOW_MS + 400_000).unwrap_err();
        assert!(matches!(e, IngestError::Signature(SignatureError::Skew)));
        // Old secret still accepted during rotation grace (second in list).
        let both = move |_| Some(vec![b"new".to_vec(), SECRET.to_vec()]);
        assert!(verify_request(&h, &raw, both, NOW_MS).is_ok());
    }

    #[test]
    fn signed_garbage_and_server_mismatch_rejected() {
        let s = ServerId::new();
        let raw = b"not json".to_vec();
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let h = headers(s, "1700000000", &sig);
        let e = verify_request(&h, &raw, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::Json(_)));

        // Body claims a different server than the (authenticated) header.
        let raw = body(ServerId::new());
        let sig = signing::sign(SECRET, "1700000000", &raw);
        let h = headers(s, "1700000000", &sig);
        let e = verify_request(&h, &raw, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::Batch(BatchError::ServerMismatch)));
    }

    #[test]
    fn oversized_body_rejected_before_anything_else() {
        let s = ServerId::new();
        let raw = vec![b' '; MAX_BODY_BYTES + 1];
        let h = headers(s, "1700000000", "v1=00");
        let e = verify_request(&h, &raw, lookup(s), NOW_MS).unwrap_err();
        assert!(matches!(e, IngestError::BodyTooLarge));
        assert_eq!(e.http_status(), 413);
    }
}
