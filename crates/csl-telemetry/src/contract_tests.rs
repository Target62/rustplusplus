//! Cross-language contract checks: signature vectors and the C# plugin's sample payloads.

use crate::batch::{BatchLimits, validate_batch};
use crate::ingest::verify_request;
use crate::signing::{sign, verify};
use csl_contracts::telemetry::TelemetryBatch;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[derive(Deserialize)]
struct Vector {
    name: String,
    secret: String,
    secret_hex: String,
    timestamp: String,
    body: String,
    signature: String,
}

#[derive(Deserialize)]
struct Vectors {
    vectors: Vec<Vector>,
}

#[test]
fn signature_vectors_match() {
    let path = crate_dir().join("testdata/signature_vectors.json");
    let v: Vectors = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(v.vectors.len() >= 8);
    let mut saw_non_ascii = false;
    for c in &v.vectors {
        assert_eq!(hex::encode(c.secret.as_bytes()), c.secret_hex, "{}", c.name);
        saw_non_ascii |= !c.body.is_ascii() || !c.secret.is_ascii();
        let got = sign(c.secret.as_bytes(), &c.timestamp, c.body.as_bytes());
        assert_eq!(got, c.signature, "vector {}", c.name);
        let ts: i64 = c.timestamp.parse().unwrap();
        assert_eq!(
            verify(
                c.secret.as_bytes(),
                &c.timestamp,
                c.body.as_bytes(),
                &c.signature,
                ts
            ),
            Ok(()),
            "vector {}",
            c.name
        );
    }
    assert!(saw_non_ascii, "vectors must include unicode");
}

#[derive(Deserialize)]
struct SampleHeaders {
    #[serde(rename = "X-CSL-Server")]
    server: String,
    #[serde(rename = "X-CSL-Timestamp")]
    timestamp: String,
    #[serde(rename = "X-CSL-Signature")]
    signature: String,
    secret: String,
}

fn samples_dir() -> PathBuf {
    crate_dir().join("../../plugins/oxide-csl-telemetry/samples")
}

fn sample_batches(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.ends_with(".json") && !n.ends_with(".headers.json")
        })
        .collect();
    v.sort();
    v
}

/// Every sample must deserialize into the shared contract, re-serialize to an equal value,
/// pass structural validation, and (with its headers file) pass full `verify_request`.
#[test]
fn plugin_samples_conform_to_contract_and_signature() {
    let files = sample_batches(&samples_dir());
    assert!(files.len() >= 4, "expected sample batches, found {files:?}");
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        // The signature covers the file without its single trailing newline.
        let body = text.strip_suffix('\n').unwrap_or(&text);
        let name = f.file_name().unwrap().to_string_lossy().to_string();

        let batch: TelemetryBatch =
            serde_json::from_str(body).unwrap_or_else(|e| panic!("{name}: {e}"));
        // Nothing may be silently dropped: re-serialized form equals the sample (null-tolerant).
        let original: serde_json::Value = serde_json::from_str(body).unwrap();
        let again = serde_json::to_value(&batch).unwrap();
        assert_eq!(
            strip_nulls(original),
            strip_nulls(again),
            "{name} round trip"
        );

        let hdr_path = f.with_extension("headers.json");
        let hdr: SampleHeaders =
            serde_json::from_str(&std::fs::read_to_string(&hdr_path).unwrap()).unwrap();
        let ts: i64 = hdr.timestamp.parse().unwrap();
        let now_ms = ts * 1000;

        validate_batch(&batch, batch.server_id, now_ms, &BatchLimits::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));

        let headers: HashMap<String, String> = HashMap::from([
            ("X-CSL-Server".into(), hdr.server.clone()),
            ("X-CSL-Timestamp".into(), hdr.timestamp.clone()),
            ("X-CSL-Signature".into(), hdr.signature.clone()),
        ]);
        let secret = hdr.secret.clone().into_bytes();
        let parsed = verify_request(
            &headers,
            body.as_bytes(),
            |_| Some(vec![secret.clone()]),
            now_ms,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(parsed, batch);
    }
}

fn strip_nulls(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(strip_nulls).collect()),
        other => other,
    }
}

/// The samples must exercise every event kind in the contract.
#[test]
fn samples_cover_all_event_kinds() {
    let mut seen = std::collections::HashSet::new();
    for f in sample_batches(&samples_dir()) {
        let b: TelemetryBatch =
            serde_json::from_str(std::fs::read_to_string(f).unwrap().trim_end()).unwrap();
        for e in b.events {
            let v = serde_json::to_value(&e.kind).unwrap();
            seen.insert(v["type"].as_str().unwrap().to_string());
        }
    }
    for k in [
        "match_started",
        "match_ended",
        "round_started",
        "round_ended",
        "player_downed",
        "player_killed",
        "player_revived",
        "team_eliminated",
        "player_connected",
        "player_disconnected",
    ] {
        assert!(seen.contains(k), "no sample covers {k}");
    }
}
