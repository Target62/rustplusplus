//! Read-only monitoring credentials (ADR-0016, F-64). Served by the backend since T2.46; the admin
//! page (Settings, Monitoring) since T2.53.
//!
//! A monitoring credential is a long-lived, admin-issued bearer secret that can read exactly the
//! `/v1/monitor/*` routes (aggregate health, no personal data) and nothing else. It is not a user
//! and has no role. Every other route rejects it with `403 forbidden`, including the realtime
//! socket.
//!
//! | Endpoint | Auth | Request → Response |
//! |---|---|---|
//! | `GET /v1/admin/monitoring-credentials` | admin | → `[MonitoringCredentialSummary]` |
//! | `POST /v1/admin/monitoring-credentials` | admin, recent login | [`MonitoringCredentialCreateRequest`] → 201 [`MonitoringCredentialCreated`] (token shown once) |
//! | `DELETE /v1/admin/monitoring-credentials/{id}` | admin | 204 (idempotent) |
//! | `GET /v1/monitor/storage` | monitoring credential or admin | → [`MonitoringStorageHealth`] |
//! | `GET /v1/monitor/telemetry` | monitoring credential or admin | → [`crate::api::TelemetryEngineStats`] (same delayed snapshot as the admin route) |
//!
//! **Token format** ([`MonitoringToken`]): `csl_mon_<id>.<secret>` where `<id>` is the
//! credential id as 32 lowercase hex digits (UUID "simple" form) and `<secret>` is 32 random
//! bytes as base64url without padding (43 characters). 84 characters in all. The fixed prefix
//! lets the API recognise and refuse the credential on every non-monitor route without a
//! database lookup, and lets secret scanners find leaked tokens
//! (`csl_mon_[0-9a-f]{32}\.[A-Za-z0-9_-]{43}`). The server stores only SHA-256 of the secret.

use crate::api::{ClusterHealth, StorageAnalytics};
use crate::ids::{MonitoringCredentialId, UserId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// Prefix of every monitoring credential token.
pub const MONITORING_TOKEN_PREFIX: &str = "csl_mon_";
/// Length of the hex id part of a token (UUID simple form).
pub const MONITORING_TOKEN_ID_LEN: usize = 32;
/// Length of the secret part of a token (32 bytes, base64url, no padding).
pub const MONITORING_TOKEN_SECRET_LEN: usize = 43;
/// Total token length: prefix + id + `.` + secret.
pub const MONITORING_TOKEN_LEN: usize =
    MONITORING_TOKEN_PREFIX.len() + MONITORING_TOKEN_ID_LEN + 1 + MONITORING_TOKEN_SECRET_LEN;

/// Lifetime used when the create request names none, and the longest allowed (days).
pub const MONITORING_CREDENTIAL_DEFAULT_DAYS: u32 = 90;
/// Longest lifetime a credential may be created with (days). Rotation is by creating a new
/// credential and revoking the old one; there is no renewal.
pub const MONITORING_CREDENTIAL_MAX_DAYS: u32 = 90;
/// `MonitoringCredentialCreateRequest.name`: 1..=64 characters after trimming, no control
/// characters.
pub const MAX_MONITORING_CREDENTIAL_NAME_CHARS: usize = 64;
/// At most this many credentials may be active (not revoked, not expired) at once; creating
/// another is `409 conflict`.
pub const MAX_ACTIVE_MONITORING_CREDENTIALS: usize = 5;

/// `true` when `token` carries the monitoring prefix. Bearer extractors for user routes use this
/// to refuse a monitoring credential with `403` before any lookup (ADR-0016). A well-formed
/// token is not implied; use [`MonitoringToken::parse`] for that.
pub fn is_monitoring_token(token: &str) -> bool {
    token.starts_with(MONITORING_TOKEN_PREFIX)
}

/// A syntactically valid monitoring token, split into its id and secret. Says nothing about
/// whether the credential exists, is active, or whether the secret matches.
///
/// `Debug` never prints the secret.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MonitoringToken<'a> {
    pub id: MonitoringCredentialId,
    /// The base64url secret as presented (43 characters). The server hashes this string's
    /// UTF-8 bytes with SHA-256 and compares the digest in constant time.
    pub secret: &'a str,
}

impl<'a> MonitoringToken<'a> {
    /// Strict parse of `csl_mon_<32 lowercase hex>.<43 base64url>`; `None` for anything else
    /// (wrong prefix or length, upper-case hex, padding, whitespace, other separators).
    pub fn parse(token: &'a str) -> Option<Self> {
        if token.len() != MONITORING_TOKEN_LEN {
            return None;
        }
        let rest = token.strip_prefix(MONITORING_TOKEN_PREFIX)?;
        let (hex, secret) = rest.split_at_checked(MONITORING_TOKEN_ID_LEN)?;
        let secret = secret.strip_prefix('.')?;
        if !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        if secret.len() != MONITORING_TOKEN_SECRET_LEN || !secret.bytes().all(is_base64url) {
            return None;
        }
        let id = Uuid::try_parse(hex).ok()?;
        Some(Self {
            id: MonitoringCredentialId(id),
            secret,
        })
    }

    /// The token text for an id and a secret. `secret` must be 43 base64url characters (the
    /// encoding of 32 random bytes); anything else yields `None`, so a token this function
    /// returns always parses back to the same id and secret.
    pub fn format(id: MonitoringCredentialId, secret: &str) -> Option<String> {
        if secret.len() != MONITORING_TOKEN_SECRET_LEN || !secret.bytes().all(is_base64url) {
            return None;
        }
        Some(format!(
            "{MONITORING_TOKEN_PREFIX}{}.{secret}",
            id.0.as_simple()
        ))
    }
}

impl fmt::Debug for MonitoringToken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitoringToken")
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

fn is_base64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// `POST /v1/admin/monitoring-credentials` body (admin, recent login).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitoringCredentialCreateRequest {
    /// What the credential is for, e.g. `"alerts poller (cron on ops-1)"`. Shown in the admin
    /// list and the audit log; never part of the token.
    pub name: String,
    /// Lifetime in days, `1..=MONITORING_CREDENTIAL_MAX_DAYS`; absent means
    /// [`MONITORING_CREDENTIAL_DEFAULT_DAYS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_days: Option<u32>,
}

impl MonitoringCredentialCreateRequest {
    /// `name` 1..=64 characters after trimming with no control characters; `expires_in_days`
    /// in `1..=90` when present. The server answers `400 validation_failed` otherwise.
    pub fn validate(&self) -> Result<(), String> {
        let name = self.name.trim();
        let n = name.chars().count();
        if n == 0 || n > MAX_MONITORING_CREDENTIAL_NAME_CHARS {
            return Err(format!(
                "name must be 1..={MAX_MONITORING_CREDENTIAL_NAME_CHARS} characters"
            ));
        }
        if name.chars().any(char::is_control) {
            return Err("name must not contain control characters".into());
        }
        if let Some(d) = self.expires_in_days
            && !(1..=MONITORING_CREDENTIAL_MAX_DAYS).contains(&d)
        {
            return Err(format!(
                "expires_in_days must be 1..={MONITORING_CREDENTIAL_MAX_DAYS}"
            ));
        }
        Ok(())
    }

    /// The lifetime to apply, in days (default when absent).
    pub fn effective_days(&self) -> u32 {
        self.expires_in_days
            .unwrap_or(MONITORING_CREDENTIAL_DEFAULT_DAYS)
    }
}

/// State of a monitoring credential, derived by the server at read time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringCredentialStatus {
    /// Accepted on `/v1/monitor/*`.
    Active,
    /// `expires_at` has passed; refused. Create a new one.
    Expired,
    /// Revoked by an admin; refused (takes effect on the next request).
    Revoked,
    /// A state this build does not know.
    #[serde(other)]
    Unknown,
}

impl MonitoringCredentialStatus {
    /// Revoked wins over expired; a credential is active strictly before `expires_at`.
    pub fn at(revoked_at: Option<UnixMillis>, expires_at: UnixMillis, now: UnixMillis) -> Self {
        if revoked_at.is_some() {
            Self::Revoked
        } else if now >= expires_at {
            Self::Expired
        } else {
            Self::Active
        }
    }
}

/// One row of `GET /v1/admin/monitoring-credentials` (never contains the secret or its hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitoringCredentialSummary {
    pub id: MonitoringCredentialId,
    pub name: String,
    pub status: MonitoringCredentialStatus,
    pub created_at: UnixMillis,
    /// The admin who created it; `null` after that account was deleted.
    #[serde(default)]
    pub created_by: Option<UserId>,
    /// Display name of `created_by` at read time, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_name: Option<String>,
    pub expires_at: UnixMillis,
    /// Last accepted request (updated at most once a minute); absent if never used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<UnixMillis>,
    /// Client IP of that request (as the API resolves it behind its trusted proxy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<UnixMillis>,
}

/// `201` response of `POST /v1/admin/monitoring-credentials`. `token` is shown exactly once;
/// the server keeps only a hash of its secret and cannot show it again.
///
/// `Debug` never prints the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitoringCredentialCreated {
    pub credential: MonitoringCredentialSummary,
    /// `csl_mon_<id>.<secret>` ([`MonitoringToken`]); send as `Authorization: Bearer <token>`.
    pub token: String,
}

impl fmt::Debug for MonitoringCredentialCreated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitoringCredentialCreated")
            .field("credential", &self.credential)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// `GET /v1/monitor/storage`: the alerting subset of [`StorageAnalytics`]. An explicit
/// allow-list of aggregate counters: it has no per-user rows (`StorageAnalytics.top_users`
/// carries user ids, display names and per-user volumes, which a monitoring credential must not
/// read) and no per-day series. A field added to `StorageAnalytics` is therefore not visible
/// here until it is added to this type on purpose (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitoringStorageHealth {
    pub total_clips: u64,
    pub uploaded_clips: u64,
    pub total_bytes: u64,
    pub verified_clips: u64,
    pub uploads_in_progress: u64,
    pub uploads_aborted: u64,
    /// Uploaded clips whose declared sha256 is still `pending` verification.
    pub sha256_pending: u64,
    /// `uploaded_at` (Unix ms) of the oldest of those; absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_oldest_pending_at: Option<UnixMillis>,
    /// Maintenance job runs that panicked, the same value as
    /// `StorageAnalytics.maintenance_job_panics`. In the default `single` cluster mode: this
    /// process's own count since it started, reset on restart. In `CSL_CLUSTER_MODE=postgres`
    /// (ADR-0018 Decision 7): the sum over live instances (`api_instances` rows seen within
    /// 60 s), so a restarted or departed instance's count drops out. In both modes a decrease
    /// means a restart, not a recovery; any increase is worth an alert.
    pub maintenance_job_panics: u64,
    /// Cluster health (ADR-0018 Decision 7), the same object as `StorageAnalytics.cluster`:
    /// aggregate only. Present only in `CSL_CLUSTER_MODE=postgres`; absent in `single` mode,
    /// where the payload is byte-identical to the one before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<ClusterHealth>,
}

impl From<&StorageAnalytics> for MonitoringStorageHealth {
    fn from(s: &StorageAnalytics) -> Self {
        Self {
            total_clips: s.total_clips,
            uploaded_clips: s.uploaded_clips,
            total_bytes: s.total_bytes,
            verified_clips: s.verified_clips,
            uploads_in_progress: s.uploads_in_progress,
            uploads_aborted: s.uploads_aborted,
            sha256_pending: s.sha256_pending,
            sha256_oldest_pending_at: s.sha256_oldest_pending_at,
            maintenance_job_panics: s.maintenance_job_panics,
            cluster: s.cluster.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{StorageByDay, StorageByUser};

    const SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";

    fn id() -> MonitoringCredentialId {
        MonitoringCredentialId(Uuid::from_u128(0x0192_0000_0000_7000_8000_0000_0000_0abc))
    }

    #[test]
    fn token_round_trips_and_has_the_documented_shape() {
        assert_eq!(SECRET.len(), MONITORING_TOKEN_SECRET_LEN);
        let t = MonitoringToken::format(id(), SECRET).expect("valid secret");
        assert_eq!(t.len(), MONITORING_TOKEN_LEN);
        assert_eq!(MONITORING_TOKEN_LEN, 84);
        assert_eq!(
            t,
            format!("csl_mon_01920000000070008000000000000abc.{SECRET}")
        );
        assert!(is_monitoring_token(&t));
        let p = MonitoringToken::parse(&t).expect("parses");
        assert_eq!(p.id, id());
        assert_eq!(p.secret, SECRET);
    }

    #[test]
    fn parse_rejects_everything_but_the_canonical_form() {
        let good = MonitoringToken::format(id(), SECRET).unwrap();
        let bad = [
            String::new(),
            "csl_mon_".to_owned(),
            good.replace("csl_mon_", "csl_moN_"),
            good.replace("csl_mon_", "xsl_mon_"),
            good.to_uppercase(),
            good.replace("0abc", "0ABC"),
            good.replace('.', "_"),
            good.replace('.', ":"),
            format!("{good}="),
            format!(" {good}"),
            format!("{good} "),
            good[..good.len() - 1].to_owned(),
            good.replace("-_", "+/"),
            good.replace("0abc", "0abg"),
            // A hyphenated UUID makes the token longer than 84 characters.
            format!("csl_mon_{}.{SECRET}", id().0.hyphenated()),
        ];
        for b in bad {
            assert!(MonitoringToken::parse(&b).is_none(), "accepted {b:?}");
        }
        assert!(MonitoringToken::format(id(), "short").is_none());
        assert!(MonitoringToken::format(id(), &SECRET.replace('A', "+")).is_none());
        // Access/refresh tokens (plain base64url) never carry the prefix.
        assert!(!is_monitoring_token(SECRET));
    }

    #[test]
    fn debug_output_never_contains_the_secret() {
        let t = MonitoringToken::format(id(), SECRET).unwrap();
        let p = MonitoringToken::parse(&t).unwrap();
        assert!(!format!("{p:?}").contains(SECRET));
        let created = MonitoringCredentialCreated {
            credential: summary(),
            token: t.clone(),
        };
        let dbg = format!("{created:?}");
        assert!(!dbg.contains(SECRET) && !dbg.contains(&t));
    }

    fn summary() -> MonitoringCredentialSummary {
        MonitoringCredentialSummary {
            id: id(),
            name: "alerts".into(),
            status: MonitoringCredentialStatus::Active,
            created_at: 1,
            created_by: None,
            created_by_name: None,
            expires_at: 2,
            last_used_at: None,
            last_used_ip: None,
            revoked_at: None,
        }
    }

    #[test]
    fn create_request_validation() {
        let r = |name: &str, d: Option<u32>| MonitoringCredentialCreateRequest {
            name: name.into(),
            expires_in_days: d,
        };
        assert!(r("alerts poller", None).validate().is_ok());
        assert!(r("a", Some(1)).validate().is_ok());
        assert!(r(&"x".repeat(64), Some(90)).validate().is_ok());
        assert!(r("", None).validate().is_err());
        assert!(r("   ", None).validate().is_err());
        assert!(r(&"x".repeat(65), None).validate().is_err());
        assert!(r("bad\nname", None).validate().is_err());
        assert!(r("ok", Some(0)).validate().is_err());
        assert!(r("ok", Some(91)).validate().is_err());
        assert_eq!(r("ok", None).effective_days(), 90);
        assert_eq!(r("ok", Some(7)).effective_days(), 7);
    }

    #[test]
    fn status_is_revoked_then_expired_then_active() {
        use MonitoringCredentialStatus as S;
        assert_eq!(S::at(None, 100, 99), S::Active);
        assert_eq!(S::at(None, 100, 100), S::Expired);
        assert_eq!(S::at(Some(50), 100, 10), S::Revoked);
        assert_eq!(S::at(Some(50), 100, 200), S::Revoked);
        let u: S = serde_json::from_str("\"suspended\"").unwrap();
        assert_eq!(u, S::Unknown);
    }

    #[test]
    fn storage_health_drops_per_user_and_per_day_rows() {
        let s = StorageAnalytics {
            total_clips: 10,
            uploaded_clips: 9,
            total_bytes: 1_000,
            verified_clips: 3,
            uploads_in_progress: 1,
            uploads_aborted: 2,
            by_review_status: vec![],
            top_users: vec![StorageByUser {
                user_id: UserId(Uuid::from_u128(7)),
                display_name: "Some Player".into(),
                clips: 9,
                bytes: 1_000,
            }],
            by_day: vec![StorageByDay {
                day: "2026-12-06".into(),
                clips: 9,
                bytes: 1_000,
            }],
            sha256_pending: 4,
            sha256_oldest_pending_at: Some(5),
            maintenance_job_panics: 6,
            cluster: None,
        };
        let h = MonitoringStorageHealth::from(&s);
        assert_eq!(
            (h.total_clips, h.sha256_pending, h.sha256_oldest_pending_at),
            (10, 4, Some(5))
        );
        let json = serde_json::to_string(&h).unwrap();
        for leak in [
            "top_users",
            "Some Player",
            "user_id",
            "display_name",
            "by_day",
        ] {
            assert!(!json.contains(leak), "{leak} in {json}");
        }
    }

    // ---------------------------------------------------------------- cluster (T2.101)

    fn cluster_full() -> ClusterHealth {
        ClusterHealth {
            live_instances: 2,
            engine_leader_present: true,
            maintenance_leader_present: true,
            oldest_job_age_s: Some(1_800),
            stale_jobs: 0,
            disabled_jobs: 1,
            engine_stats_age_s: Some(4),
            notify_queue_ppm: 977,
            config_mismatch: false,
        }
    }

    /// No leader yet, no stats row, every job without an age: the optional fields are absent.
    fn cluster_minimal() -> ClusterHealth {
        ClusterHealth {
            live_instances: 1,
            engine_leader_present: false,
            maintenance_leader_present: false,
            oldest_job_age_s: None,
            stale_jobs: 0,
            disabled_jobs: 0,
            engine_stats_age_s: None,
            notify_queue_ppm: 0,
            config_mismatch: true,
        }
    }

    fn health(cluster: Option<ClusterHealth>) -> MonitoringStorageHealth {
        MonitoringStorageHealth {
            total_clips: 10,
            uploaded_clips: 9,
            total_bytes: 1_000,
            verified_clips: 3,
            uploads_in_progress: 1,
            uploads_aborted: 2,
            sha256_pending: 0,
            sha256_oldest_pending_at: None,
            maintenance_job_panics: 0,
            cluster,
        }
    }

    fn analytics(cluster: Option<ClusterHealth>) -> StorageAnalytics {
        StorageAnalytics {
            total_clips: 10,
            uploaded_clips: 9,
            total_bytes: 1_000,
            verified_clips: 3,
            uploads_in_progress: 1,
            uploads_aborted: 2,
            by_review_status: vec![],
            top_users: vec![],
            by_day: vec![],
            sha256_pending: 0,
            sha256_oldest_pending_at: None,
            maintenance_job_panics: 0,
            cluster,
        }
    }

    // The exact bytes both types serialised to before `cluster` existed.
    const HEALTH_BEFORE: &str = r#"{"total_clips":10,"uploaded_clips":9,"total_bytes":1000,"verified_clips":3,"uploads_in_progress":1,"uploads_aborted":2,"sha256_pending":0,"maintenance_job_panics":0}"#;
    const ANALYTICS_BEFORE: &str = r#"{"total_clips":10,"uploaded_clips":9,"total_bytes":1000,"verified_clips":3,"uploads_in_progress":1,"uploads_aborted":2,"by_review_status":[],"top_users":[],"by_day":[],"sha256_pending":0,"maintenance_job_panics":0}"#;

    #[test]
    fn single_mode_payloads_are_byte_identical_without_cluster() {
        assert_eq!(serde_json::to_string(&health(None)).unwrap(), HEALTH_BEFORE);
        assert_eq!(
            serde_json::to_string(&analytics(None)).unwrap(),
            ANALYTICS_BEFORE
        );
    }

    #[test]
    fn old_payloads_without_cluster_parse_as_absent() {
        let h: MonitoringStorageHealth = serde_json::from_str(HEALTH_BEFORE).unwrap();
        assert_eq!(h, health(None));
        let a: StorageAnalytics = serde_json::from_str(ANALYTICS_BEFORE).unwrap();
        assert_eq!(a, analytics(None));
        // `null` (e.g. from a producer that does not skip `None`) also reads as absent.
        let mut v: serde_json::Value = serde_json::from_str(HEALTH_BEFORE).unwrap();
        v["cluster"] = serde_json::Value::Null;
        let h: MonitoringStorageHealth = serde_json::from_value(v).unwrap();
        assert_eq!(h.cluster, None);
    }

    #[test]
    fn cluster_round_trips_in_both_types() {
        for c in [cluster_full(), cluster_minimal()] {
            let h = health(Some(c.clone()));
            let back: MonitoringStorageHealth =
                serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
            assert_eq!(back, h);
            let a = analytics(Some(c));
            let back: StorageAnalytics =
                serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
            assert_eq!(back, a);
        }
    }

    #[test]
    fn cluster_wire_names_are_pinned() {
        let v = serde_json::to_value(cluster_full()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "live_instances": 2,
                "engine_leader_present": true,
                "maintenance_leader_present": true,
                "oldest_job_age_s": 1800,
                "stale_jobs": 0,
                "disabled_jobs": 1,
                "engine_stats_age_s": 4,
                "notify_queue_ppm": 977,
                "config_mismatch": false
            })
        );
        // Optional ages are omitted, not `null`, when unknown.
        let v = serde_json::to_value(cluster_minimal()).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert!(!keys.contains(&"oldest_job_age_s"), "{v}");
        assert!(!keys.contains(&"engine_stats_age_s"), "{v}");
        assert_eq!(keys.len(), 7, "{v}");
    }

    #[test]
    fn unknown_fields_are_ignored_at_both_levels() {
        let mut v = serde_json::to_value(health(Some(cluster_full()))).unwrap();
        v["some_future_counter"] = serde_json::json!(5);
        v["cluster"]["some_future_flag"] = serde_json::json!(true);
        let h: MonitoringStorageHealth = serde_json::from_value(v).unwrap();
        assert_eq!(h, health(Some(cluster_full())));

        let mut v = serde_json::to_value(analytics(Some(cluster_minimal()))).unwrap();
        v["cluster"]["some_future_age_s"] = serde_json::json!(1);
        let a: StorageAnalytics = serde_json::from_value(v).unwrap();
        assert_eq!(a, analytics(Some(cluster_minimal())));
    }

    #[test]
    fn a_cluster_object_without_a_required_field_is_rejected() {
        for field in [
            "live_instances",
            "engine_leader_present",
            "maintenance_leader_present",
            "stale_jobs",
            "disabled_jobs",
            "notify_queue_ppm",
            "config_mismatch",
        ] {
            let mut v = serde_json::to_value(health(Some(cluster_full()))).unwrap();
            v["cluster"].as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<MonitoringStorageHealth>(v).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn monitor_view_carries_the_cluster_object_unchanged() {
        for c in [None, Some(cluster_full()), Some(cluster_minimal())] {
            let h = MonitoringStorageHealth::from(&analytics(c.clone()));
            assert_eq!(h.cluster, c);
        }
    }
}
