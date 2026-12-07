//! ADR-0018 phase 1a, task 4: the cluster bus. Typed messages, their encoder and decoder, the
//! `LocalBus` / `PgBus` split and the commit helper for every `NOTIFY`-carrying transaction
//! (RE-9, RE-18).
//!
//! * **Messages** ([`Message`]) are the only things that can be sent. The encoder builds the
//!   payload from the enum alone (no free text), so a payload holds `v`, `k`, `m` and ids
//!   (`hb`: an instance id, a counter and the optional `c`), never a token, a user or a game
//!   server (Security considerations). `m` is a random UUID per message so PostgreSQL never
//!   folds two distinct messages of one transaction. The encoder refuses a payload over
//!   [`MAX_PAYLOAD`] bytes (PostgreSQL's hard limit is 8,000).
//! * **Decoder**: a `v` or `k` this build does not know is [`Decoded::Unknown`] (ignored and
//!   counted by the caller, Decision 8); anything that is not a payload of this protocol is
//!   [`Decoded::Malformed`]. Payloads are only hints: the handlers re-read the deciding facts.
//! * **[`Bus`]**: [`LocalBus`] (`single` mode) never notifies, so `single` keeps the direct hub
//!   calls and the exact transaction shape of today. [`PgBus`] (`postgres` mode) sends inside
//!   the transaction that makes the fact true.
//! * **Commit helper** ([`Bus::transact`]): a notification must never decide whether its fact
//!   commits. When the commit of a transaction that sent a `NOTIFY` fails with SQLSTATE `54000`
//!   (notification queue full), the whole body is re-run once from `BEGIN` on the same
//!   connection without notifications; the re-run is counted, logged at `error`, and after it
//!   commits the RE-18 flag is raised so the next `hb` announces the un-notified fact. Any other
//!   error is returned unchanged and nothing is re-run. The body is a closure that runs again
//!   in full (not a replay of recorded statements); in-memory side effects belong after the
//!   helper returns.

use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, Postgres, Transaction};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use uuid::Uuid;

/// The single channel of the bus.
pub const CHANNEL: &str = "csl_cluster_v1";
/// Payload version. A payload with another `v` is ignored and counted (Decision 8).
pub const PROTOCOL_V: u64 = 1;
/// Largest payload the encoder emits (PostgreSQL's limit is 8,000 bytes).
pub const MAX_PAYLOAD: usize = 7_000;
/// Family ids per `rf` message (150 ids plus `m` measure 5,915 bytes).
pub const RF_CHUNK: usize = 150;
/// SQLSTATE of "too many notifications in the NOTIFY queue" (raised at commit).
pub const SQLSTATE_QUEUE_FULL: &str = "54000";

/// What can be sent on the bus (ADR-0018 Decision 2, table of kinds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Revocation: token family ids (at most [`RF_CHUNK`] per message).
    Rf { families: Vec<Uuid> },
    /// A highlight was inserted.
    Hl { highlight: Uuid },
    /// A clip was quarantined.
    Cq { clip: Uuid },
    /// An ingest batch committed: the outbox row id.
    In { outbox: i64 },
    /// Heartbeat of an instance. `catch_up` is `c` (RE-18, task 19): `0` is "not set", any
    /// value of 1 or more says "a fact of mine was committed without its notification" and
    /// carries its age in seconds (1..=600, database time); a decoder that only knows the
    /// flag reads it as set. `n = 0` is the startup probe.
    Hb {
        instance: Uuid,
        n: u64,
        catch_up: u32,
    },
}

impl Message {
    /// The `k` field.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Rf { .. } => "rf",
            Self::Hl { .. } => "hl",
            Self::Cq { .. } => "cq",
            Self::In { .. } => "in",
            Self::Hb { .. } => "hb",
        }
    }

    /// `rf` messages for `families`, chunked to at most [`RF_CHUNK`] ids each. An empty list
    /// gives no message.
    pub fn rf_chunks(families: &[Uuid]) -> Vec<Message> {
        families
            .chunks(RF_CHUNK)
            .map(|c| Message::Rf {
                families: c.to_vec(),
            })
            .collect()
    }
}

/// A message with its random id `m`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub id: Uuid,
    pub message: Message,
}

impl Envelope {
    pub fn new(message: Message) -> Self {
        Self {
            id: Uuid::new_v4(),
            message,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EncodeError {
    #[error("bus payload is {len} bytes, over the {MAX_PAYLOAD} byte cap")]
    TooLarge { len: usize },
}

/// Encode a message. Built only from the enum's fields.
pub fn encode(env: &Envelope) -> Result<String, EncodeError> {
    let mut v = json!({ "v": PROTOCOL_V, "k": env.message.kind(), "m": env.id });
    // INVARIANT: `json!` of an object literal is always a JSON object.
    let obj = v.as_object_mut().expect("object");
    match &env.message {
        Message::Rf { families } => {
            obj.insert("f".into(), json!(families));
        }
        Message::Hl { highlight } => {
            obj.insert("h".into(), json!(highlight));
        }
        Message::Cq { clip } => {
            obj.insert("c".into(), json!(clip));
        }
        Message::In { outbox } => {
            obj.insert("o".into(), json!(outbox));
        }
        Message::Hb {
            instance,
            n,
            catch_up,
        } => {
            obj.insert("i".into(), json!(instance));
            obj.insert("n".into(), json!(n));
            if *catch_up >= 1 {
                obj.insert("c".into(), json!(catch_up));
            }
        }
    }
    let s = v.to_string();
    if s.len() > MAX_PAYLOAD {
        return Err(EncodeError::TooLarge { len: s.len() });
    }
    Ok(s)
}

/// Why a payload was not decoded into a [`Message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    Message(Envelope),
    /// Well-formed envelope with a `v` or `k` this build does not know: ignored and counted.
    Unknown,
    /// Not a payload of this protocol (not JSON, a missing or mistyped field).
    Malformed,
}

/// Decode a payload received on the channel.
pub fn decode(payload: &str) -> Decoded {
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return Decoded::Malformed;
    };
    let Some(obj) = v.as_object() else {
        return Decoded::Malformed;
    };
    let (Some(ver), Some(kind)) = (
        obj.get("v").and_then(Value::as_u64),
        obj.get("k").and_then(Value::as_str),
    ) else {
        return Decoded::Malformed;
    };
    if ver != PROTOCOL_V {
        return Decoded::Unknown;
    }
    let uuid = |key: &str| -> Option<Uuid> { obj.get(key)?.as_str()?.parse().ok() };
    let Some(id) = uuid("m") else {
        return Decoded::Malformed;
    };
    let message = match kind {
        "rf" => {
            let Some(list) = obj.get("f").and_then(Value::as_array) else {
                return Decoded::Malformed;
            };
            let families: Option<Vec<Uuid>> = list
                .iter()
                .map(|x| x.as_str()?.parse::<Uuid>().ok())
                .collect();
            match families {
                Some(families) => Message::Rf { families },
                None => return Decoded::Malformed,
            }
        }
        "hl" => match uuid("h") {
            Some(highlight) => Message::Hl { highlight },
            None => return Decoded::Malformed,
        },
        "cq" => match uuid("c") {
            Some(clip) => Message::Cq { clip },
            None => return Decoded::Malformed,
        },
        "in" => match obj.get("o").and_then(Value::as_i64) {
            Some(outbox) => Message::In { outbox },
            None => return Decoded::Malformed,
        },
        "hb" => match (uuid("i"), obj.get("n").and_then(Value::as_u64)) {
            (Some(instance), Some(n)) => Message::Hb {
                instance,
                n,
                // Any `c >= 1` is the flag, and its value the age in seconds (task 19); an absent
                // or mistyped `c` is not set. Saturating: the receiver clamps to 600 anyway.
                catch_up: obj
                    .get("c")
                    .and_then(Value::as_u64)
                    .map_or(0, |c| u32::try_from(c).unwrap_or(u32::MAX)),
            },
            _ => return Decoded::Malformed,
        },
        _ => return Decoded::Unknown,
    };
    Decoded::Message(Envelope { id, message })
}

/// Is `e` the "notification queue full" error of a commit (SQLSTATE `54000`)?
pub fn is_queue_full(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == SQLSTATE_QUEUE_FULL)
}

/// Counters of the bus (read by tests and, later, the health fields).
#[derive(Debug, Default)]
pub struct BusStats {
    pub(super) full_queue_reruns: AtomicU64,
    encode_failures: AtomicU64,
    unknown: AtomicU64,
    malformed: AtomicU64,
}

impl BusStats {
    /// Transactions re-run without notifications after a `54000` at commit (RE-9).
    pub fn full_queue_reruns(&self) -> u64 {
        self.full_queue_reruns.load(Ordering::Relaxed)
    }
    /// Messages the encoder refused (over the cap); the fact committed without them (R94-06).
    pub fn encode_failures(&self) -> u64 {
        self.encode_failures.load(Ordering::Relaxed)
    }
    /// Payloads with a `v` or `k` this build does not know.
    pub fn unknown(&self) -> u64 {
        self.unknown.load(Ordering::Relaxed)
    }
    /// Payloads that are not of this protocol at all.
    pub fn malformed(&self) -> u64 {
        self.malformed.load(Ordering::Relaxed)
    }
    pub(crate) fn count_decoded(&self, d: &Decoded) {
        match d {
            Decoded::Message(_) => {}
            Decoded::Unknown => {
                self.unknown.fetch_add(1, Ordering::Relaxed);
            }
            Decoded::Malformed => {
                self.malformed.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The largest age `c` carries, and the clamp of the receiver: the outbox lifetime, 600 s
/// (steps 2 and 3 of catch-up find nothing older).
pub const MAX_CATCH_UP_AGE_S: u32 = 600;

/// The RE-18 counters and the task 19 anchor, behind one lock so they are read together.
#[derive(Debug, Default)]
struct FlagState {
    /// Facts committed without their notification, and how many of them an `hb` has announced.
    /// The flag is set while `raised > announced`.
    raised: u64,
    announced: u64,
    /// Database time of the last successful lease statement when the flag last went from clear
    /// to set (`None`: unknown, or the flag is clear).
    anchor_us: Option<i64>,
}

/// `single` mode: nothing is ever sent; call sites keep their direct hub calls.
#[derive(Debug, Default)]
pub struct LocalBus {
    stats: BusStats,
}

/// DEV/TEST ONLY: returns SQL to run inside a notifying transaction right before its
/// `pg_notify` (the test harness arms its deferred `54000`/`55P03` trigger with it). Compiled
/// out of release builds; the trigger itself lives only in the test database.
#[cfg(debug_assertions)]
pub type TestHook = Arc<dyn Fn(&Message) -> Option<String> + Send + Sync>;

/// `postgres` mode: sends inside the transaction that makes the fact true.
pub struct PgBus {
    instance: Uuid,
    stats: BusStats,
    /// RE-18 flag and its task 19 anchor.
    flag: std::sync::Mutex<FlagState>,
    /// Database time (microseconds since the epoch) of the last successful lease statement of
    /// the leader session; `i64::MIN` while there is none. The leader session writes it.
    lease_db_us: AtomicI64,
    #[cfg(debug_assertions)]
    hook: std::sync::RwLock<Option<TestHook>>,
}

impl std::fmt::Debug for PgBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgBus")
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

impl PgBus {
    pub fn new(instance: Uuid) -> Self {
        Self {
            instance,
            stats: BusStats::default(),
            flag: std::sync::Mutex::new(FlagState::default()),
            lease_db_us: AtomicI64::new(i64::MIN),
            #[cfg(debug_assertions)]
            hook: std::sync::RwLock::new(None),
        }
    }

    /// This instance's id (the `i` of its `hb`).
    pub fn instance(&self) -> Uuid {
        self.instance
    }

    pub fn stats(&self) -> &BusStats {
        &self.stats
    }

    fn flag_state(&self) -> std::sync::MutexGuard<'_, FlagState> {
        self.flag.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// RE-18: is there a fact committed without its notification that no successful flagged
    /// `hb` has announced yet?
    pub fn catch_up_flag(&self) -> bool {
        let f = self.flag_state();
        f.raised > f.announced
    }

    pub(crate) fn flag_mark(&self) -> u64 {
        self.flag_state().raised
    }

    /// A flagged `hb` that started when the mark was `mark` was sent successfully: clear what
    /// it announced. A re-run that committed after the send started raised the mark further, so
    /// that send does not clear it (and the anchor stays: conservative, task 19).
    pub(crate) fn flag_announced(&self, mark: u64) {
        let mut f = self.flag_state();
        f.announced = f.announced.max(mark);
    }

    pub(super) fn flag_raise(&self) {
        let lease = self.lease_db_us.load(Ordering::SeqCst);
        let mut f = self.flag_state();
        if f.raised <= f.announced {
            // Clear to set: anchor on the database time of the last successful lease statement,
            // which is no later than this fact's commit up to the commit latency (task 19).
            f.anchor_us = (lease != i64::MIN).then_some(lease);
        }
        f.raised += 1;
    }

    /// The leader session ran a lease statement successfully at database time `us`.
    pub(crate) fn set_lease_db_us(&self, us: i64) {
        self.lease_db_us.store(us, Ordering::SeqCst);
    }

    /// The `c` of an `hb` sent now (task 19): `None` while the flag is clear. Otherwise
    /// `min(600, max(1, ceil(T_L - anchor)))` seconds, `T_L` being `lease_us`, the database time
    /// of the lease statement just before this `hb`; `600` while the anchor is unknown (no
    /// lease statement had succeeded when the flag was raised). Database times only: no
    /// monotonic clock is read, because it may not advance across a VM pause (Decision 4).
    pub(crate) fn catch_up_age(&self, lease_us: i64) -> Option<u32> {
        let f = self.flag_state();
        if f.raised <= f.announced {
            return None;
        }
        Some(match f.anchor_us {
            None => MAX_CATCH_UP_AGE_S,
            Some(a) => {
                let d = lease_us.saturating_sub(a);
                let secs = if d <= 0 {
                    1
                } else {
                    d.saturating_add(999_999) / 1_000_000
                };
                u32::try_from(secs.clamp(1, i64::from(MAX_CATCH_UP_AGE_S)))
                    .unwrap_or(MAX_CATCH_UP_AGE_S)
            }
        })
    }

    /// DEV/TEST ONLY: install or clear the hook of [`TestHook`].
    #[cfg(debug_assertions)]
    pub fn set_test_hook(&self, hook: Option<TestHook>) {
        *self.hook.write().unwrap_or_else(|p| p.into_inner()) = hook;
    }

    #[cfg(debug_assertions)]
    fn hook_sql(&self, m: &Message) -> Option<String> {
        let g = self.hook.read().unwrap_or_else(|p| p.into_inner());
        g.as_ref().and_then(|h| h(m))
    }

    /// Run `pg_notify` for `env` on `conn` (inside the caller's transaction). Returns `false`
    /// when the message could not be encoded and nothing was queued: the caller must raise the
    /// RE-18 flag **after its transaction commits** (R97-06), never before, so a body that
    /// rolls back leaves no flag.
    pub(crate) async fn send_on(
        &self,
        conn: &mut PgConnection,
        env: &Envelope,
    ) -> Result<bool, sqlx::Error> {
        // R94-06: a notification never decides whether its fact commits (RE-9). An encoder
        // error (an over-cap payload) means "not notified": log, count, and let the fact
        // commit; the caller raises the RE-18 flag once it has (R97-06).
        let payload = match encode(env) {
            Ok(p) => p,
            Err(e) => {
                self.stats.encode_failures.fetch_add(1, Ordering::Relaxed);
                tracing::error!(kind = env.message.kind(), error = %e, "bus message not encoded; fact committed without notification, catch-up will announce it");
                return Ok(false);
            }
        };
        #[cfg(debug_assertions)]
        if let Some(sql) = self.hook_sql(&env.message) {
            sqlx::query(&sql).execute(&mut *conn).await?;
        }
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CHANNEL)
            .bind(payload)
            .execute(conn)
            .await?;
        Ok(true)
    }

    /// Send one message in its own short transaction on `conn`, over a connection that is not
    /// a pool connection, or over a pool connection (the startup probe uses the main pool).
    /// Goes through [`Self::send_on`], so the test hook applies; a `54000` at commit is
    /// returned to the caller (who decides what a full queue means for it).
    pub async fn send_standalone(
        &self,
        pool: &PgPool,
        message: Message,
    ) -> Result<Uuid, sqlx::Error> {
        let env = Envelope::new(message);
        let mut conn = pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let queued = self.send_on(&mut tx, &env).await?;
        tx.commit().await?;
        if !queued {
            self.flag_raise();
        }
        Ok(env.id)
    }
}

/// The bus of an instance: [`LocalBus`] in `single` mode, [`PgBus`] in `postgres` mode.
#[derive(Debug, Clone)]
pub enum Bus {
    Local(Arc<LocalBus>),
    Postgres(Arc<PgBus>),
}

impl Bus {
    pub fn local() -> Self {
        Self::Local(Arc::default())
    }

    pub fn postgres(instance: Uuid) -> Self {
        Self::Postgres(Arc::new(PgBus::new(instance)))
    }

    /// `postgres` mode?
    pub fn is_cluster(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }

    pub fn pg(&self) -> Option<&Arc<PgBus>> {
        match self {
            Self::Postgres(b) => Some(b),
            Self::Local(_) => None,
        }
    }

    pub fn stats(&self) -> &BusStats {
        match self {
            Self::Local(b) => &b.stats,
            Self::Postgres(b) => &b.stats,
        }
    }

    /// Run `body` in one transaction and commit it (the commit helper of RE-9).
    ///
    /// * `single` (local bus): `body` runs once with a disabled [`Notifier`]; behaviour is that
    ///   of a plain `BEGIN … COMMIT`.
    /// * `postgres`: `body` runs with an enabled [`Notifier`]. If the commit fails with SQLSTATE
    ///   `54000`, the transaction body is run once more from `BEGIN` on the same connection with
    ///   a disabled notifier; the re-run is counted and logged at `error`, and once it commits
    ///   the RE-18 flag is raised. Any other error, or a second failure, is returned unchanged.
    ///
    /// A body error rolls the transaction back and is returned as is; the body is never re-run
    /// for it. `body` may run twice, so keep in-memory side effects out of it.
    pub async fn transact<T, E>(
        &self,
        pool: &PgPool,
        mut body: impl AsyncFnMut(&mut Transaction<'_, Postgres>, &Notifier<'_>) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<sqlx::Error>,
    {
        let mut conn = pool.acquire().await?;
        let notifier = match self {
            Self::Postgres(b) => Notifier::new(Some(b)),
            Self::Local(_) => Notifier::new(None),
        };
        let mut tx = conn.begin().await?;
        let out = body(&mut tx, &notifier).await?;
        match tx.commit().await {
            Ok(()) => {
                if notifier.unencoded.load(Ordering::Relaxed)
                    && let Some(b) = notifier.bus
                {
                    b.flag_raise();
                }
                Ok(out)
            }
            // Re-run only if a notification was sent: nothing else can fill the queue (R94-12).
            Err(e) if notifier.sent() > 0 && is_queue_full(&e) => {
                // INVARIANT: `enabled()` implies the PgBus.
                let bus = notifier.bus.expect("enabled notifier has a bus");
                bus.stats.full_queue_reruns.fetch_add(1, Ordering::Relaxed);
                tracing::error!(
                    "notification queue full (54000) at commit; re-running the transaction \
                     without notifications"
                );
                // The failed commit rolled the first attempt back entirely.
                let mut tx = conn.begin().await?;
                let out = body(&mut tx, &Notifier::new(None)).await?;
                tx.commit().await?;
                bus.flag_raise();
                Ok(out)
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// Sends notifications inside a transaction run by [`Bus::transact`]. Disabled in `single`
/// mode and in the re-run after a `54000`, where [`Notifier::send`] does nothing.
pub struct Notifier<'a> {
    bus: Option<&'a Arc<PgBus>>,
    /// Notifications this body queued (attempted) in the transaction.
    sent: AtomicU64,
    /// A message could not be encoded: raise the RE-18 flag after the commit (R97-06).
    unencoded: std::sync::atomic::AtomicBool,
}

impl<'a> Notifier<'a> {
    fn new(bus: Option<&'a Arc<PgBus>>) -> Self {
        Self {
            bus,
            sent: AtomicU64::new(0),
            unencoded: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// How many notifications this body sent.
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    pub fn enabled(&self) -> bool {
        self.bus.is_some()
    }

    /// `pg_notify` for `message` on the transaction's connection. A no-op when disabled.
    pub async fn send(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        message: Message,
    ) -> Result<(), sqlx::Error> {
        if let Message::Rf { families } = &message
            && families.len() > RF_CHUNK
        {
            return self.send_rf(tx, families).await;
        }
        match self.bus {
            Some(b) => {
                self.sent.fetch_add(1, Ordering::Relaxed);
                if !b.send_on(tx, &Envelope::new(message)).await? {
                    self.unencoded.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// `rf` for `families`, chunked at [`RF_CHUNK`] ids per message.
    pub async fn send_rf(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        families: &[Uuid],
    ) -> Result<(), sqlx::Error> {
        let Some(b) = self.bus else { return Ok(()) };
        self.sent.fetch_add(1, Ordering::Relaxed);
        for m in Message::rf_chunks(families) {
            if !b.send_on(tx, &Envelope::new(m)).await? {
                self.unencoded.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys(payload: &str) -> BTreeSet<String> {
        let v: Value = serde_json::from_str(payload).unwrap();
        v.as_object().unwrap().keys().cloned().collect()
    }

    fn set(of: &[&str]) -> BTreeSet<String> {
        of.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn every_payload_holds_only_v_k_m_and_ids() {
        let id = Uuid::new_v4();
        let cases = [
            (
                Message::Rf { families: vec![id] },
                set(&["v", "k", "m", "f"]),
            ),
            (Message::Hl { highlight: id }, set(&["v", "k", "m", "h"])),
            (Message::Cq { clip: id }, set(&["v", "k", "m", "c"])),
            (Message::In { outbox: 7 }, set(&["v", "k", "m", "o"])),
            (
                Message::Hb {
                    instance: id,
                    n: 3,
                    catch_up: 0,
                },
                set(&["v", "k", "m", "i", "n"]),
            ),
            (
                Message::Hb {
                    instance: id,
                    n: 3,
                    catch_up: 1,
                },
                set(&["v", "k", "m", "i", "n", "c"]),
            ),
        ];
        for (m, expect) in cases {
            let env = Envelope::new(m.clone());
            let p = encode(&env).unwrap();
            assert_eq!(keys(&p), expect, "{p}");
            assert_eq!(decode(&p), Decoded::Message(env), "round trip of {m:?}");
        }
    }

    #[test]
    fn the_encoder_refuses_a_payload_over_the_cap() {
        // 7,000 bytes is the cap; 150 families stay below it, 300 do not.
        let fits: Vec<Uuid> = (0..RF_CHUNK).map(|_| Uuid::new_v4()).collect();
        let p = encode(&Envelope::new(Message::Rf { families: fits })).unwrap();
        assert!(p.len() <= MAX_PAYLOAD, "{}", p.len());
        let big: Vec<Uuid> = (0..300).map(|_| Uuid::new_v4()).collect();
        let e = encode(&Envelope::new(Message::Rf { families: big })).unwrap_err();
        assert!(
            matches!(e, EncodeError::TooLarge { len } if len > MAX_PAYLOAD),
            "{e}"
        );
    }

    #[test]
    fn a_thousand_families_are_chunked_under_the_caps() {
        let all: Vec<Uuid> = (0..1000).map(|_| Uuid::new_v4()).collect();
        let chunks = Message::rf_chunks(&all);
        assert_eq!(chunks.len(), 7, "1,000 / 150 rounded up");
        let mut seen = Vec::new();
        for c in &chunks {
            let Message::Rf { families } = c else {
                panic!("not rf")
            };
            assert!(families.len() <= RF_CHUNK);
            let p = encode(&Envelope::new(c.clone())).unwrap();
            assert!(p.len() <= MAX_PAYLOAD, "{} bytes", p.len());
            seen.extend(families.iter().copied());
        }
        assert_eq!(seen, all, "nothing lost, nothing reordered");
        assert!(Message::rf_chunks(&[]).is_empty());
    }

    #[test]
    fn the_decoder_accepts_any_catch_up_value_from_one() {
        let (m, i) = (Uuid::new_v4(), Uuid::new_v4());
        let flag = |c: &str| match decode(&format!(
            r#"{{"v":1,"k":"hb","m":"{m}","i":"{i}","n":3{c}}}"#
        )) {
            Decoded::Message(Envelope {
                message: Message::Hb { catch_up, .. },
                ..
            }) => catch_up,
            other => panic!("not an hb: {other:?}"),
        };
        assert_eq!(flag(""), 0);
        assert_eq!(flag(r#","c":0"#), 0);
        assert_eq!(flag(r#","c":1"#), 1);
        assert_eq!(flag(r#","c":7"#), 7);
        assert_eq!(flag(r#","c":90"#), 90, "the age in seconds is kept");
        assert_eq!(
            flag(r#","c":600000"#),
            600_000,
            "a spoof is clamped by the receiver"
        );
        assert_eq!(flag(r#","c":18446744073709551615"#), u32::MAX, "saturating");
        assert_eq!(flag(r#","c":"x""#), 0);
    }

    /// A phase-1 decoder (`c >= 1` as a flag) reads every `c` this build sends as set.
    #[test]
    fn a_flag_only_decoder_reads_every_new_c_as_set() {
        let id = Uuid::new_v4();
        for c in [1u32, 2, 90, 600] {
            let p = encode(&Envelope::new(Message::Hb {
                instance: id,
                n: 3,
                catch_up: c,
            }))
            .unwrap();
            let v: Value = serde_json::from_str(&p).unwrap();
            assert!(v["c"].as_u64().is_some_and(|c| c >= 1), "{p}");
            assert_eq!(v["c"], c);
        }
    }

    #[test]
    fn the_age_is_measured_from_the_anchor_in_database_time() {
        let bus = PgBus::new(Uuid::new_v4());
        const S: i64 = 1_000_000;
        assert_eq!(bus.catch_up_age(100 * S), None, "no flag, no age");

        // Anchor: the last lease statement at 1000 s.
        bus.set_lease_db_us(1000 * S);
        bus.flag_raise();
        assert_eq!(bus.catch_up_age(1000 * S), Some(1), "at least 1");
        assert_eq!(bus.catch_up_age(1000 * S + 1), Some(1));
        assert_eq!(bus.catch_up_age(1090 * S), Some(90));
        assert_eq!(bus.catch_up_age(1090 * S + 1), Some(91), "rounded up");
        assert_eq!(
            bus.catch_up_age(5000 * S),
            Some(600),
            "clamped to the outbox lifetime"
        );
        assert_eq!(
            bus.catch_up_age(900 * S),
            Some(1),
            "a database clock step back"
        );

        // Later lease statements do not move the anchor while the flag stays set; a partial
        // announce keeps it too.
        bus.set_lease_db_us(1050 * S);
        let mark = bus.flag_mark();
        bus.flag_raise();
        bus.flag_announced(mark);
        assert!(bus.catch_up_flag());
        assert_eq!(bus.catch_up_age(1100 * S), Some(100));

        // Cleared, then raised again: the new anchor is the lease statement of that moment.
        bus.flag_announced(bus.flag_mark());
        assert_eq!(bus.catch_up_age(1100 * S), None);
        bus.flag_raise();
        assert_eq!(bus.catch_up_age(1100 * S), Some(50));
    }

    #[test]
    fn an_unknown_anchor_sends_the_maximum() {
        let bus = PgBus::new(Uuid::new_v4());
        bus.flag_raise(); // no lease statement has succeeded yet
        assert_eq!(bus.catch_up_age(0), Some(MAX_CATCH_UP_AGE_S));
        assert_eq!(bus.catch_up_age(i64::MAX), Some(600));
        // A later lease statement does not repair the anchor while the flag stays set.
        bus.set_lease_db_us(5_000_000);
        assert_eq!(bus.catch_up_age(9_000_000), Some(600));
    }

    #[test]
    fn unknown_versions_and_kinds_are_ignored_not_errors() {
        let m = Uuid::new_v4();
        assert_eq!(
            decode(&format!(r#"{{"v":2,"k":"hl","m":"{m}","h":"{m}"}}"#)),
            Decoded::Unknown
        );
        assert_eq!(
            decode(&format!(r#"{{"v":1,"k":"zz","m":"{m}"}}"#)),
            Decoded::Unknown
        );
        // Extra fields of a newer sender are ignored.
        assert!(matches!(
            decode(&format!(r#"{{"v":1,"k":"hl","m":"{m}","h":"{m}","x":1}}"#)),
            Decoded::Message(_)
        ));
        for bad in [
            "",
            "not json",
            "[]",
            r#"{"v":1}"#,
            r#"{"k":"hl"}"#,
            r#"{"v":1,"k":"hl","m":"nope","h":"x"}"#,
            &format!(r#"{{"v":1,"k":"hl","m":"{m}"}}"#),
            &format!(r#"{{"v":1,"k":"in","m":"{m}","o":"x"}}"#),
            &format!(r#"{{"v":1,"k":"rf","m":"{m}","f":["x"]}}"#),
        ] {
            assert_eq!(decode(bad), Decoded::Malformed, "{bad}");
        }
        let stats = BusStats::default();
        stats.count_decoded(&Decoded::Unknown);
        stats.count_decoded(&Decoded::Malformed);
        stats.count_decoded(&Decoded::Malformed);
        assert_eq!((stats.unknown(), stats.malformed()), (1, 2));
    }

    #[test]
    fn the_flag_survives_a_send_that_started_before_a_later_rerun() {
        let bus = PgBus::new(Uuid::new_v4());
        assert!(!bus.catch_up_flag());
        bus.flag_raise();
        assert!(bus.catch_up_flag());
        let mark = bus.flag_mark(); // a flagged hb starts here
        bus.flag_raise(); // a re-run commits while it is in flight
        bus.flag_announced(mark); // the send succeeds
        assert!(bus.catch_up_flag(), "the later fact is not announced yet");
        bus.flag_announced(bus.flag_mark());
        assert!(!bus.catch_up_flag());
    }
}
