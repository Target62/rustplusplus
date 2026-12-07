//! ADR-0018 phase 1b (T2.93): the commit helper for producers that run inside axum handlers.
//!
//! [`Bus::transact`](super::Bus::transact) (phase 1a) takes an `AsyncFnMut` body. rustc cannot
//! prove `Send` for the future of such a closure when it captures references and is awaited in
//! an axum handler ("implementation of `Send` is not general enough"), and no boxed-future
//! signature avoids it either (the future's lifetime is higher-ranked while its captures are
//! not). [`Bus::transact_owned`] therefore hands the body an **owned** transaction handle
//! ([`BusTx`]) and takes it back: there is no higher-ranked lifetime anywhere, so every body
//! is an ordinary `Send` future. The policy is that of `transact` (RE-9, RE-18):
//!
//! * `single` (local bus): the body runs once, nothing is sent (`BusTx::send*` are no-ops);
//!   the statements on the wire are `BEGIN`, the body's, `COMMIT`, as with `pool.begin()`.
//! * `postgres`: the body runs with notifications enabled. If the `COMMIT` fails with SQLSTATE
//!   `54000` (notification queue full), the whole body runs once more from `BEGIN` on the same
//!   connection with notifications disabled; the re-run is counted and logged at `error`, and
//!   after it commits the RE-18 flag is raised. Any other error, or a second failure, is
//!   returned unchanged and nothing is re-run. A body error rolls back and is returned as is.
//!
//! A body may run twice, so it keeps in-memory side effects out (counters, `hub` calls): the
//! caller does them after the helper returns (ADR review checklist item 15).

use super::bus::{Bus, Envelope, Message, PgBus, is_queue_full};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use uuid::Uuid;

/// An open transaction handed to a [`Bus::transact_owned`] body. It owns the connection and
/// must be returned by the body (`(tx, result)`); the helper commits or rolls back.
pub struct BusTx {
    conn: PoolConnection<Postgres>,
    /// `Some` only when notifications are enabled (the `postgres` bus, first attempt).
    bus: Option<Arc<PgBus>>,
}

impl BusTx {
    /// The transaction's connection, for `sqlx::query(…).execute(tx.conn())`.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.conn
    }

    /// Are notifications enabled (`postgres` mode, not the re-run after a `54000`)?
    pub fn enabled(&self) -> bool {
        self.bus.is_some()
    }

    /// `pg_notify` for `message` inside the transaction. A no-op when notifications are off.
    pub async fn send(&mut self, message: Message) -> Result<(), sqlx::Error> {
        if let Message::Rf { families } = &message
            && families.len() > super::bus::RF_CHUNK
        {
            return self.send_rf(families).await;
        }
        match &self.bus {
            Some(b) => b.send_on(&mut self.conn, &Envelope::new(message)).await,
            None => Ok(()),
        }
    }

    /// `rf` for `families`, chunked at 150 ids per message.
    pub async fn send_rf(&mut self, families: &[Uuid]) -> Result<(), sqlx::Error> {
        let Some(b) = &self.bus else { return Ok(()) };
        for m in Message::rf_chunks(families) {
            b.send_on(&mut self.conn, &Envelope::new(m)).await?;
        }
        Ok(())
    }
}

enum Failure<E> {
    /// The body returned an error (rolled back).
    Body(E),
    /// `BEGIN` failed.
    Begin(sqlx::Error),
    /// `COMMIT` failed.
    Commit(sqlx::Error),
}

/// One `BEGIN` … `COMMIT` run of `body`. Returns the connection for a possible re-run.
async fn run_once<T, E, Fut>(
    mut conn: PoolConnection<Postgres>,
    bus: Option<Arc<PgBus>>,
    body: &mut impl FnMut(BusTx) -> Fut,
) -> (PoolConnection<Postgres>, Result<T, Failure<E>>)
where
    Fut: Future<Output = (BusTx, Result<T, E>)>,
{
    if let Err(e) = sqlx::query("BEGIN").execute(&mut *conn).await {
        conn.close_on_drop();
        return (conn, Err(Failure::Begin(e)));
    }
    let (mut tx, result) = body(BusTx { conn, bus }).await;
    match result {
        Ok(v) => match sqlx::query("COMMIT").execute(&mut *tx.conn).await {
            Ok(_) => (tx.conn, Ok(v)),
            Err(e) => (tx.conn, Err(Failure::Commit(e))),
        },
        Err(e) => {
            // If the rollback itself fails the session state is unknown: never reuse it.
            if sqlx::query("ROLLBACK")
                .execute(&mut *tx.conn)
                .await
                .is_err()
            {
                tx.conn.close_on_drop();
            }
            (tx.conn, Err(Failure::Body(e)))
        }
    }
}

impl Bus {
    /// Run `body` in one transaction and commit it, with the RE-9 re-run (see the module docs).
    ///
    /// `body` is written as `async move |tx| { let r = async { …?; Ok(out) }.await; (tx, r) }`
    /// (an inner block so `?` works, then the handle goes back with the result), or as a call
    /// to an `async fn(tx: BusTx) -> (BusTx, Result<T, E>)`.
    pub async fn transact_owned<T, E, Fut>(
        &self,
        pool: &PgPool,
        mut body: impl FnMut(BusTx) -> Fut,
    ) -> Result<T, E>
    where
        E: From<sqlx::Error>,
        Fut: Future<Output = (BusTx, Result<T, E>)>,
    {
        let enabled = self.pg().cloned();
        let conn = pool.acquire().await?;
        let (conn, first) = run_once(conn, enabled.clone(), &mut body).await;
        match first {
            Ok(v) => Ok(v),
            Err(Failure::Body(e)) => Err(e),
            Err(Failure::Begin(e)) => Err(e.into()),
            Err(Failure::Commit(e)) => match enabled {
                Some(bus) if is_queue_full(&e) => {
                    bus.stats()
                        .full_queue_reruns
                        .fetch_add(1, Ordering::Relaxed);
                    tracing::error!(
                        "notification queue full (54000) at commit; re-running the transaction \
                         without notifications"
                    );
                    // The failed commit rolled the first attempt back entirely.
                    let (_conn, second) = run_once(conn, None, &mut body).await;
                    match second {
                        Ok(v) => {
                            bus.flag_raise();
                            Ok(v)
                        }
                        Err(Failure::Body(e)) => Err(e),
                        Err(Failure::Begin(e) | Failure::Commit(e)) => Err(e.into()),
                    }
                }
                _ => Err(e.into()),
            },
        }
    }
}
