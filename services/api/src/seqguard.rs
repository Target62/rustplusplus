//! PostgreSQL-backed replay guard with the exact semantics of
//! [`csl_telemetry::replay::InMemorySeqGuard`] (ADR-0011, C-9/C-10): per `(server, secret
//! epoch)` a high-water mark plus the set of accepted `seq` values inside
//! [`csl_telemetry::replay::WINDOW`] below it.
//!
//! * `seq > high`: fresh, the mark advances.
//! * `high - seq >= WINDOW`: [`SeqGuardError::TooOld`] (cannot tell whether it was seen).
//! * otherwise: fresh the first time (unique insert), [`SeqOutcome::Duplicate`] afterwards.
//!
//! The synchronous [`csl_telemetry::replay::SeqGuard`] trait cannot run on an async pool without
//! `spawn_blocking`; the backend instead uses this async equivalent **inside the ingest
//! transaction**, so a rolled-back batch never burns its sequence numbers (a retry is then not
//! mistaken for a replay). `FOR UPDATE` on the state row serialises concurrent batches of the
//! same server (one plugin per server, so this is not contended). Parity with the in-memory guard
//! is pinned by a randomized test (`tests/seqguard.rs`).

use csl_contracts::ids::ServerId;
use csl_telemetry::replay::{SeqGuardError, SeqOutcome, WINDOW};
use sqlx::PgConnection;

fn storage(e: sqlx::Error) -> SeqGuardError {
    SeqGuardError::Storage(e.to_string())
}

/// Atomically check and record `seq` for `(server, epoch)` on `conn` (normally a transaction).
pub async fn check_and_record(
    conn: &mut PgConnection,
    server: ServerId,
    epoch: i32,
    seq: u64,
) -> Result<SeqOutcome, SeqGuardError> {
    let seq_i = i64::try_from(seq).map_err(|_| SeqGuardError::Storage("seq exceeds i64".into()))?;
    let mut high: Option<i64> = select_high(conn, server, epoch).await?;
    if high.is_none() {
        sqlx::query(
            "INSERT INTO telemetry_seq_state (server_id, secret_epoch, high) VALUES ($1,$2,$3)
             ON CONFLICT (server_id, secret_epoch) DO NOTHING",
        )
        .bind(server.0)
        .bind(epoch)
        .bind(seq_i)
        .execute(&mut *conn)
        .await
        .map_err(storage)?;
        // We may have lost a race with a concurrent first batch: re-read under the row lock.
        high = select_high(conn, server, epoch).await?;
    }
    let high = high.ok_or_else(|| SeqGuardError::Storage("seq state row vanished".into()))?;

    if seq_i > high {
        sqlx::query(
            "UPDATE telemetry_seq_state SET high = $3 WHERE server_id = $1 AND secret_epoch = $2",
        )
        .bind(server.0)
        .bind(epoch)
        .bind(seq_i)
        .execute(&mut *conn)
        .await
        .map_err(storage)?;
    } else {
        let off = u64::try_from(high - seq_i).unwrap_or(u64::MAX);
        if off >= WINDOW {
            return Err(SeqGuardError::TooOld {
                seq,
                high: u64::try_from(high).unwrap_or(0),
            });
        }
    }
    let inserted = sqlx::query(
        "INSERT INTO telemetry_seq_seen (server_id, secret_epoch, seq) VALUES ($1,$2,$3)
         ON CONFLICT DO NOTHING",
    )
    .bind(server.0)
    .bind(epoch)
    .bind(seq_i)
    .execute(&mut *conn)
    .await
    .map_err(storage)?
    .rows_affected();
    Ok(if inserted == 1 {
        SeqOutcome::Fresh
    } else {
        SeqOutcome::Duplicate
    })
}

async fn select_high(
    conn: &mut PgConnection,
    server: ServerId,
    epoch: i32,
) -> Result<Option<i64>, SeqGuardError> {
    sqlx::query_scalar(
        "SELECT high FROM telemetry_seq_state WHERE server_id = $1 AND secret_epoch = $2 FOR UPDATE",
    )
    .bind(server.0)
    .bind(epoch)
    .fetch_optional(conn)
    .await
    .map_err(storage)
}

/// Drop recorded sequence numbers that fell out of the window (they can never be accepted
/// again: anything that old is `TooOld`). Returns the number of deleted rows.
pub async fn prune(db: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    let window = i64::try_from(WINDOW).unwrap_or(1024);
    Ok(sqlx::query(
        "DELETE FROM telemetry_seq_seen s USING telemetry_seq_state st
         WHERE s.server_id = st.server_id AND s.secret_epoch = st.secret_epoch
           AND s.seq <= st.high - $1",
    )
    .bind(window)
    .execute(db)
    .await?
    .rows_affected())
}
