//! T2.98: `Bus::transact_owned` never returns a connection inside an open transaction to the
//! pool (R97-01), in `single` and `postgres` mode, however the `BusTx` is abandoned:
//! cancellation at an await point in the body, cancellation while `COMMIT` is in flight is
//! covered by the same guard, a body error, a panic, and cancellation during the `54000`
//! re-run. Also R97-02 positive case: a body that did send is still re-run.
mod common;

use common::*;
use csl_api::cluster::Bus;
use csl_api::cluster::bus::Message;
use csl_api::config::ClusterMode;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use uuid::Uuid;

/// The next borrower of a one-connection pool must be idle (no transaction, no locks).
async fn assert_next_borrower_idle(pool: &PgPool, what: &str) {
    let mut c = tokio::time::timeout(Duration::from_secs(10), pool.acquire())
        .await
        .expect("acquire timed out")
        .unwrap();
    // Simple protocol: one message, so in autocommit `xact_start == statement_timestamp()`.
    let in_tx: bool = {
        use sqlx::Row;
        sqlx::raw_sql(
            "SELECT xact_start < statement_timestamp() FROM pg_stat_activity
              WHERE pid = pg_backend_pid()",
        )
        .fetch_one(&mut *c)
        .await
        .unwrap()
        .get(0)
    };
    assert!(
        !in_tx,
        "{what}: the pooled connection was inside a transaction"
    );
    let row: i32 = sqlx::query_scalar("SELECT v FROM t298 WHERE id = 1 FOR UPDATE NOWAIT")
        .fetch_one(&mut *c)
        .await
        .unwrap_or_else(|e| panic!("{what}: row still locked: {e}"));
    assert_eq!(row, 0, "{what}: the abandoned write is visible");
}

async fn setup(app: &TestApp) -> PgPool {
    sqlx::query("CREATE TABLE t298 (id int PRIMARY KEY, v int NOT NULL)")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO t298 VALUES (1, 0)")
        .execute(&app.db)
        .await
        .unwrap();
    PgPoolOptions::new()
        .max_connections(1)
        .connect(&app.cfg.database_url)
        .await
        .unwrap()
}

async fn abandon_cases(bus: &Bus, pool: &PgPool) {
    // 1. Cancelled while the body awaits something that never completes.
    let r = tokio::time::timeout(
        Duration::from_millis(300),
        bus.transact_owned(pool, |mut tx| async move {
            let r = sqlx::query("UPDATE t298 SET v = 1 WHERE id = 1")
                .execute(tx.conn())
                .await
                .map(|_| ());
            std::future::pending::<()>().await;
            (tx, r)
        }),
    )
    .await;
    assert!(r.is_err());
    assert_next_borrower_idle(pool, "cancelled body").await;

    // 2. Body error: rolled back, connection reusable.
    let r: Result<(), sqlx::Error> = bus
        .transact_owned(pool, |mut tx| async move {
            let r = sqlx::query("UPDATE t298 SET v = 2 WHERE id = 1")
                .execute(tx.conn())
                .await
                .map(|_| ());
            let r = r.and(Err(sqlx::Error::RowNotFound));
            (tx, r)
        })
        .await;
    assert!(matches!(r, Err(sqlx::Error::RowNotFound)));
    assert_next_borrower_idle(pool, "body error").await;

    // 3. Panic in the body (the spawned task unwinds, dropping the BusTx).
    let (b2, p2) = (bus.clone(), pool.clone());
    let h = tokio::spawn(async move {
        let _: Result<(), sqlx::Error> = b2
            .transact_owned(&p2, |mut tx| async move {
                let _ = sqlx::query("UPDATE t298 SET v = 3 WHERE id = 1")
                    .execute(tx.conn())
                    .await;
                if true {
                    panic!("test: body panic");
                }
                (tx, Ok(()))
            })
            .await;
    });
    assert!(h.await.unwrap_err().is_panic());
    assert_next_borrower_idle(pool, "body panic").await;

    // 4. Aborted task (the handler future dropped by hyper / the timeout layer) at once.
    let (b3, p3) = (bus.clone(), pool.clone());
    let h = tokio::spawn(async move {
        let _: Result<(), sqlx::Error> = b3
            .transact_owned(&p3, |mut tx| async move {
                let r = sqlx::query("UPDATE t298 SET v = 4 WHERE id = 1")
                    .execute(tx.conn())
                    .await
                    .map(|_| ());
                tokio::time::sleep(Duration::from_secs(60)).await;
                (tx, r)
            })
            .await;
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.abort();
    let _ = h.await;
    assert_next_borrower_idle(pool, "aborted task").await;
}

#[tokio::test]
async fn t298_a_cancelled_transact_owned_leaves_the_next_connection_idle_single() {
    let app = TestApp::spawn().await;
    assert!(!app.state.bus.is_cluster());
    let pool = setup(&app).await;
    abandon_cases(&app.state.bus, &pool).await;
}

#[tokio::test]
async fn t298_a_cancelled_transact_owned_leaves_the_next_connection_idle_postgres() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let pool = setup(&app).await;
    let bus = Bus::postgres(Uuid::new_v4());
    abandon_cases(&bus, &pool).await;
}

/// Cancellation during the `54000` re-run (second run) also leaves the connection idle, and a
/// body that did send is still re-run once (R97-02 positive case).
#[tokio::test]
async fn t298_cancel_during_the_rerun_and_rerun_after_a_send() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    for sql in [
        "CREATE TABLE test_notify_arm (id int)",
        "CREATE FUNCTION test_fail_54000() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE EXCEPTION 'test: too many notifications in the NOTIFY queue'
                   USING ERRCODE = '54000'; END $$",
        "CREATE CONSTRAINT TRIGGER test_arm_54000 AFTER INSERT ON test_notify_arm
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_fail_54000()",
    ] {
        sqlx::query(sql).execute(&app.db).await.unwrap();
    }
    let pool = setup(&app).await;
    let bus = Bus::postgres(Uuid::new_v4());
    let runs = Arc::new(AtomicU32::new(0));
    let r = tokio::time::timeout(
        Duration::from_millis(800),
        bus.transact_owned(&pool, |mut tx| {
            let runs = runs.clone();
            async move {
                let k = runs.fetch_add(1, Ordering::SeqCst);
                if k == 0 {
                    let r = sqlx::query("INSERT INTO test_notify_arm VALUES (1)")
                        .execute(tx.conn())
                        .await
                        .map(|_| ());
                    let r = match r {
                        Ok(()) => {
                            tx.send(Message::Rf {
                                families: vec![Uuid::new_v4()],
                            })
                            .await
                        }
                        e => e,
                    };
                    (tx, r)
                } else {
                    let r = sqlx::query("UPDATE t298 SET v = 5 WHERE id = 1")
                        .execute(tx.conn())
                        .await
                        .map(|_| ());
                    std::future::pending::<()>().await;
                    (tx, r)
                }
            }
        }),
    )
    .await;
    assert!(r.is_err(), "cancelled during the re-run");
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "the body that sent was re-run"
    );
    assert_eq!(bus.pg().unwrap().stats().full_queue_reruns(), 1);
    assert_next_borrower_idle(&pool, "cancelled re-run").await;
}
