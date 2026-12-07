//! ADR-0018 phase 1a: what a listener does with a message, and the catch-up steps 1 to 3.
//!
//! [`Handlers`] is the seam between the listener (transport) and the delivery code: the listener
//! dispatches decoded messages to it, a handler's database error is a loss (RE-12), and phase 1b
//! plugs the producers in without touching the transport. [`StateHandlers`] is the production
//! implementation over an [`AppState`] (hub and main pool). Every handler re-reads the deciding
//! facts from the tables; a payload is only a hint (Security considerations): a spoofed `rf`
//! can only close a socket whose family the database says is gone, a spoofed `hl`, `cq` or `in`
//! can only repeat something recent to its rightful recipient.
//!
//! Timestamps: `window_start_us` is database time as microseconds since the Unix epoch (the
//! cluster's `t_lost`, RE-14). The `bigint` ms columns (`highlights.created_at`,
//! `clips.quarantined_at`) are written from instance clocks, so they are compared in ms with
//! the instance's own clock and the 60 s margin covers the skew.

use crate::state::{AppState, now_ms};
use async_trait::async_trait;
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::UserId;
use csl_contracts::realtime::ServerMessage;
use csl_contracts::telemetry::TelemetryEvent;
use sqlx::Row;
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Catch-up window margin (Decision 2, step 2): the time between the outbox insert and the
/// commit, and identity values that commit out of order across servers.
pub const CATCH_UP_MARGIN_US: i64 = 60_000_000;
/// `hl` horizon (`bigint` ms, RE-14): older highlights are never pushed by a notification.
pub const HIGHLIGHT_HORIZON_MS: i64 = 300_000;
/// `cq` horizon (`bigint` ms, RE-14).
pub const QUARANTINE_HORIZON_MS: i64 = 600_000;
/// How long processed outbox ids are remembered (the outbox lifetime).
pub const PROCESSED_TTL: Duration = Duration::from_secs(600);

/// Step 1 and the `rf` handler: which of these families are still alive. `family_alive`'s
/// predicate (`realtime.rs`): not revoked and not past its lifetime; a missing row is not
/// returned, so it counts as revoked (account deletion removes families by cascade).
pub const ALIVE_FAMILIES_SQL: &str = "SELECT id FROM token_families
      WHERE id = ANY($1::uuid[]) AND revoked_at IS NULL AND expires_at > $2::bigint";

/// Step 2: the ids of the outbox rows of the window, read through
/// `realtime_outbox_created_idx` (RE-23). `$1` is the **already subtracted** cutoff in
/// microseconds since the epoch, a bound parameter: the planner can use `to_timestamp($1)`
/// (stable) as an index bound, whereas an inline `clock_timestamp()` (volatile) would force a
/// sequential scan (T2.87).
pub const OUTBOX_WINDOW_SQL: &str = "SELECT id FROM realtime_outbox
      WHERE created_at >= to_timestamp(($1::bigint)::float8 / 1000000.0) ORDER BY id";

/// Step 3: recent highlights that may still need a push, read through the partial index
/// `highlights_push_created_idx` (RE-23). `delivered` rows are included on purpose (another
/// instance may have delivered to the same user's socket there; the desktop drops repeats).
pub const HIGHLIGHT_WINDOW_SQL: &str =
    "SELECT id, user_id, body, status, created_at FROM highlights
      WHERE status IN ('detected', 'delivered') AND created_at >= $1::bigint
        AND user_id = ANY($2::uuid[]) ORDER BY created_at";

const OUTBOX_ROW_SQL: &str = "SELECT server_id, secret_epoch, seqs, touched, ended, event_matches,
             created_at > clock_timestamp() - interval '10 minutes' AS fresh
      FROM realtime_outbox WHERE id = $1";

/// What the listener calls. Errors are database errors and count as a loss (RE-12).
#[async_trait]
pub trait Handlers: Send + Sync + 'static {
    /// `rf`: close every local socket whose family is in `families` and is not alive.
    async fn rf(&self, families: &[Uuid]) -> Result<(), sqlx::Error>;
    /// `hl`: deliver the highlight `highlight` to its owner's local sockets.
    async fn hl(&self, highlight: Uuid) -> Result<(), sqlx::Error>;
    /// `cq`: tell the owner's local sockets that the clip was quarantined.
    async fn cq(&self, clip: Uuid) -> Result<(), sqlx::Error>;
    /// `in`: run the realtime fan-out of outbox row `outbox` against the local hub.
    async fn inbound(&self, outbox: i64) -> Result<(), sqlx::Error>;
    /// Catch-up step 1: verify the families of all local sockets, close the dead ones.
    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error>;
    /// Catch-up step 2: process outbox rows with `created_at >= window_start - 60 s`.
    async fn catch_up_outbox(&self, window_start_us: i64) -> Result<(), sqlx::Error>;
    /// Catch-up step 3: deliver recent `detected` and `delivered` highlights of local users.
    async fn catch_up_highlights(&self, window_start_us: i64) -> Result<(), sqlx::Error>;
    /// Catch-up step 4 (task 14): the engine leader feeds every server's outbox rows above its
    /// watermark. Default: nothing (not the engine leader, or no engine).
    async fn catch_up_engine(&self) -> Result<(), sqlx::Error> {
        Ok(())
    }
    /// Listener outage (RE-6, task 17): tell the local sockets `Goodbye { server_shutdown }`
    /// so their clients reconnect to a ready instance; the instance keeps serving. Returns the
    /// number of sockets signalled. Default: nothing to close.
    async fn listener_outage(&self) -> usize {
        0
    }
}

/// Production handlers over an [`AppState`].
pub struct StateHandlers {
    state: AppState,
    /// Outbox ids already fanned out here, kept for the outbox lifetime (Decision 2).
    processed: Mutex<HashMap<i64, Instant>>,
    /// The catch-up window margin in microseconds ([`CATCH_UP_MARGIN_US`] unless a test scales
    /// it down).
    margin_us: i64,
    /// Task 21: the delivered-here set, pairs (highlight id, local connection id) with the time
    /// the hub accepted the push. In memory like `processed`: a restart loses it and the
    /// resulting re-send is harmless (the desktop drops repeats).
    delivered: Mutex<HashMap<(Uuid, u64), Instant>>,
    delivered_ttl: Duration,
    /// When the delivered-here set was last pruned by the delivery path (R105-11).
    last_prune: Mutex<Instant>,
}

/// Entries of the delivered-here set live this long (task 21): a little longer than the 5 min
/// age limit of both delivery paths, so an expired entry never causes a re-send.
pub const DELIVERED_TTL: Duration = Duration::from_secs(6 * 60);

impl StateHandlers {
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            processed: Mutex::new(HashMap::new()),
            margin_us: CATCH_UP_MARGIN_US,
            delivered: Mutex::new(HashMap::new()),
            delivered_ttl: DELIVERED_TTL,
            last_prune: Mutex::new(Instant::now()),
        }
    }

    /// Use another lifetime for delivered-here entries (tests scale the 6 min down).
    #[must_use]
    pub fn with_delivered_ttl(mut self, ttl: Duration) -> Self {
        self.delivered_ttl = ttl;
        self
    }

    /// Drop the entries older than the lifetime at `now` and those of connections that are
    /// gone. `now` is injected so a test crosses the 6 min without waiting for it.
    pub fn prune_delivered_at(&self, now: Instant) {
        let open = self.state.hub.connection_ids();
        let ttl = self.delivered_ttl;
        self.delivered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(_, conn), at| {
                open.contains(conn) && now.saturating_duration_since(*at) < ttl
            });
    }

    /// The delivery path's prune (R105-11): at most once per `min(ttl / 4, 10 s)` instead of a
    /// scan of the whole map (and of the hub's connection set) per delivery. An entry that
    /// outlives its TTL by that much is harmless: the TTL already exceeds the 5 min age limit.
    fn maybe_prune_delivered(&self, now: Instant) {
        let every = (self.delivered_ttl / 4).min(Duration::from_secs(10));
        {
            let mut last = self.last_prune.lock().unwrap_or_else(|p| p.into_inner());
            if now.saturating_duration_since(*last) < every {
                return;
            }
            *last = now;
        }
        self.prune_delivered_at(now);
    }

    /// Entries in the delivered-here set after dropping expired ones and those of closed
    /// connections.
    pub fn delivered_len(&self) -> usize {
        self.prune_delivered_at(Instant::now());
        self.delivered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Use another catch-up window margin (tests scale the 60 s down; production keeps the
    /// ADR's value).
    #[must_use]
    pub fn with_catch_up_margin(mut self, margin: Duration) -> Self {
        self.margin_us = i64::try_from(margin.as_micros()).unwrap_or(CATCH_UP_MARGIN_US);
        self
    }

    fn has_sockets(&self) -> bool {
        !self.state.hub.connected_users().is_empty()
    }

    fn is_processed(&self, id: i64) -> bool {
        self.processed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&id)
    }

    fn mark_processed(&self, id: i64) {
        let mut m = self.processed.lock().unwrap_or_else(|p| p.into_inner());
        m.retain(|_, at| at.elapsed() < PROCESSED_TTL);
        m.insert(id, Instant::now());
    }

    /// Close the local sockets among `families` whose family is not alive.
    async fn close_dead(&self, families: &[Uuid]) -> Result<(), sqlx::Error> {
        if families.is_empty() {
            return Ok(());
        }
        let alive: Vec<Uuid> = sqlx::query_scalar(ALIVE_FAMILIES_SQL)
            .bind(families)
            .bind(now_ms())
            .fetch_all(&self.state.db)
            .await?;
        let dead: Vec<Uuid> = families
            .iter()
            .copied()
            .filter(|f| !alive.contains(f))
            .collect();
        if !dead.is_empty() {
            let n = self.state.hub.revoke_families(&dead);
            tracing::info!(
                families = dead.len(),
                sockets = n,
                "cluster: closed revoked sockets"
            );
        }
        Ok(())
    }

    /// Load an outbox row and run today's `publish_inner` for it on the local hub.
    /// `enforce_horizon`: outside catch-up, ignore rows older than 10 min (RE-15).
    async fn fan_out(&self, outbox: i64, enforce_horizon: bool) -> Result<(), sqlx::Error> {
        let Some(row) = sqlx::query(OUTBOX_ROW_SQL)
            .bind(outbox)
            .fetch_optional(&self.state.db)
            .await?
        else {
            return Ok(()); // pruned (or never existed): nothing to deliver
        };
        if enforce_horizon && !row.try_get::<bool, _>("fresh")? {
            return Ok(());
        }
        let server: Uuid = row.try_get("server_id")?;
        let epoch: i32 = row.try_get("secret_epoch")?;
        let seqs: Vec<i64> = row.try_get("seqs")?;
        let touched: Vec<Uuid> = row.try_get("touched")?;
        let ended: serde_json::Value = row.try_get("ended")?;

        // The resolved match id of each event comes from the outbox row, never from
        // `telemetry_events.match_id` (T2.93: the two are not provably equal).
        let matches: Option<Vec<Option<Uuid>>> = row.try_get("event_matches")?;
        let by_seq: HashMap<i64, Option<Uuid>> = matches
            .map(|m| seqs.iter().copied().zip(m).collect())
            .unwrap_or_default();
        let rows = sqlx::query(
            "SELECT payload, seq FROM telemetry_events
              WHERE server_id = $1 AND secret_epoch = $2 AND seq = ANY($3) ORDER BY seq",
        )
        .bind(server)
        .bind(epoch)
        .bind(&seqs)
        .fetch_all(&self.state.db)
        .await?;
        let mut outcome = crate::telemetry::IngestOutcome::default();
        for r in rows {
            let payload: serde_json::Value = r.try_get("payload")?;
            let Ok(ev) = serde_json::from_value::<TelemetryEvent>(payload) else {
                continue;
            };
            let seq: i64 = r.try_get("seq")?;
            outcome
                .event_matches
                .push(by_seq.get(&seq).copied().flatten());
            outcome.accepted.push(ev);
        }
        outcome.touched = touched.into_iter().collect::<BTreeSet<_>>();
        outcome.ended = parse_ended(&ended);
        crate::realtime::publish_inner(&self.state, &outcome).await?;
        self.mark_processed(outbox);
        Ok(())
    }

    /// Deliver one highlight row to the owner's local connections that have not had it from
    /// this instance (task 21), and mark it `delivered` only if a connection accepted it. A
    /// pair (highlight, connection) is recorded only when the hub accepted the message, so a
    /// repeat from a later catch-up run, a spoofed `hl` or a spoofed `hb` with a large `c` sends
    /// nothing and runs no `UPDATE`. A connection that opens later has no pair and still gets
    /// the highlight from the next run.
    async fn deliver_highlight(
        &self,
        id: Uuid,
        user: Option<Uuid>,
        body: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let Some(user) = user else { return Ok(()) };
        if !self.state.hub.is_connected(UserId(user)) {
            return Ok(());
        }
        self.maybe_prune_delivered(Instant::now());
        let Ok(highlight) = serde_json::from_value::<Highlight>(body) else {
            tracing::warn!(highlight = %id, "cluster: highlight body does not decode; not pushed");
            return Ok(());
        };
        let seen = |conn: u64| {
            self.delivered
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(&(id, conn))
        };
        let sent = self.state.hub.send_unseen(
            UserId(user),
            &ServerMessage::HighlightDetected { highlight },
            &seen,
        );
        if sent.is_empty() {
            return Ok(());
        }
        {
            let now = Instant::now();
            let mut d = self.delivered.lock().unwrap_or_else(|p| p.into_inner());
            for conn in sent {
                d.insert((id, conn), now);
            }
        }
        sqlx::query(
            "UPDATE highlights SET status = 'delivered' WHERE id = $1 AND status = 'detected'",
        )
        .bind(id)
        .execute(&self.state.db)
        .await?;
        Ok(())
    }
}

/// `ended` of an outbox row: a JSON array of `[match id, winner team key or null]`.
fn parse_ended(v: &serde_json::Value) -> Vec<(Uuid, Option<String>)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let a = e.as_array()?;
            let id = a.first()?.as_str()?.parse().ok()?;
            let winner = a.get(1).and_then(|w| w.as_str()).map(str::to_owned);
            Some((id, winner))
        })
        .collect()
}

#[async_trait]
impl Handlers for StateHandlers {
    async fn rf(&self, families: &[Uuid]) -> Result<(), sqlx::Error> {
        // Only the listed families that a local socket holds matter.
        let local = self.state.hub.local_families();
        let relevant: Vec<Uuid> = families
            .iter()
            .copied()
            .filter(|f| local.contains(f))
            .collect();
        self.close_dead(&relevant).await
    }

    async fn hl(&self, highlight: Uuid) -> Result<(), sqlx::Error> {
        if !self.has_sockets() {
            return Ok(());
        }
        let Some(r) =
            sqlx::query("SELECT user_id, body, status, created_at FROM highlights WHERE id = $1")
                .bind(highlight)
                .fetch_optional(&self.state.db)
                .await?
        else {
            return Ok(());
        };
        let status: String = r.try_get("status")?;
        let created: i64 = r.try_get("created_at")?;
        if !matches!(status.as_str(), "detected" | "delivered")
            || created <= now_ms() - HIGHLIGHT_HORIZON_MS
        {
            return Ok(());
        }
        self.deliver_highlight(highlight, r.try_get("user_id")?, r.try_get("body")?)
            .await
    }

    async fn cq(&self, clip: Uuid) -> Result<(), sqlx::Error> {
        if !self.has_sockets() {
            return Ok(());
        }
        let Some(r) = sqlx::query("SELECT owner_id, quarantined_at FROM clips WHERE id = $1")
            .bind(clip)
            .fetch_optional(&self.state.db)
            .await?
        else {
            return Ok(());
        };
        let owner: Uuid = r.try_get("owner_id")?;
        let at: Option<i64> = r.try_get("quarantined_at")?;
        if at.is_none_or(|at| at <= now_ms() - QUARANTINE_HORIZON_MS) {
            return Ok(());
        }
        self.state.hub.send(
            UserId(owner),
            &ServerMessage::ClipQuarantined {
                clip_id: csl_contracts::ids::ClipId(clip),
                reason: crate::verifier::REASON_SHA256_MISMATCH.into(),
            },
        );
        Ok(())
    }

    async fn inbound(&self, outbox: i64) -> Result<(), sqlx::Error> {
        // The engine leader feeds its engines from every `in`, sockets or not (task 14).
        if let Some(engine) = self.state.engine() {
            engine.on_in(outbox).await?;
        }
        if !self.has_sockets() || self.is_processed(outbox) {
            return Ok(());
        }
        self.fan_out(outbox, true).await
    }

    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error> {
        let local = self.state.hub.local_families();
        self.close_dead(&local).await
    }

    async fn catch_up_outbox(&self, window_start_us: i64) -> Result<(), sqlx::Error> {
        if !self.has_sockets() {
            return Ok(());
        }
        // Select only the ids of the window, drop the processed ones, load only the new rows.
        let ids: Vec<i64> = sqlx::query_scalar(OUTBOX_WINDOW_SQL)
            .bind(window_start_us - self.margin_us)
            .fetch_all(&self.state.db)
            .await?;
        for id in ids {
            if !self.is_processed(id) {
                self.fan_out(id, false).await?;
            }
        }
        Ok(())
    }

    async fn catch_up_engine(&self) -> Result<(), sqlx::Error> {
        if let Some(engine) = self.state.engine() {
            engine.feed_all().await?;
        }
        Ok(())
    }

    async fn listener_outage(&self) -> usize {
        self.state.hub.goodbye_all_keep_serving()
    }

    async fn catch_up_highlights(&self, window_start_us: i64) -> Result<(), sqlx::Error> {
        let users: Vec<Uuid> = self
            .state
            .hub
            .connected_users()
            .into_iter()
            .map(|u| u.0)
            .collect();
        if users.is_empty() {
            return Ok(());
        }
        let bound =
            ((window_start_us - self.margin_us) / 1000).max(now_ms() - HIGHLIGHT_HORIZON_MS);
        let rows = sqlx::query(HIGHLIGHT_WINDOW_SQL)
            .bind(bound)
            .bind(&users)
            .fetch_all(&self.state.db)
            .await?;
        for r in rows {
            self.deliver_highlight(r.try_get("id")?, r.try_get("user_id")?, r.try_get("body")?)
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ended_decodes_the_outbox_encoding() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let v = serde_json::json!([[a.to_string(), "alpha"], [b.to_string(), null], ["bad", 1]]);
        assert_eq!(
            parse_ended(&v),
            vec![(a, Some("alpha".to_owned())), (b, None)]
        );
        assert!(parse_ended(&serde_json::json!({})).is_empty());
    }
}
