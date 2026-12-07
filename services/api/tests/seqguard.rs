//! The Postgres replay guard must behave exactly like `csl_telemetry::replay::InMemorySeqGuard`
//! (ADR-0011: unseen seq inside the window accepted once, older than the window rejected).
mod common;

use common::*;
use csl_contracts::ids::ServerId;
use csl_telemetry::replay::{InMemorySeqGuard, SeqGuard, SeqGuardError, SeqOutcome, WINDOW};

/// Tiny deterministic generator (no extra dependency).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

async fn pg(app: &TestApp, s: ServerId, epoch: i32, seq: u64) -> Result<SeqOutcome, SeqGuardError> {
    let mut conn = app.db.acquire().await.unwrap();
    csl_api::seqguard::check_and_record(&mut conn, s, epoch, seq).await
}

#[tokio::test]
async fn postgres_guard_matches_the_in_memory_guard() {
    let app = TestApp::spawn().await;
    let mem = InMemorySeqGuard::new();
    let (a, b) = (ServerId::new(), ServerId::new());
    let mut rng = Lcg(42);
    let mut high = [1_000u64, 5_000];
    for step in 0..1_500 {
        let which = (rng.next() % 2) as usize;
        let server = [a, b][which];
        // mostly near the high-water mark (late/duplicate), sometimes far ahead or far behind
        let seq = match rng.next() % 10 {
            0 => {
                high[which] += rng.next() % 3_000;
                high[which]
            }
            1 => high[which].saturating_sub(WINDOW + rng.next() % 50),
            _ => high[which].saturating_sub(rng.next() % (WINDOW + 20)),
        }
        .max(1);
        let expected = mem.check_and_record(server, seq);
        let got = pg(&app, server, 1, seq).await;
        assert_eq!(got, expected, "step {step}: server {which} seq {seq}");
    }
}

#[tokio::test]
async fn epochs_are_independent_and_rollback_does_not_burn_seq() {
    let app = TestApp::spawn().await;
    let s = ServerId::new();
    assert_eq!(pg(&app, s, 1, 7).await, Ok(SeqOutcome::Fresh));
    assert_eq!(pg(&app, s, 1, 7).await, Ok(SeqOutcome::Duplicate));
    // seq restarts after a secret rotation
    assert_eq!(pg(&app, s, 2, 7).await, Ok(SeqOutcome::Fresh));

    // inside a transaction that is rolled back the sequence number stays unused
    let mut tx = app.db.begin().await.unwrap();
    assert_eq!(
        csl_api::seqguard::check_and_record(&mut tx, s, 1, 8).await,
        Ok(SeqOutcome::Fresh)
    );
    tx.rollback().await.unwrap();
    assert_eq!(pg(&app, s, 1, 8).await, Ok(SeqOutcome::Fresh));

    // pruning keeps only the window
    assert_eq!(pg(&app, s, 1, 5_000).await, Ok(SeqOutcome::Fresh));
    let pruned = csl_api::seqguard::prune(&app.db).await.unwrap();
    assert!(pruned >= 2, "{pruned}");
    assert!(matches!(
        pg(&app, s, 1, 7).await,
        Err(SeqGuardError::TooOld { .. })
    ));
}

#[tokio::test]
async fn concurrent_batches_record_each_seq_exactly_once() {
    let app = TestApp::spawn().await;
    let s = ServerId::new();
    let mut tasks = vec![];
    for _ in 0..8 {
        let db = app.db.clone();
        tasks.push(tokio::spawn(async move {
            let mut fresh = 0u32;
            for seq in 1..=40u64 {
                let mut tx = db.begin().await.unwrap();
                if csl_api::seqguard::check_and_record(&mut tx, s, 1, seq)
                    .await
                    .unwrap()
                    == SeqOutcome::Fresh
                {
                    fresh += 1;
                }
                tx.commit().await.unwrap();
            }
            fresh
        }));
    }
    let mut total = 0;
    for t in tasks {
        total += t.await.unwrap();
    }
    assert_eq!(total, 40, "every seq is fresh for exactly one racer");
}

/// T2.15 (m-1): the batched guard gives, seq for seq, what the in-memory guard gives when fed
/// the same seqs one by one (random batch sizes, in-batch repeats, too-old and far-ahead seqs).
#[tokio::test]
async fn batched_guard_matches_the_in_memory_guard() {
    let app = TestApp::spawn().await;
    let mem = InMemorySeqGuard::new();
    let (a, b) = (ServerId::new(), ServerId::new());
    let mut rng = Lcg(7);
    let mut high = [1_000u64, 5_000];
    for step in 0..300 {
        let which = (rng.next() % 2) as usize;
        let server = [a, b][which];
        let len = 1 + (rng.next() % 40) as usize;
        let mut seqs = Vec::with_capacity(len);
        for _ in 0..len {
            let seq = match rng.next() % 12 {
                0 => {
                    high[which] += rng.next() % 3_000;
                    high[which]
                }
                1 => high[which].saturating_sub(WINDOW + rng.next() % 50),
                2 if !seqs.is_empty() => seqs[(rng.next() as usize) % seqs.len()],
                3 => {
                    high[which] += 1;
                    high[which]
                }
                _ => high[which].saturating_sub(rng.next() % (WINDOW + 20)),
            }
            .max(1);
            seqs.push(seq);
        }
        // The ingest path sorts by seq; exercise both sorted and arbitrary order.
        if step % 2 == 0 {
            seqs.sort_unstable();
        }
        let expected: Vec<_> = seqs
            .iter()
            .map(|s| mem.check_and_record(server, *s))
            .collect();
        let mut tx = app.db.begin().await.unwrap();
        let got = csl_api::seqguard::check_and_record_batch(&mut tx, server, 1, &seqs)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(got, expected, "step {step}: server {which} seqs {seqs:?}");
    }
    // An empty batch touches nothing.
    let mut conn = app.db.acquire().await.unwrap();
    assert!(
        csl_api::seqguard::check_and_record_batch(&mut conn, ServerId::new(), 1, &[])
            .await
            .unwrap()
            .is_empty()
    );
}
