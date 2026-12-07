//! Refresh-token rotation with reuse detection and the ADR-0017 idempotent retry window.
//!
//! * An unused refresh token rotates: it is marked used and its successor pair is issued. With
//!   the window on (`CSL_REFRESH_GRACE_S` > 0) and a vouched client address the successor is
//!   **derived** (HMAC under an ephemeral in-memory key, see [`crate::crypto::EpochKeyRing`]),
//!   otherwise random as before.
//! * A used token inside the window, from the same IP bucket, whose successor and access token
//!   are still unused, gets the very same pair again ([`RefreshOutcome::Replayed`]). Anything
//!   else is reuse: the family is revoked.
//! * Lock order (Decision 6): the presented token row, then its successor `FOR SHARE`, then the
//!   family row. Every erasure of nonce material is an
//!   `UPDATE … WHERE id IN (SELECT … FOR UPDATE SKIP LOCKED)` so it never waits against that
//!   order; the holder of a skipped row erases it before it commits.
//!
//! Nothing here logs or audits a token, nonce, MAC, key, epoch id or hash.

use super::{
    clamp_staff_family_opt, erase_family_nonces, erase_predecessor_nonce, issue_pair, to_ms,
};
use crate::crypto::{ct_eq, hash_token, is_token_format, random_token};
use crate::ratelimit::{ip_bucket, vouched_client_ip};
use crate::state::{AppState, now_ms};
use csl_contracts::api::TokenPair;
use csl_contracts::ids::UserId;
use rand::RngCore;
use rand::rngs::OsRng;
use sqlx::Row;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Why a used refresh token was treated as reuse, in evaluation order (ADR-0017 Decision 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReuseReason {
    /// (a) more than G seconds since its use (always, with the window off).
    OutsideWindow,
    /// (b) its successor was already used (or is gone).
    SuccessorUsed,
    /// The rotation stored no nonce (G = 0, an unvouched address, a non-43-byte token, or a
    /// row used before the migration).
    NotArmed,
    /// Armed, but the nonce was erased.
    NoNonce,
    /// The epoch's key is not in this process's ring (restart, deploy, another instance).
    KeyUnavailable,
    /// (c) another IP bucket than the first use.
    IpMismatch,
    /// (f) the window was already used on the previous rotation of this family.
    ConsecutiveReplay,
    /// (e) the pair does not re-derive, or its access token is gone.
    DerivationMismatch,
    /// (g) the access token of the pair was already used.
    AccessUsed,
}

impl ReuseReason {
    pub const ALL: [ReuseReason; 9] = [
        Self::OutsideWindow,
        Self::SuccessorUsed,
        Self::NotArmed,
        Self::NoNonce,
        Self::KeyUnavailable,
        Self::IpMismatch,
        Self::ConsecutiveReplay,
        Self::DerivationMismatch,
        Self::AccessUsed,
    ];

    /// Audit / counter name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutsideWindow => "outside_window",
            Self::SuccessorUsed => "successor_used",
            Self::NotArmed => "not_armed",
            Self::NoNonce => "no_nonce",
            Self::KeyUnavailable => "key_unavailable",
            Self::IpMismatch => "ip_mismatch",
            Self::ConsecutiveReplay => "consecutive_replay",
            Self::DerivationMismatch => "derivation_mismatch",
            Self::AccessUsed => "access_used",
        }
    }

    fn index(self) -> usize {
        // INVARIANT: `ALL` lists every variant once, so the position always exists.
        Self::ALL.iter().position(|r| *r == self).unwrap_or(0)
    }
}

/// In-process counters of refresh outcomes (ADR-0017 Decision 7), logged every maintenance tick.
#[derive(Debug, Default)]
pub struct RefreshStats {
    armed: AtomicU64,
    unarmed_grace_off: AtomicU64,
    unarmed_address: AtomicU64,
    unarmed_format: AtomicU64,
    replays: AtomicU64,
    invalid: AtomicU64,
    reuse: [AtomicU64; 9],
}

/// A point-in-time copy of [`RefreshStats`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshStatsSnapshot {
    pub rotations_armed: u64,
    pub rotations_unarmed_grace_off: u64,
    pub rotations_unarmed_address_not_vouched: u64,
    pub rotations_unarmed_token_format: u64,
    pub replays: u64,
    pub invalid: u64,
    /// `(reason, count)` in the order of [`ReuseReason::ALL`].
    pub reuse: Vec<(&'static str, u64)>,
}

impl RefreshStatsSnapshot {
    pub fn reuse_count(&self, reason: ReuseReason) -> u64 {
        self.reuse
            .iter()
            .find(|(n, _)| *n == reason.as_str())
            .map_or(0, |(_, c)| *c)
    }

    pub fn reuse_total(&self) -> u64 {
        self.reuse.iter().map(|(_, c)| *c).sum()
    }

    /// Nothing has happened yet (the maintenance tick logs nothing then).
    pub fn is_zero(&self) -> bool {
        self == &Self {
            reuse: self.reuse.iter().map(|(n, _)| (*n, 0)).collect(),
            ..Self::default()
        }
    }
}

fn bump(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

impl RefreshStats {
    pub fn snapshot(&self) -> RefreshStatsSnapshot {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        RefreshStatsSnapshot {
            rotations_armed: get(&self.armed),
            rotations_unarmed_grace_off: get(&self.unarmed_grace_off),
            rotations_unarmed_address_not_vouched: get(&self.unarmed_address),
            rotations_unarmed_token_format: get(&self.unarmed_format),
            replays: get(&self.replays),
            invalid: get(&self.invalid),
            reuse: ReuseReason::ALL
                .iter()
                .map(|r| (r.as_str(), get(&self.reuse[r.index()])))
                .collect(),
        }
    }

    fn reuse(&self, r: ReuseReason) {
        bump(&self.reuse[r.index()]);
    }
}

pub enum RefreshOutcome {
    Rotated {
        pair: TokenPair,
        user_id: UserId,
    },
    /// Not found, expired, or its family is revoked or expired: 401 without revocation.
    Invalid,
    /// ADR-0017: a used token inside the retry window got the same pair again.
    Replayed {
        pair: TokenPair,
        user_id: UserId,
        family_id: Uuid,
        /// `Some(seconds since the first use)` only on the token's first replay (the one that
        /// is audited as `auth.refresh_grace`); later replays are only counted.
        first_replay_after_s: Option<i64>,
    },
    /// An already-used refresh token was presented outside the rules of the window; the family
    /// has been revoked.
    Reuse {
        user_id: UserId,
        family_id: Uuid,
        reason: ReuseReason,
    },
}

/// What the (locked) successor row of a used token looks like.
enum Successor {
    /// The token has no `successor_id` (used before the migration): (b) holds vacuously.
    NoLink,
    /// `successor_id` points at a row that no longer exists.
    Gone,
    Row {
        used: bool,
        token_hash: Vec<u8>,
    },
}

/// Why a rotation stored no nonce.
enum Unarmed {
    GraceOff,
    Address,
    Format,
}

/// The in-memory side effect of one rotation (a counter, the local socket close). Applied once,
/// after the final commit: ADR-0018 checklist item 15 (the transaction body may run twice when
/// a `54000` at commit re-runs it, so nothing in memory may happen inside it).
enum Effect {
    Invalid,
    Replayed,
    Rotated(Option<Unarmed>),
    Reuse(ReuseReason, Uuid),
}

pub async fn rotate_refresh(
    state: &AppState,
    refresh_token: &str,
    client_ip: &str,
) -> Result<RefreshOutcome, sqlx::Error> {
    // ADR-0018 task 8: the reuse branch sends `rf` inside this transaction. The whole body
    // runs again from `BEGIN` if a `54000` at commit makes the helper re-run it without
    // notifications (the verdict reaches `Reuse` again: the database state is unchanged, the
    // key ring is only read, and time only moves forward).
    let (outcome, effect) = state
        .bus
        .transact_owned(&state.db, |mut tx| async move {
            let r = rotate_refresh_tx(state, &mut tx, refresh_token, client_ip).await;
            (tx, r)
        })
        .await?;
    match effect {
        Effect::Invalid => bump(&state.refresh_stats.invalid),
        Effect::Replayed => bump(&state.refresh_stats.replays),
        Effect::Rotated(cause) => match cause {
            None => bump(&state.refresh_stats.armed),
            Some(Unarmed::GraceOff) => bump(&state.refresh_stats.unarmed_grace_off),
            Some(Unarmed::Address) => bump(&state.refresh_stats.unarmed_address),
            Some(Unarmed::Format) => bump(&state.refresh_stats.unarmed_format),
        },
        Effect::Reuse(reason, family_id) => {
            state.refresh_stats.reuse(reason);
            // F-31: close the family's open sockets now. Direct in both modes.
            state.hub.revoke_families(&[family_id]);
        }
    }
    Ok(outcome)
}

/// The transaction body of [`rotate_refresh`]; the commit belongs to the caller's helper.
async fn rotate_refresh_tx(
    state: &AppState,
    btx: &mut crate::cluster::BusTx,
    refresh_token: &str,
    client_ip: &str,
) -> Result<(RefreshOutcome, Effect), sqlx::Error> {
    let now = now_ms();
    let tx: &mut sqlx::PgConnection = btx.conn();
    // The presented token row first (Decision 6). `FOR UPDATE OF t`: its re-check in READ
    // COMMITTED returns the newest version of `t`, which is what the columns below read.
    let Some(row) = sqlx::query(
        "SELECT t.id, t.family_id, t.expires_at AS t_exp, t.used_at, t.successor_id,
                t.successor_armed, t.successor_nonce, t.successor_key_epoch, t.used_ip_mac,
                t.replayed_at, f.user_id
         FROM refresh_tokens t JOIN token_families f ON f.id = t.family_id
         WHERE t.token_hash = $1 FOR UPDATE OF t",
    )
    .bind(hash_token(refresh_token))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok((RefreshOutcome::Invalid, Effect::Invalid));
    };
    let token_id: Uuid = row.try_get("id")?;
    let family_id: Uuid = row.try_get("family_id")?;
    let user_id = UserId(row.try_get("user_id")?);
    let used_at: Option<i64> = row.try_get("used_at")?;
    let t_exp: i64 = row.try_get("t_exp")?;

    // Then the successor, `FOR SHARE`, still before the family row: a rotation of the successor
    // (which needs it exclusively) either committed before us or waits for us (Decision 6).
    let successor = match (used_at, row.try_get::<Option<Uuid>, _>("successor_id")?) {
        (Some(_), Some(sid)) => {
            match sqlx::query(
                "SELECT used_at, token_hash FROM refresh_tokens WHERE id = $1 FOR SHARE",
            )
            .bind(sid)
            .fetch_optional(&mut *tx)
            .await?
            {
                Some(r) => Successor::Row {
                    used: r.try_get::<Option<i64>, _>("used_at")?.is_some(),
                    token_hash: r.try_get("token_hash")?,
                },
                None => Successor::Gone,
            }
        }
        _ => Successor::NoLink,
    };

    // Then the family, re-read after the locks (D17-04 (i), RE-4f): a family deleted under us
    // is 401, not a 500.
    // A player promoted to staff mid-session gets the staff lifetime from now on (SEC-005).
    let Some((f_exp, _, revoked_at)) = clamp_staff_family_opt(&mut *tx, family_id).await? else {
        return Ok((RefreshOutcome::Invalid, Effect::Invalid));
    };

    // (d): revoked or expired family, or expired token. 401 without revocation. RE-2: erase the
    // family's nonce material (the rows a skipped revoker could not touch) and commit (the
    // helper commits).
    if revoked_at.is_some() || t_exp <= now || f_exp <= now {
        erase_family_nonces(&mut *tx, &[family_id]).await?;
        return Ok((RefreshOutcome::Invalid, Effect::Invalid));
    }

    let Some(used_at) = used_at else {
        return rotate(state, tx, row, refresh_token, client_ip, user_id, now).await;
    };

    match evaluate_replay(
        state,
        &mut *tx,
        &row,
        &successor,
        refresh_token,
        client_ip,
        now,
    )
    .await?
    {
        Verdict::Replay(pair) => {
            // The first replay of a token is audited, later ones are only counted.
            let first = sqlx::query(
                "UPDATE refresh_tokens SET replayed_at = $2 WHERE id = $1 AND replayed_at IS NULL",
            )
            .bind(token_id)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 1;
            Ok((
                RefreshOutcome::Replayed {
                    pair,
                    user_id,
                    family_id,
                    first_replay_after_s: first.then(|| (now - used_at).max(0) / 1000),
                },
                Effect::Replayed,
            ))
        }
        Verdict::Reuse(reason) => {
            sqlx::query(
                "UPDATE token_families SET revoked_at = $2, revoked_reason = 'refresh_reuse'
                 WHERE id = $1 AND revoked_at IS NULL",
            )
            .bind(family_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM access_tokens WHERE family_id = $1")
                .bind(family_id)
                .execute(&mut *tx)
                .await?;
            erase_family_nonces(&mut *tx, &[family_id]).await?;
            // ADR-0018 task 8: `rf` inside the revoking transaction, before the helper commits.
            btx.send_rf(&[family_id]).await?;
            Ok((
                RefreshOutcome::Reuse {
                    user_id,
                    family_id,
                    reason,
                },
                Effect::Reuse(reason, family_id),
            ))
        }
    }
}

/// An unused token: mark it used and issue its successor, derived when the window arms. The
/// commit belongs to the caller's helper.
async fn rotate(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    row: sqlx::postgres::PgRow,
    refresh_token: &str,
    client_ip: &str,
    user_id: UserId,
    now: i64,
) -> Result<(RefreshOutcome, Effect), sqlx::Error> {
    let token_id: Uuid = row.try_get("id")?;
    let family_id: Uuid = row.try_get("family_id")?;
    let allow_local = state.cfg.refresh_grace_allow_local_ip;

    let cause = if state.cfg.refresh_grace_s == 0 {
        Some(Unarmed::GraceOff)
    } else if !vouched_client_ip(client_ip, allow_local) {
        Some(Unarmed::Address)
    } else if !is_token_format(refresh_token) {
        Some(Unarmed::Format)
    } else {
        None
    };
    // Armed: (key, nonce, derived pair, IP MAC).
    let mut armed = None;
    let mut cause = cause;
    if cause.is_none() {
        let key = state.refresh_keys.current();
        let mut nonce = [0u8; 32];
        OsRng.fill_bytes(&mut nonce);
        // `vouched_client_ip` parsed the address, so the bucket exists.
        let bucket = client_ip.parse::<IpAddr>().map(ip_bucket);
        match (key.derive_successor(&nonce, refresh_token), bucket) {
            (Some(pair), Ok(bucket)) => {
                let mac = key.ip_mac(&bucket);
                armed = Some((key, nonce, pair, mac));
            }
            _ => cause = Some(Unarmed::Format),
        }
    }

    let new_refresh_id = Uuid::now_v7();
    let (access, refresh) = match &armed {
        Some((_, _, pair, _)) => (pair.access.clone(), pair.refresh.clone()),
        None => (random_token(), random_token()),
    };
    sqlx::query("UPDATE token_families SET last_refreshed_at = $2 WHERE id = $1")
        .bind(family_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let pair = issue_pair(
        state,
        &mut *tx,
        user_id,
        family_id,
        access,
        refresh,
        new_refresh_id,
    )
    .await?;
    let (nonce, epoch, mac): (Option<Vec<u8>>, Option<i64>, Option<Vec<u8>>) = match &armed {
        Some((key, nonce, _, mac)) => (Some(nonce.to_vec()), Some(key.epoch()), Some(mac.to_vec())),
        None => (None, None, None),
    };
    sqlx::query(
        "UPDATE refresh_tokens
            SET used_at = $2, successor_id = $3, successor_armed = $4,
                successor_nonce = $5, successor_key_epoch = $6, used_ip_mac = $7
          WHERE id = $1",
    )
    .bind(token_id)
    .bind(now)
    .bind(new_refresh_id)
    .bind(armed.is_some())
    .bind(nonce)
    .bind(epoch)
    .bind(mac)
    .execute(&mut *tx)
    .await?;
    // RC-4: this rotation ends the predecessor's window for good.
    erase_predecessor_nonce(&mut *tx, token_id).await?;
    Ok((
        RefreshOutcome::Rotated { pair, user_id },
        Effect::Rotated(cause),
    ))
}

enum Verdict {
    Replay(TokenPair),
    Reuse(ReuseReason),
}

/// Decision 4 for a used token in a live family, conditions in the order of the reason table.
/// Runs with the token row and the successor row locked and the family row held.
async fn evaluate_replay(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    row: &sqlx::postgres::PgRow,
    successor: &Successor,
    refresh_token: &str,
    client_ip: &str,
    now: i64,
) -> Result<Verdict, sqlx::Error> {
    use ReuseReason::*;
    let used_at: i64 = row.try_get::<Option<i64>, _>("used_at")?.unwrap_or(0);
    let token_id: Uuid = row.try_get("id")?;
    let grace_ms = to_ms(state.cfg.refresh_grace_s);

    // (a)
    if grace_ms == 0 || now.saturating_sub(used_at) > grace_ms {
        return Ok(Verdict::Reuse(OutsideWindow));
    }
    // (b), read under the successor's share lock. A used row without a link (RE-4c) is
    // vacuously fine here and ends in `NotArmed`, never in "successor unused".
    let successor_hash = match successor {
        Successor::Row {
            used: false,
            token_hash,
        } => Some(token_hash),
        Successor::Row { used: true, .. } | Successor::Gone => {
            return Ok(Verdict::Reuse(SuccessorUsed));
        }
        Successor::NoLink => None,
    };
    if !row.try_get::<bool, _>("successor_armed")? {
        return Ok(Verdict::Reuse(NotArmed));
    }
    let nonce: Option<Vec<u8>> = row.try_get("successor_nonce")?;
    let epoch: Option<i64> = row.try_get("successor_key_epoch")?;
    let mac: Option<Vec<u8>> = row.try_get("used_ip_mac")?;
    let (Some(nonce), Some(epoch), Some(mac)) = (nonce, epoch, mac) else {
        return Ok(Verdict::Reuse(NoNonce));
    };
    // Fail closed when the key is gone (restart, deploy, another instance). Checked before (c),
    // whose MAC needs the key.
    let Some(key) = state.refresh_keys.get(epoch) else {
        return Ok(Verdict::Reuse(KeyUnavailable));
    };
    // (c)
    let bucket = client_ip.parse::<IpAddr>().map(ip_bucket).ok();
    if !bucket.is_some_and(|b| ct_eq(&key.ip_mac(&b), &mac)) {
        return Ok(Verdict::Reuse(IpMismatch));
    }
    // (f), RE-4a: a plain read, no lock. A successful replay of the predecessor held this
    // token's share lock until it committed, so its `replayed_at` is committed already.
    let predecessor_replayed: Option<Option<i64>> =
        sqlx::query_scalar("SELECT replayed_at FROM refresh_tokens WHERE successor_id = $1")
            .bind(token_id)
            .fetch_optional(&mut *tx)
            .await?;
    if predecessor_replayed.flatten().is_some() {
        return Ok(Verdict::Reuse(ConsecutiveReplay));
    }
    // (e)
    let (Ok(nonce), Some(successor_hash)) =
        (<[u8; 32]>::try_from(nonce.as_slice()), successor_hash)
    else {
        return Ok(Verdict::Reuse(DerivationMismatch));
    };
    let Some(derived) = key.derive_successor(&nonce, refresh_token) else {
        return Ok(Verdict::Reuse(DerivationMismatch));
    };
    if !ct_eq(&hash_token(&derived.refresh), successor_hash) {
        return Ok(Verdict::Reuse(DerivationMismatch));
    }
    // A1 must be an unexpired access token of a live family. No lock: a first use of A1
    // committed in these milliseconds is the accepted race (Decision 6, Threats).
    let Some(access) = sqlx::query(
        "SELECT a.expires_at, a.first_used_at
         FROM access_tokens a JOIN token_families f ON f.id = a.family_id
         WHERE a.token_hash = $1 AND a.expires_at > $2
           AND f.revoked_at IS NULL AND f.expires_at > $2",
    )
    .bind(hash_token(&derived.access))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Verdict::Reuse(DerivationMismatch));
    };
    // (g)
    if access.try_get::<Option<i64>, _>("first_used_at")?.is_some() {
        return Ok(Verdict::Reuse(AccessUsed));
    }
    Ok(Verdict::Replay(TokenPair {
        access_token: derived.access,
        access_expires_at: access.try_get("expires_at")?,
        refresh_token: derived.refresh,
    }))
}
