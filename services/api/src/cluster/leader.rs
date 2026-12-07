//! ADR-0018 phase 2a, tasks 11 to 13: the pieces of leader election and fencing that do not
//! need the runtime's state. The session loop that drives them (lease heartbeat, election,
//! demotion, the `CSLSINGL` check, the squatter check, and the executor of the fenced writes)
//! lives in [`super::runtime`]; this module holds
//!
//! * [`Role`] / [`Roles`]: the two singleton roles and their lock keys (`CSLLDENG`,
//!   `CSLLDMNT`), and what a holder looks like to the rest of the process (a `watch` of
//!   [`Roles`], so phase 2b's engine and maintenance tasks plug in without touching the
//!   transport);
//! * the **ownership predicate** and the three **fenced statements** of Decision 4 (RE-11):
//!   snapshot upserts, the engine stats row and the highlight insert, each written
//!   `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT …` so that a session that does
//!   not hold the engine lock writes nothing, for an existing key **and for a new key**. The
//!   predicate is never placed only on a `DO UPDATE … WHERE`;
//! * the free functions that run them on a [`PgConnection`] (tests run the very same
//!   statements from a session that is not the leader);
//! * the squatter query, the TCP-settings read-back shared with the `single`-mode guard, and the
//!   [`HighlightRow`] a fenced highlight insert needs.
//!
//! **Fencing choice (Decision 4: "Agent 08 picks one and documents it in the module").** The
//! ownership predicate on `pg_locks` is used, not a fencing-epoch row: the lock is the only
//! thing the elector acquires, so the check is made against the very fact it protects, needs
//! no extra table and no extra write on acquisition, and cannot drift from the lock (an epoch
//! row would have to be kept in step with it, and a session that lost the lock but not its
//! epoch would still write). The predicate needs no `database` condition: it filters
//! `pid = pg_backend_pid()`, a backend of this database (T2.87).

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{LOCK_ENGINE, LOCK_MAINTENANCE};

/// The two singleton roles. Each has its own session advisory lock so that they can live on
/// different instances (Decision 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The highlight engine leader (`CSLLDENG`).
    Engine,
    /// The maintenance leader (`CSLLDMNT`).
    Maintenance,
}

impl Role {
    /// Both roles, in the order the elector tries them.
    pub const ALL: [Role; 2] = [Role::Engine, Role::Maintenance];

    /// The bigint advisory-lock key.
    pub fn key(self) -> i64 {
        match self {
            Role::Engine => LOCK_ENGINE,
            Role::Maintenance => LOCK_MAINTENANCE,
        }
    }

    /// The name used in logs and `api_instances.roles`.
    pub fn name(self) -> &'static str {
        match self {
            Role::Engine => "engine",
            Role::Maintenance => "maintenance",
        }
    }

    /// The role a `pg_locks.objid` (the low 32 bits of the key) belongs to.
    fn from_objid(objid: i64) -> Option<Role> {
        Role::ALL
            .into_iter()
            .find(|r| (r.key() & 0xFFFF_FFFF) == objid)
    }
}

/// Which roles this instance holds right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Roles {
    pub engine: bool,
    pub maintenance: bool,
}

impl Roles {
    pub fn holds(self, role: Role) -> bool {
        match role {
            Role::Engine => self.engine,
            Role::Maintenance => self.maintenance,
        }
    }

    pub fn with(mut self, role: Role, held: bool) -> Self {
        match role {
            Role::Engine => self.engine = held,
            Role::Maintenance => self.maintenance = held,
        }
        self
    }

    pub fn any(self) -> bool {
        self.engine || self.maintenance
    }
}

/// Why a leader action did not run, or did not write.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum LeaderError {
    /// This instance does not hold the role (or has no leader session).
    #[error("this instance does not hold the {0} role")]
    NotLeader(&'static str),
    /// The lease check failed (the last lease heartbeat is too old): the instance demoted
    /// instead of acting.
    #[error("the lease heartbeat is too old; demoted")]
    LeaseExpired,
    /// A fenced write affected no row although it had input: the session no longer holds the
    /// role (it was released behind the elector). The instance demoted.
    #[error("the fenced write wrote nothing: the session does not own the role; demoted")]
    Fenced,
    /// A database error or a client-side timeout on the leader session: the instance demoted
    /// and closed the session.
    #[error("leader session error: {0}")]
    Database(String),
    /// The server rejected the row itself with a data error (SQLSTATE class 22, 23 or 54, or a
    /// repeat of an error that demoted this instance within 10 min): the write was rolled
    /// back and skipped, the session and the role are kept (T2.103 item 4).
    #[error("the row was rejected by the server (SQLSTATE {0}) and skipped")]
    RowSkipped(String),
    /// The runtime is stopping.
    #[error("the cluster runtime is stopping")]
    Stopped,
}

// ---------------------------------------------------------------------------- statements

/// The ownership predicate of Decision 4 as a literal, so it can be spliced into statements
/// with `concat!`. `x'43534C4C'` = `"CSLL"` (high half), `x'44454E47'` = `"DENG"` (low half).
macro_rules! engine_owned {
    () => {
        "EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid() \
         AND classid = x'43534C4C'::bigint::oid AND objid = x'44454E47'::bigint::oid \
         AND objsubid = 1 AND granted)"
    };
}

/// The same predicate for `CSLLDMNT` (`"DMNT"` = `x'444D4E54'`).
macro_rules! maintenance_owned {
    () => {
        "EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid() \
         AND classid = x'43534C4C'::bigint::oid AND objid = x'444D4E54'::bigint::oid \
         AND objsubid = 1 AND granted)"
    };
}

/// The lease statement (R102-06): the database time in microseconds, this backend's pid and
/// whether it owns each role lock, in one round trip. A mismatch with what the instance
/// believes demotes it.
pub const LEASE_SQL: &str = concat!(
    "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint, pg_backend_pid(), ",
    engine_owned!(),
    ", ",
    maintenance_owned!()
);

/// What [`LEASE_SQL`] returns.
pub type LeaseRow = (i64, i32, bool, bool);

/// `SELECT <ownership predicate>`: does this very backend hold `CSLLDENG`?
pub const OWNS_ENGINE_SQL: &str = concat!("SELECT ", engine_owned!());

/// Snapshot upserts, one statement for a batch (`unnest`). RE-11: the predicate is in the
/// `SELECT … WHERE`, so a non-holder neither updates an existing key nor inserts a new one.
pub const SNAPSHOT_UPSERT_SQL: &str = concat!(
    "INSERT INTO highlight_engine_snapshots (server_id, snapshot, taken_at) \
     SELECT u.server_id, u.snapshot, u.taken_at \
       FROM unnest($1::uuid[], $2::jsonb[], $3::bigint[]) AS u(server_id, snapshot, taken_at) \
      WHERE ",
    engine_owned!(),
    " ON CONFLICT (server_id) DO UPDATE SET snapshot = EXCLUDED.snapshot, \
        taken_at = EXCLUDED.taken_at"
);

/// The singleton engine stats row (Decision 7). Same form: a non-holder writes 0 rows both
/// before the row first exists and after.
pub const STATS_UPSERT_SQL: &str = concat!(
    "INSERT INTO engine_stats_snapshots (id, stats, written_at) \
     SELECT 1, $1::jsonb, clock_timestamp() WHERE ",
    engine_owned!(),
    " ON CONFLICT (id) DO UPDATE SET stats = EXCLUDED.stats, written_at = EXCLUDED.written_at"
);

/// The highlight insert, `INSERT … SELECT … WHERE <predicate> ON CONFLICT DO NOTHING`. The
/// columns are those of `highlights::store_and_push`.
pub const HIGHLIGHT_INSERT_SQL: &str = concat!(
    "INSERT INTO highlights (id, user_id, player_steam_id, match_id, round, score, kinds, title, \
        window_start, window_end, peak_ms, event_ids, body, status, created_at, server_id) \
     SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'detected',$14,$15 WHERE ",
    engine_owned!(),
    " ON CONFLICT (id) DO NOTHING"
);

/// One snapshot of one game server's engine.
#[derive(Debug, Clone)]
pub struct SnapshotRow {
    pub server_id: Uuid,
    pub snapshot: Value,
    /// Unix ms (`taken_at`).
    pub taken_at: i64,
}

/// Everything the highlight insert binds (the same values `store_and_push` binds).
#[derive(Debug, Clone)]
pub struct HighlightRow {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub player_steam_id: i64,
    pub match_id: Option<Uuid>,
    pub round: Option<i32>,
    pub score: f32,
    pub kinds: Vec<String>,
    pub title: String,
    pub window_start: i64,
    pub window_end: i64,
    pub peak_ms: i64,
    pub event_ids: Vec<Uuid>,
    pub body: Value,
    /// Unix ms.
    pub created_at: i64,
    pub server_id: Uuid,
}

impl HighlightRow {
    /// Build the row for `h`; `user_id` and `match_id` are the looked-up owner and the existing
    /// match row, as in `highlights::store_and_push`.
    pub fn from_highlight(
        h: &csl_contracts::highlight::Highlight,
        user_id: Option<Uuid>,
        match_id: Option<Uuid>,
        server_id: Uuid,
        created_at: i64,
    ) -> Self {
        Self {
            id: h.id.0,
            user_id,
            player_steam_id: i64::try_from(h.player.0).unwrap_or(0),
            match_id,
            round: h.round.and_then(|r| i32::try_from(r).ok()),
            score: h.score,
            kinds: h.kinds.iter().map(crate::clips::kind_tag).collect(),
            title: h.title.clone(),
            window_start: h.window.start_ms,
            window_end: h.window.end_ms,
            peak_ms: h.peak_ms,
            event_ids: h.event_ids.iter().map(|e| e.0).collect(),
            body: serde_json::to_value(h).unwrap_or_default(),
            created_at,
            server_id,
        }
    }
}

/// What a fenced highlight insert did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightOutcome {
    /// A row was inserted (so `hl` was sent unless notifications were off). `false`: the id
    /// already existed (a replay after a failover).
    pub inserted: bool,
    /// The transaction committed through the `54000` re-run, without `hl`; the RE-18 flag is
    /// raised.
    pub rerun_without_notification: bool,
}

// ---------------------------------------------------------------------------- free functions

/// Run [`SNAPSHOT_UPSERT_SQL`] on `conn`. Returns the rows written.
pub async fn fenced_snapshots(
    conn: &mut PgConnection,
    rows: &[SnapshotRow],
) -> Result<u64, sqlx::Error> {
    let ids: Vec<Uuid> = rows.iter().map(|r| r.server_id).collect();
    let snaps: Vec<Value> = rows.iter().map(|r| r.snapshot.clone()).collect();
    let taken: Vec<i64> = rows.iter().map(|r| r.taken_at).collect();
    Ok(sqlx::query(SNAPSHOT_UPSERT_SQL)
        .bind(ids)
        .bind(snaps)
        .bind(taken)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Run [`STATS_UPSERT_SQL`] on `conn`. Returns the rows written (0 or 1).
pub async fn fenced_stats(conn: &mut PgConnection, stats: &Value) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(STATS_UPSERT_SQL)
        .bind(stats.clone())
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Run [`HIGHLIGHT_INSERT_SQL`] on `conn`. Returns the rows written (0 or 1).
pub async fn fenced_highlight_insert(
    conn: &mut PgConnection,
    h: &HighlightRow,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(HIGHLIGHT_INSERT_SQL)
        .bind(h.id)
        .bind(h.user_id)
        .bind(h.player_steam_id)
        .bind(h.match_id)
        .bind(h.round)
        .bind(h.score)
        .bind(h.kinds.clone())
        .bind(h.title.clone())
        .bind(h.window_start)
        .bind(h.window_end)
        .bind(h.peak_ms)
        .bind(h.event_ids.clone())
        .bind(h.body.clone())
        .bind(h.created_at)
        .bind(h.server_id)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Does this backend hold `CSLLDENG` right now (the ownership predicate on its own)?
pub async fn owns_engine(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(OWNS_ENGINE_SQL)
        .fetch_one(&mut *conn)
        .await
}

/// `pg_try_advisory_lock(key)`. Session locks are re-entrant: callers must never retry this on
/// the same session after a timeout (a timeout is an error: demote and close).
pub async fn try_lock(conn: &mut PgConnection, role: Role) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(role.key())
        .fetch_one(conn)
        .await
}

/// A role lock held by a backend that is not the leader session of a live instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Squatter {
    pub role: Role,
    pub pid: i32,
    pub usename: Option<String>,
    pub application_name: Option<String>,
}

/// Role locks of this database held by a backend that is neither this session nor the leader
/// session (`leader_pid`) of a live `api_instances` row (seen within `live_s` seconds). A
/// `single`-mode guard holding the roles shows up here too, which is correct (Decision 4).
/// `pg_locks` lists the advisory locks of every database of the server, hence the `database`
/// condition (T2.87). Sessions younger than `grace_s` are spared: a leader that just won the
/// lock has not written its pid yet.
pub async fn squatters(
    conn: &mut PgConnection,
    live_s: f64,
    grace_s: f64,
) -> Result<Vec<Squatter>, sqlx::Error> {
    let rows: Vec<(i64, i32, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT l.objid::bigint, l.pid, a.usename::text, a.application_name::text
           FROM pg_locks l
           LEFT JOIN pg_stat_activity a ON a.pid = l.pid
          WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1
            AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database())
            AND l.classid = x'43534C4C'::bigint::oid
            AND l.pid <> pg_backend_pid()
            AND (a.backend_start IS NULL
                 OR a.backend_start < clock_timestamp() - make_interval(secs => $2::float8))
            AND NOT EXISTS (SELECT 1 FROM api_instances i
                             WHERE i.leader_pid = l.pid
                               AND i.last_seen_at > clock_timestamp()
                                                    - make_interval(secs => $1::float8))
          ORDER BY l.objid, l.pid",
    )
    .bind(live_s)
    .bind(grace_s)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(objid, pid, usename, application_name)| {
            Role::from_objid(objid).map(|role| Squatter {
                role,
                pid,
                usename,
                application_name,
            })
        })
        .collect())
}

/// The four TCP options of Decision 4, set with `SET` right after connect (R102-08, not as
/// startup `options`: a session-mode pooler that rejects unknown startup parameters still
/// works) on the leader session, the listener and the `single`-mode guard. All user-settable.
pub const TCP_OPTIONS: [(&str, &str); 4] = [
    ("tcp_keepalives_idle", "10"),
    ("tcp_keepalives_interval", "5"),
    ("tcp_keepalives_count", "3"),
    ("tcp_user_timeout", "25000"),
];

/// Apply [`TCP_OPTIONS`] to a fresh session with `set_config(…, false)`. A failure is only a
/// `warn`: the `SHOW` read-back reports what is in effect, and a session that cannot take the
/// options still works.
pub async fn apply_tcp_options(conn: &mut PgConnection) {
    for (name, value) in TCP_OPTIONS {
        if let Err(e) = sqlx::query("SELECT set_config($1, $2, false)")
            .bind(name)
            .bind(value)
            .execute(&mut *conn)
            .await
        {
            tracing::warn!(setting = name, error = %e, "cannot set the TCP option on the session");
        }
    }
}

/// Read the four TCP options back with `SHOW` and log `warn` for every value that is 0 or
/// differs (Unix sockets and some platforms ignore them, and then a silent loss is released
/// only after the server's own TCP defaults). Returns the mismatches `(name, actual)`.
pub async fn check_tcp_settings(conn: &mut PgConnection, who: &str) -> Vec<(String, String)> {
    let mut bad = Vec::new();
    for (name, want) in TCP_OPTIONS {
        // The names are the constants above; `SHOW` takes no bind parameter.
        let sql = format!("SHOW {name}");
        let got: Result<String, _> = sqlx::query_scalar(&sql).fetch_one(&mut *conn).await;
        match got {
            Ok(v) if v == want => {}
            Ok(v) => {
                tracing::warn!(
                    session = who,
                    setting = name,
                    expected = want,
                    actual = %v,
                    "TCP setting not applied (Unix socket or unsupported platform?); a silent \
                     loss of this host releases the session's locks only after the server's own \
                     TCP defaults"
                );
                bad.push((name.to_owned(), v));
            }
            Err(e) => {
                tracing::warn!(session = who, setting = name, error = %e, "cannot read the TCP setting back");
                bad.push((name.to_owned(), String::new()));
            }
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_predicate_is_in_the_select_where_not_only_in_do_update() {
        for sql in [SNAPSHOT_UPSERT_SQL, STATS_UPSERT_SQL, HIGHLIGHT_INSERT_SQL] {
            let on_conflict = sql.find("ON CONFLICT").expect("upsert");
            let predicate = sql.find("pg_backend_pid()").expect("fenced");
            assert!(
                predicate < on_conflict,
                "the ownership predicate must come before ON CONFLICT (RE-11): {sql}"
            );
            assert!(sql.contains("INSERT INTO") && sql.contains("SELECT"));
            assert!(
                !sql.contains(
                    "DO UPDATE SET snapshot = EXCLUDED.snapshot, taken_at = EXCLUDED.taken_at WHERE"
                ),
                "never only on DO UPDATE"
            );
        }
    }

    #[test]
    fn role_keys_and_objids_agree() {
        assert_eq!(Role::from_objid(0x4445_4E47), Some(Role::Engine));
        assert_eq!(Role::from_objid(0x444D_4E54), Some(Role::Maintenance));
        assert_eq!(Role::from_objid(1), None);
        assert!(OWNS_ENGINE_SQL.contains("x'44454E47'"));
        assert_eq!(LOCK_ENGINE & 0xFFFF_FFFF, 0x4445_4E47);
    }

    #[test]
    fn roles_set_and_read() {
        let r = Roles::default().with(Role::Engine, true);
        assert!(r.holds(Role::Engine) && !r.holds(Role::Maintenance) && r.any());
        assert!(!r.with(Role::Engine, false).any());
    }
}
