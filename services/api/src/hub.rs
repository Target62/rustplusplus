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
//!
//! # Socket caps (SEC-021)
//!
//! [`Hub::acquire_socket`] admits a WebSocket upgrade only while the user has fewer than
//! `CSL_WS_MAX_PER_USER` and the client IP bucket (IPv4 /32, IPv6 /64) fewer than
//! `CSL_WS_MAX_PER_IP` open sockets. The returned [`SocketPermit`] is held for the socket's
//! lifetime and releases the slot when dropped (also when the upgrade never completes).
//! Process-local like the rest of the hub (F-08d): with N instances the effective cap is N
//! times the configured value.

use csl_contracts::ids::UserId;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

struct Conn {
    id: u64,
    /// Staff (editor/admin) connection: also receives the matches it is not rostered on, with
    /// the same player view as everyone else (ADR-0012a).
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
    sockets: Arc<Mutex<SocketCounts>>,
    /// SEC-308: set by [`Hub::shutdown_all`] (under the connection lock); never cleared.
    closing: AtomicBool,
}

/// SEC-021: maximum concurrent sockets per user and per client IP bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketCaps {
    pub per_user: usize,
    pub per_ip: usize,
}

/// Which [`SocketCaps`] limit refused a socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapExceeded {
    User,
    Ip,
}

#[derive(Default)]
struct SocketCounts {
    users: HashMap<UserId, usize>,
    ips: HashMap<String, usize>,
}

fn lock_counts(m: &Mutex<SocketCounts>) -> std::sync::MutexGuard<'_, SocketCounts> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One admitted socket ([`Hub::acquire_socket`]); releases its slot when dropped.
pub struct SocketPermit {
    counts: Arc<Mutex<SocketCounts>>,
    user: UserId,
    ip: String,
}

impl Drop for SocketPermit {
    fn drop(&mut self) {
        let mut c = lock_counts(&self.counts);
        if let Some(n) = c.users.get_mut(&self.user) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.users.remove(&self.user);
            }
        }
        if let Some(n) = c.ips.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.ips.remove(&self.ip);
            }
        }
    }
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
            sockets: Arc::new(Mutex::new(SocketCounts::default())),
            closing: AtomicBool::new(false),
        }
    }

    /// SEC-021: reserve a socket slot for `user` connecting from `ip_bucket` (see
    /// [`crate::ratelimit::ip_bucket`]). Check and increment are atomic, so concurrent
    /// upgrades cannot overrun the caps.
    pub fn acquire_socket(
        &self,
        user: UserId,
        ip_bucket: &str,
        caps: SocketCaps,
    ) -> Result<SocketPermit, CapExceeded> {
        let mut c = lock_counts(&self.sockets);
        if c.users.get(&user).copied().unwrap_or(0) >= caps.per_user {
            return Err(CapExceeded::User);
        }
        if c.ips.get(ip_bucket).copied().unwrap_or(0) >= caps.per_ip {
            return Err(CapExceeded::Ip);
        }
        *c.users.entry(user).or_default() += 1;
        *c.ips.entry(ip_bucket.to_owned()).or_default() += 1;
        Ok(SocketPermit {
            counts: Arc::clone(&self.sockets),
            user,
            ip: ip_bucket.to_owned(),
        })
    }

    /// Sockets currently admitted (held [`SocketPermit`]s) for `user`.
    pub fn open_sockets_of(&self, user: UserId) -> usize {
        lock_counts(&self.sockets)
            .users
            .get(&user)
            .copied()
            .unwrap_or(0)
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
        let mut map = self.lock();
        // SEC-308: the flag is set under this same lock, so a subscription is either registered
        // before `shutdown_all` (and told goodbye by it) or sees `closing` here.
        if self.closing.load(Ordering::SeqCst) {
            drop(map);
            let _ = revoke.send(GoodbyeReason::ServerShutdown);
            return Subscription {
                id,
                user,
                rx,
                revoked,
            };
        }
        map.entry(user).or_default().push(Conn {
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
        self.revoke_where_inner(reason, reason == GoodbyeReason::ServerShutdown, pred)
    }

    /// [`Self::revoke_where`]; `mark_closing` also refuses later upgrades (SEC-308).
    fn revoke_where_inner(
        &self,
        reason: GoodbyeReason,
        mark_closing: bool,
        pred: impl Fn(&UserId, &Conn) -> bool,
    ) -> usize {
        let mut map = self.lock();
        if mark_closing {
            self.closing.store(true, Ordering::SeqCst);
        }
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

    /// m-5: graceful shutdown. Tell every open socket `Goodbye { server_shutdown }` so clients
    /// reconnect (to another instance) at once instead of waiting for a dropped TCP connection.
    ///
    /// SEC-308: also marks the hub closing, so later upgrades are refused
    /// ([`Self::is_closing`]) and a late `subscribe_*` gets an already-revoked subscription.
    pub fn shutdown_all(&self) -> usize {
        self.revoke_where(GoodbyeReason::ServerShutdown, |_, _| true)
    }

    /// ADR-0018 listener outage (RE-6): tell every open socket `Goodbye { server_shutdown }` so
    /// its client reconnects to a ready instance, **without** marking the hub closing: this
    /// instance keeps serving (and accepts the reconnects of its own clients once its
    /// listener is back). Returns how many sockets were signalled.
    pub fn goodbye_all_keep_serving(&self) -> usize {
        self.revoke_where_inner(GoodbyeReason::ServerShutdown, false, |_, _| true)
    }

    /// Whether [`Self::shutdown_all`] has run.
    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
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

    /// Token families of every local socket that has one (ADR-0018 catch-up step 1 and the
    /// `rf` handler: the families whose revocation this instance must verify).
    pub fn local_families(&self) -> Vec<Uuid> {
        let mut v: Vec<Uuid> = self
            .lock()
            .values()
            .flat_map(|conns| conns.iter().filter_map(|c| c.family))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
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

    /// Deliver to the **staff** connections of `user` only (matches the user is not rostered
    /// on; same player view, ADR-0012a).
    pub fn send_staff(&self, user: UserId, msg: &ServerMessage) -> usize {
        self.send_filtered(user, msg, true)
    }

    fn send_filtered(&self, user: UserId, msg: &ServerMessage, staff_only: bool) -> usize {
        self.send_where(user, msg, |c| !staff_only || c.staff).len()
    }

    /// Deliver to the connections of `user` for which `skip(connection id)` is false, and
    /// return the ids of those that accepted the message (ADR-0018 task 21: the delivered-here
    /// set only records pairs the hub accepted). Full queues are removed as in [`Self::send`].
    pub fn send_unseen(
        &self,
        user: UserId,
        msg: &ServerMessage,
        skip: &dyn Fn(u64) -> bool,
    ) -> Vec<u64> {
        self.send_where(user, msg, |c| !skip(c.id))
    }

    /// Ids of every open local connection (ADR-0018 task 21 drops the delivered-here entries
    /// of connections that are gone).
    pub fn connection_ids(&self) -> std::collections::HashSet<u64> {
        self.lock().values().flatten().map(|c| c.id).collect()
    }

    fn send_where(
        &self,
        user: UserId,
        msg: &ServerMessage,
        wanted: impl Fn(&Conn) -> bool,
    ) -> Vec<u64> {
        let mut map = self.lock();
        let Some(conns) = map.get_mut(&user) else {
            return Vec::new();
        };
        let mut accepted = Vec::new();
        conns.retain(|c| {
            if !wanted(c) {
                return true;
            }
            match c.tx.try_send(msg.clone()) {
                Ok(()) => {
                    accepted.push(c.id);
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
        accepted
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

    #[test]
    fn socket_caps_per_user_and_ip_are_released_on_drop() {
        let hub = Hub::new(4);
        let caps = SocketCaps {
            per_user: 2,
            per_ip: 3,
        };
        let (a, b, c) = (UserId::new(), UserId::new(), UserId::new());
        let a1 = hub.acquire_socket(a, "203.0.113.1", caps).unwrap();
        let a2 = hub.acquire_socket(a, "203.0.113.2", caps).unwrap();
        assert_eq!(
            hub.acquire_socket(a, "203.0.113.3", caps).err(),
            Some(CapExceeded::User)
        );
        assert_eq!(hub.open_sockets_of(a), 2);
        let b1 = hub.acquire_socket(b, "198.51.100.1", caps).unwrap();
        let b2 = hub.acquire_socket(b, "198.51.100.1", caps).unwrap();
        let c1 = hub.acquire_socket(c, "198.51.100.1", caps).unwrap();
        assert_eq!(
            hub.acquire_socket(c, "198.51.100.1", caps).err(),
            Some(CapExceeded::Ip)
        );
        drop(a1);
        assert_eq!(hub.open_sockets_of(a), 1);
        let _a3 = hub.acquire_socket(a, "203.0.113.3", caps).unwrap();
        drop((b1, b2, c1, a2));
        assert_eq!(hub.open_sockets_of(b), 0);
        assert!(!lock_counts(&hub.sockets).ips.contains_key("198.51.100.1"));
        let _c2 = hub.acquire_socket(c, "198.51.100.1", caps).unwrap();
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
