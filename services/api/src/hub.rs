//! Per-user realtime fan-out. Each WebSocket connection owns a bounded queue; a consumer that
//! cannot keep up (queue full) is dropped instead of back-pressuring ingest or other users.

use csl_contracts::ids::UserId;
use csl_contracts::realtime::ServerMessage;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;

struct Conn {
    id: u64,
    tx: mpsc::Sender<ServerMessage>,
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
        let (tx, rx) = mpsc::channel(self.queue);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock().entry(user).or_default().push(Conn { id, tx });
        Subscription { id, user, rx }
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

    /// Number of connections dropped because their queue was full.
    pub fn dropped_slow_consumers(&self) -> u64 {
        self.dropped_slow.load(Ordering::Relaxed)
    }

    /// Deliver to every connection of `user`; returns how many accepted the message.
    /// Full queues are removed (their receiver observes a closed channel after draining).
    pub fn send(&self, user: UserId, msg: &ServerMessage) -> usize {
        let mut map = self.lock();
        let Some(conns) = map.get_mut(&user) else {
            return 0;
        };
        let mut delivered = 0;
        conns.retain(|c| match c.tx.try_send(msg.clone()) {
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
