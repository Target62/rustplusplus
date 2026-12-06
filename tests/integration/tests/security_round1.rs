//! Security regression tests, round 1 (Agent 11, `docs/reviews/security-2026-12-round1.md`).
//!
//! Only public APIs of crates the integration package already depends on are used
//! (`csl-telemetry`, `csl-contracts`), so no other crate is modified.
//!
//! * Tests without `#[ignore]` pin controls that were verified OK; they must keep passing.
//! * Tests marked `#[ignore = "SEC-NNN ..."]` reproduce an open finding and FAIL today.
//!   The owning agent removes the `#[ignore]` together with the fix
//!   (run them with `cargo test -p csl-integration-tests --test security_round1 -- --ignored`).

use csl_contracts::ids::{EventId, ServerId, SteamId};
use csl_contracts::telemetry::{
    HEADER_SERVER, HEADER_SIGNATURE, HEADER_TIMESTAMP, MAX_SIGNATURE_SKEW_SECS, TelemetryBatch,
    TelemetryEvent, TelemetryEventKind,
};
use csl_telemetry::directory::{HttpCslDirectory, HttpDirectoryConfig};
use csl_telemetry::ingest::{IngestError, MAX_BODY_BYTES, verify_request};
use csl_telemetry::signing::{SignatureError, sign, verify};

const NOW_S: i64 = 1_800_000_000;
const SECRET: &[u8] = b"per-server-secret-0123456789abcdefghijklmnop";

fn batch_body(server: ServerId, event_ids: &[EventId]) -> Vec<u8> {
    let events = event_ids
        .iter()
        .enumerate()
        .map(|(i, id)| TelemetryEvent {
            event_id: *id,
            seq: i as u64 + 1,
            occurred_at: NOW_S * 1000 - 5_000,
            match_key: Some("m1".into()),
            round: Some(1),
            kind: TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(76_561_198_000_000_001)),
                victim: SteamId(76_561_198_000_000_002),
                weapon: Some("rifle.ak".into()),
                headshot: false,
                distance_m: Some(12.0),
            },
        })
        .collect();
    serde_json::to_vec(&TelemetryBatch {
        protocol: csl_contracts::PROTOCOL_VERSION,
        server_id: server,
        plugin_version: "sec-test".into(),
        events,
    })
    .expect("serialize batch")
}

fn headers(server: ServerId, ts: &str, sig: &str) -> Vec<(String, String)> {
    vec![
        (HEADER_SERVER.to_owned(), server.to_string()),
        (HEADER_TIMESTAMP.to_owned(), ts.to_owned()),
        (HEADER_SIGNATURE.to_owned(), sig.to_owned()),
    ]
}

// ------------------------------------------------------------------ verified-OK controls

/// The MAC covers `"{timestamp}.{raw body}"`: any change to body, timestamp or key fails.
#[test]
fn sec_ok_signature_binds_body_timestamp_and_key() {
    let ts = NOW_S.to_string();
    let body = br#"{"a":1}"#;
    let sig = sign(SECRET, &ts, body);
    assert_eq!(verify(SECRET, &ts, body, &sig, NOW_S), Ok(()));
    assert_eq!(
        verify(SECRET, &ts, br#"{"a":2}"#, &sig, NOW_S),
        Err(SignatureError::Mismatch)
    );
    assert_eq!(
        verify(b"other-secret", &ts, body, &sig, NOW_S),
        Err(SignatureError::Mismatch)
    );
    // Re-signing the same body under a different timestamp is a different MAC.
    let ts2 = (NOW_S + 1).to_string();
    assert_eq!(
        verify(SECRET, &ts2, body, &sig, NOW_S),
        Err(SignatureError::Mismatch)
    );
    // Truncated / over-long / wrong-version signatures are rejected as malformed.
    assert_eq!(
        verify(SECRET, &ts, body, &sig[..sig.len() - 2], NOW_S),
        Err(SignatureError::Malformed)
    );
    assert_eq!(
        verify(SECRET, &ts, body, &format!("{sig}00"), NOW_S),
        Err(SignatureError::Malformed)
    );
    assert_eq!(
        verify(SECRET, &ts, body, &sig.replacen("v1=", "v2=", 1), NOW_S),
        Err(SignatureError::Malformed)
    );
}

/// Replay window: exactly ±MAX_SIGNATURE_SKEW_SECS is accepted, one second more is not.
#[test]
fn sec_ok_skew_window_is_bounded() {
    let body = b"{}";
    for (offset, ok) in [
        (0, true),
        (MAX_SIGNATURE_SKEW_SECS, true),
        (-MAX_SIGNATURE_SKEW_SECS, true),
        (MAX_SIGNATURE_SKEW_SECS + 1, false),
        (-MAX_SIGNATURE_SKEW_SECS - 1, false),
    ] {
        let ts = (NOW_S + offset).to_string();
        let sig = sign(SECRET, &ts, body);
        let r = verify(SECRET, &ts, body, &sig, NOW_S);
        assert_eq!(r.is_ok(), ok, "offset {offset}: {r:?}");
        if !ok {
            assert_eq!(r, Err(SignatureError::Skew));
        }
    }
    // Padded timestamps are rejected (header value must be used verbatim).
    let ts = format!(" {NOW_S}");
    let sig = sign(SECRET, &ts, body);
    assert_eq!(
        verify(SECRET, &ts, body, &sig, NOW_S),
        Err(SignatureError::BadTimestamp)
    );
}

/// The library verifier checks size before anything else, never parses before the MAC is
/// valid, and binds the body's `server_id` to the `X-CSL-Server` header.
#[test]
fn sec_ok_ingest_order_and_server_binding() {
    let server = ServerId::new();
    let ts = NOW_S.to_string();

    // Oversized body: rejected before the secret lookup is even consulted.
    let big = vec![b' '; MAX_BODY_BYTES + 1];
    let h = headers(server, &ts, &sign(SECRET, &ts, &big));
    let r = verify_request(
        &h,
        &big,
        |_| panic!("secret lookup must not run for oversized bodies"),
        NOW_S * 1000,
    );
    assert!(matches!(r, Err(IngestError::BodyTooLarge)), "{r:?}");

    // Unknown server -> 401-class error (no enumeration oracle vs. bad signature).
    let body = batch_body(server, &[EventId::new()]);
    let h = headers(server, &ts, &sign(SECRET, &ts, &body));
    let r = verify_request(&h, &body, |_| None, NOW_S * 1000);
    let e = r.expect_err("unknown server");
    assert_eq!(e.http_status(), 401);
    let r = verify_request(&h, &body, |_| Some(vec![b"wrong".to_vec()]), NOW_S * 1000);
    assert_eq!(r.expect_err("bad key").http_status(), 401);

    // Garbage body with a valid MAC is only parsed after verification and is a 400.
    let garbage = b"not json";
    let h = headers(server, &ts, &sign(SECRET, &ts, garbage));
    let r = verify_request(&h, garbage, |_| Some(vec![SECRET.to_vec()]), NOW_S * 1000);
    assert!(matches!(r, Err(IngestError::Json(_))), "{r:?}");

    // A batch signed with server A's secret but claiming server B in the body is rejected.
    let other = ServerId::new();
    let body = batch_body(other, &[EventId::new()]);
    let h = headers(server, &ts, &sign(SECRET, &ts, &body));
    let r = verify_request(&h, &body, |_| Some(vec![SECRET.to_vec()]), NOW_S * 1000);
    assert_eq!(r.expect_err("server mismatch").http_status(), 400);

    // Duplicate event ids inside one signed batch are rejected by the library validator.
    let id = EventId::new();
    let body = batch_body(server, &[id, id]);
    let h = headers(server, &ts, &sign(SECRET, &ts, &body));
    let r = verify_request(&h, &body, |_| Some(vec![SECRET.to_vec()]), NOW_S * 1000);
    assert_eq!(r.expect_err("duplicate ids").http_status(), 400);
}

// ------------------------------------------------------------------ open findings

/// SEC-015: `signing::verify` computes `(now - ts).abs()` with unchecked arithmetic. A
/// timestamp of `now - 2^63` overflows: debug builds panic inside the request handler,
/// release builds wrap to `i64::MIN` whose `abs()` is negative, so the skew check passes.
/// Expected after the fix: a clean `Err(Skew)` (use `checked_sub` / `abs_diff`).
#[test]
#[ignore = "SEC-015: unchecked skew arithmetic in csl_telemetry::signing::verify (Agent 05)"]
fn sec_015_extreme_timestamp_is_rejected_without_panic() {
    let ts = (NOW_S - i64::MAX - 1).to_string(); // now - 2^63, still a valid i64
    let body = b"{}";
    let sig = sign(SECRET, &ts, body);
    let r = std::panic::catch_unwind(|| verify(SECRET, &ts, body, &sig, NOW_S));
    assert_eq!(
        r.expect("verify must not panic on hostile timestamps"),
        Err(SignatureError::Skew)
    );
}

/// SEC-016: `HttpCslDirectory` accepts a plain `http://` base URL for a non-local host, so
/// the CSL directory bearer key would be sent in clear text. Expected after the fix: `Err`.
#[test]
#[ignore = "SEC-016: HttpCslDirectory must require https for non-loopback hosts (Agent 05)"]
fn sec_016_directory_requires_https() {
    let cfg = HttpDirectoryConfig::new("http://directory.example.org/v1", "key");
    assert!(
        HttpCslDirectory::new(cfg).is_err(),
        "plain-http directory base URL must be refused"
    );
    // Loopback stays allowed for local mocks/tests.
    let cfg = HttpDirectoryConfig::new("http://127.0.0.1:9/v1", "key");
    assert!(HttpCslDirectory::new(cfg).is_ok());
}
