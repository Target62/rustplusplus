//! Per-user realtime fan-out. Each WebSocket connection owns a bounded queue; a consumer that
//! cannot keep up (queue full) is dropped instead of back-pressuring ingest or other users.
//!
//! # Scaling to several API instances (F-08d, documented, not implemented)
//!
//! The hub is process-local, which is correct for the single-instance deployment. All realtime
//! delivery goes through two entry points, [`Hub::send`] (one user) and [`Hub::send_staff`]
//! (staff observers), plus `connected_users`/`connected_staff`/`is_connected` (cheap "anyone
//! listening?" checks). To run N instances, replace only the *inside* of these:
//!
//! 1. `send*` publishes `(target, ServerMessage)` as JSON on a Postgres channel with
//!    `SELECT pg_notify('csl_rt', $1)` (payload <= 8000 bytes: send the message id/row key and
//!    let receivers load it when larger, e.g. highlights by id from `highlights`).
//! 2. Every instance runs one dedicated `LISTEN csl_rt` connection (`sqlx::PgListener`) and, on
//!    each notification, performs today's local delivery (the current `send` body) to its own
//!    connections. Delivery counts become best-effort, so `highlights.status = 'delivered'`
//!    must move to the instance that actually delivered (the listener), or be derived from the
//!    client's `HighlightAck`.
//! 3. The "anyone connected?" short-circuits stay local-only (a miss only skips work on an
//!    instance with no sockets) or consult a `ws_connections` presence table.
//! 4. The in-process rate limiter ([`crate::ratelimit`]) needs the same treatment (shared
//!    counters in Postgres/Redis) and the highlight engine must run on exactly one instance per
//!    game server (advisory lock `pg_try_advisory_lock(hashtext(server_id))` around
//!    [`crate::highlights::EngineSink`]), since its state is per server.
//!
//! No caller outside this module and `highlights`/`realtime` fan-out touches connection maps.

use csl_contracts::ids::UserId;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

struct Conn {
    id: u64,
    /// Staff (editor/admin) connection: may receive observer views (ADR-0012).
    staff: bool,
    /// Token family (session) the socket authenticated with (F-31).
    family: Option<Uuid>,
    tx: mpsc::Sender<ServerMessage>,
    /// F-31: out-of-band "close now" signal, separate from the bounded message queue so a
    /// full queue can never swallow a revocation.
    revoke: Option<oneshot::Sender<GoodbyeReason>>,
}

pub struct Hub {
    conns: Mutex<HashMap<UserId, Vec<Conn>>>,
    next_id: AtomicU64,
    queue: usize,
    dropped_slow: AtomicU64,
}

pub struct Subscription {
    pub id: u64,
    pub user: UserId,
    pub rx: mpsc::Receiver<ServerMessage>,
    /// Resolves with the reason when the session is revoked ([`Hub::revoke_families`],
    /// [`Hub::revoke_user`]); the connection is already detached from the hub then. Resolves
    /// with an error when the hub dropped the connection for another reason (slow consumer).
    pub revoked: oneshot::Receiver<GoodbyeReason>,
}

impl Hub {
    pub fn new(queue: usize) -> Self {
        Self {
            conns: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            queue: queue.max(1),
            dropped_slow: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<UserId, Vec<Conn>>> {
        self.conns.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn subscribe(&self, user: UserId) -> Subscription {
        self.subscribe_as(user, false)
    }

    /// Subscribe; `staff` marks editor/admin connections eligible for observer messages.
    pub fn subscribe_as(&self, user: UserId, staff: bool) -> Subscription {
        self.subscribe_session(user, staff, None)
    }

    /// Subscribe a socket authenticated with token family `family`, so that revoking the
    /// family ([`Self::revoke_families`]) closes it at once (F-31).
    pub fn subscribe_session(
        &self,
        user: UserId,
        staff: bool,
        family: Option<Uuid>,
    ) -> Subscription {
        let (tx, rx) = mpsc::channel(self.queue);
        let (revoke, revoked) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().entry(user).or_default().push(Conn {
            id,
            staff,
            family,
            tx,
            revoke: Some(revoke),
        });
        Subscription {
            id,
            user,
            rx,
            revoked,
        }
    }

    /// F-31: detach every connection matching `pred` and signal it to say
    /// `Goodbye { reason }` and close. Returns how many were signalled.
    fn revoke_where(&self, reason: GoodbyeReason, pred: impl Fn(&UserId, &Conn) -> bool) -> usize {
        let mut map = self.lock();
        let mut n = 0;
        map.retain(|user, conns| {
            conns.retain_mut(|c| {
                if !pred(user, c) {
                    return true;
                }
                if let Some(tx) = c.revoke.take()
                    && tx.send(reason).is_ok()
                {
                    n += 1;
                }
                false
            });
            !conns.is_empty()
        });
        n
    }

    /// Close the sockets of these token families now (logout, refresh-token reuse, role
    /// change, account deletion) with `Goodbye { session_revoked }`. Process-local (F-08d):
    /// sockets on other instances are closed by their periodic re-check.
    pub fn revoke_families(&self, families: &[Uuid]) -> usize {
        if families.is_empty() {
            return 0;
        }
        self.revoke_where(GoodbyeReason::SessionRevoked, |_, c| {
            c.family.is_some_and(|f| families.contains(&f))
        })
    }

    /// Close every socket of `user` now with `Goodbye { session_revoked }`.
    pub fn revoke_user(&self, user: UserId) -> usize {
        self.revoke_where(GoodbyeReason::SessionRevoked, |u, _| *u == user)
    }

    pub fn unsubscribe(&self, user: UserId, id: u64) {
        let mut map = self.lock();
        if let Some(v) = map.get_mut(&user) {
            v.retain(|c| c.id != id);
            if v.is_empty() {
                map.remove(&user);
            }
        }
    }

    pub fn is_connected(&self, user: UserId) -> bool {
        self.lock().contains_key(&user)
    }

    pub fn connected_users(&self) -> Vec<UserId> {
        self.lock().keys().copied().collect()
    }

    /// Users with at least one staff connection.
    pub fn connected_staff(&self) -> Vec<UserId> {
        self.lock()
            .iter()
            .filter(|(_, v)| v.iter().any(|c| c.staff))
            .map(|(u, _)| *u)
            .collect()
    }

    /// Number of connections dropped because their queue was full.
    pub fn dropped_slow_consumers(&self) -> u64 {
        self.dropped_slow.load(Ordering::Relaxed)
    }

    /// Deliver to every connection of `user`; returns how many accepted the message.
    /// Full queues are removed (their receiver observes a closed channel after draining).
    pub fn send(&self, user: UserId, msg: &ServerMessage) -> usize {
        self.send_filtered(user, msg, false)
    }

    /// Deliver to the **staff** connections of `user` only (observer views; ADR-0012).
    pub fn send_staff(&self, user: UserId, msg: &ServerMessage) -> usize {
        self.send_filtered(user, msg, true)
    }

    fn send_filtered(&self, user: UserId, msg: &ServerMessage, staff_only: bool) -> usize {
        let mut map = self.lock();
        let Some(conns) = map.get_mut(&user) else {
            return 0;
        };
        let mut delivered = 0;
        conns.retain(|c| {
            if staff_only && !c.staff {
                return true;
            }
            match c.tx.try_send(msg.clone()) {
                Ok(()) => {
                    delivered += 1;
                    true
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.dropped_slow.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(user = %user, "dropping slow realtime consumer");
                    false
                }
                Err(mpsc::error::TrySendError::Closed(_)) => false,
            }
        });
        if conns.is_empty() {
            map.remove(&user);
        }
        delivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::ids::EventId;

    fn feed() -> ServerMessage {
        ServerMessage::FeedEvent {
            event_id: EventId::new(),
            text: "x".into(),
            occurred_at: 1,
        }
    }

    #[tokio::test]
    async fn delivers_to_all_connections_of_user_only() {
        let hub = Hub::new(4);
        let (a, b) = (UserId::new(), UserId::new());
        let mut s1 = hub.subscribe(a);
        let mut s2 = hub.subscribe(a);
        let mut sb = hub.subscribe(b);
        assert_eq!(hub.send(a, &feed()), 2);
        assert!(s1.rx.recv().await.is_some());
        assert!(s2.rx.recv().await.is_some());
        assert!(sb.rx.try_recv().is_err());
        hub.unsubscribe(a, s1.id);
        assert_eq!(hub.send(a, &feed()), 1);
        assert_eq!(hub.send(UserId::new(), &feed()), 0);
    }

    #[tokio::test]
    async fn revocation_signals_only_matching_sessions_even_with_a_full_queue() {
        let hub = Hub::new(1);
        let (a, b) = (UserId::new(), UserId::new());
        let (fa, fa2, fb) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let s1 = hub.subscribe_session(a, false, Some(fa));
        let mut s2 = hub.subscribe_session(a, false, Some(fa2));
        let mut s3 = hub.subscribe_session(b, true, Some(fb));
        // s1's queue is full; the revocation must still get through.
        assert_eq!(hub.send(a, &feed()), 2);
        assert_eq!(hub.revoke_families(&[fa]), 1);
        assert_eq!(s1.revoked.await.unwrap(), GoodbyeReason::SessionRevoked);
        // Detached: a's remaining connection is s2 only.
        assert_eq!(
            hub.send(a, &feed()),
            0,
            "s2 queue (1) is full, so it is dropped"
        );
        assert!(s2.revoked.try_recv().is_err());
        assert_eq!(hub.revoke_families(&[]), 0);
        assert_eq!(hub.revoke_user(b), 1);
        assert_eq!(
            s3.revoked.try_recv().unwrap(),
            GoodbyeReason::SessionRevoked
        );
        assert!(!hub.is_connected(b));
        assert!(s3.rx.recv().await.is_none(), "detached queue is closed");
    }

    #[tokio::test]
    async fn slow_consumer_is_dropped_not_blocking() {
        let hub = Hub::new(2);
        let u = UserId::new();
        let mut slow = hub.subscribe(u);
        let mut fast = hub.subscribe(u);
        for _ in 0..2 {
            assert_eq!(hub.send(u, &feed()), 2);
            assert!(fast.rx.recv().await.is_some());
        }
        // `slow` never read: its queue (2) is full now.
        assert_eq!(hub.send(u, &feed()), 1);
        assert_eq!(hub.dropped_slow_consumers(), 1);
        // slow still drains what was queued, then sees the channel closed.
        assert!(slow.rx.recv().await.is_some());
        assert!(slow.rx.recv().await.is_some());
        assert!(slow.rx.recv().await.is_none());
        assert!(hub.is_connected(u));
    }
}
