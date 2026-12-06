//! Executable model of the telemetry-ingest contract (`POST /v1/telemetry/batch`).
//!
//! NOT production code and NOT the backend: it is the QA team's reading of API.md, SECURITY.md
//! and the `csl_contracts::telemetry` docs, used to (a) prove the simulator's
//! [`Expectation`](crate::sim::Expectation)s are self-consistent and (b) give backend/E2E tests
//! a precise oracle. Where the written contract is silent, the choice made here is marked
//! `AMBIGUOUS` and is listed in the QA report.

use crate::sim::IngestAck;
use csl_contracts::telemetry::{MAX_BATCH_EVENTS, TelemetryBatch, TelemetryEvent};
use csl_telemetry::signing::{SignatureError, verify};
use std::collections::HashSet;

#[derive(Debug)]
pub struct ReferenceIngest {
    server_secret: Vec<u8>,
    server_id: String,
    seen_event_ids: HashSet<csl_contracts::ids::EventId>,
    max_seq: u64,
    /// Events accepted so far, in acceptance order.
    pub stored: Vec<TelemetryEvent>,
}

impl ReferenceIngest {
    pub fn new(server_id: impl Into<String>, secret: &[u8]) -> Self {
        Self {
            server_secret: secret.to_vec(),
            server_id: server_id.into(),
            seen_event_ids: HashSet::new(),
            max_seq: 0,
            stored: Vec::new(),
        }
    }

    /// Returns `(http_status, json_body)`.
    pub fn handle(
        &mut self,
        now_unix_s: i64,
        server_header: &str,
        timestamp: &str,
        signature: &str,
        body: &[u8],
    ) -> (u16, String) {
        if server_header != self.server_id {
            // AMBIGUOUS: unknown server could be 401 or 403; any 4xx is accepted by tests.
            return (
                401,
                r#"{"code":"unauthorized","message":"unknown server"}"#.into(),
            );
        }
        match verify(&self.server_secret, timestamp, body, signature, now_unix_s) {
            Ok(()) => {}
            Err(SignatureError::Skew | SignatureError::BadTimestamp) => {
                return (
                    401,
                    r#"{"code":"unauthorized","message":"timestamp"}"#.into(),
                );
            }
            Err(_) => {
                return (
                    401,
                    r#"{"code":"unauthorized","message":"signature"}"#.into(),
                );
            }
        }
        let batch: TelemetryBatch = match serde_json::from_slice(body) {
            Ok(b) => b,
            Err(e) => {
                return (
                    400,
                    format!(
                        r#"{{"code":"validation_failed","message":{}}}"#,
                        serde_json::json!(e.to_string())
                    ),
                );
            }
        };
        if batch.server_id.to_string() != server_header {
            return (
                400,
                r#"{"code":"validation_failed","message":"server_id mismatch"}"#.into(),
            );
        }
        if batch.events.len() > MAX_BATCH_EVENTS {
            return (
                413,
                r#"{"code":"too_large","message":"too many events"}"#.into(),
            );
        }
        let (mut accepted, mut duplicates) = (0u32, 0u32);
        for ev in batch.events {
            if self.seen_event_ids.contains(&ev.event_id) {
                duplicates += 1;
            } else if ev.seq <= self.max_seq {
                // AMBIGUOUS: replayed/out-of-order seq is dropped silently (neither accepted
                // nor duplicate). A backend may instead fail the whole request.
            } else {
                self.max_seq = ev.seq;
                self.seen_event_ids.insert(ev.event_id);
                self.stored.push(ev);
                accepted += 1;
            }
        }
        (
            200,
            serde_json::to_string(&IngestAck {
                accepted,
                duplicates,
            })
            // INVARIANT: IngestAck always serializes.
            .expect("ack serializes"),
        )
    }
}
