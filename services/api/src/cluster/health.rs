//! ADR-0018 phase 2b, task 16: what an instance writes about itself into `api_instances`
//! (the configuration fingerprint and the key check) and what any instance reads back from the
//! table: the cluster-wide summed `maintenance_job_panics` and the `cluster` health object of
//! `GET /v1/admin/storage` and `GET /v1/monitor/storage` (Decision 7). `postgres` mode only.
//!
//! "Live" is one thing everywhere in the ADR (T2.103 clarification 6): an `api_instances` row
//! whose `last_seen_at` is within [`super::runtime::INSTANCE_LIVE`] (60 s) of the database
//! clock. All times here are database time.

use super::leader::Role;
use super::runtime::INSTANCE_LIVE;
use crate::config::{ClusterMode, Config};
use crate::maintenance::{
    JOB_PENDING_DELETIONS, JOB_PRUNE, JOB_RETENTION, JOB_UPLOAD_REAPER, job_panics,
};
use crate::state::AppState;
use csl_contracts::api::ClusterHealth;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::time::Duration;

/// A job is stale when its age exceeds this many of its own intervals (Decision 5).
pub const STALE_AFTER_INTERVALS: u64 = 3;

// ---------------------------------------------------------------------------- identity

/// The names of the settings the configuration fingerprint covers, in encoding order. A unit
/// test pins this list, so adding a setting is a reviewed change (RE-17). **None is a secret**:
/// a secret is compared only through a keyed check ([`Identity::key_check`]), never hashed
/// here, because an unsalted hash of a low-entropy secret is a dictionary oracle for anyone who
/// can read `api_instances`.
pub const FINGERPRINTED: [&str; 18] = [
    "cluster_mode",
    "trust_proxy",
    "trusted_proxies",
    "client_ip_header",
    "refresh_grace_s",
    "refresh_grace_allow_local_ip",
    "access_ttl_s",
    "refresh_ttl_s",
    "device_code_ttl_s",
    "ws_revalidate_ms",
    "ws_max_per_user",
    "ws_max_per_ip",
    "retention_audit_auth_days",
    "retention_audit_days",
    "retention_telemetry_days",
    "retention_highlight_days",
    "retention_clip_object_days",
    "fingerprint_version",
];

/// What one instance publishes so that the others can tell they run the same configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// SHA-256 over the canonical encoding of [`FINGERPRINTED`].
    pub config_fp: Vec<u8>,
    /// `HMAC-SHA256(CSL_SECRET_KEY, "csl-kcv|v1")` truncated to 8 bytes.
    pub key_check: Vec<u8>,
}

impl Identity {
    /// The identity of this process: the configuration plus the process-wide environment
    /// policies (trusted proxies, retention).
    pub fn from_config(cfg: &Config) -> Self {
        Self::from_parts(
            cfg,
            crate::ratelimit::proxy_config(),
            &crate::account::RETENTION,
        )
    }

    /// [`Self::from_config`] with the process-wide policies given (tests vary them).
    pub fn from_parts(
        cfg: &Config,
        proxy: &crate::ratelimit::ProxyConfig,
        retention: &crate::account::RetentionPolicy,
    ) -> Self {
        let trusted = proxy
            .trusted
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let values: [(&str, String); 18] = [
            ("cluster_mode", format!("{:?}", cfg.cluster_mode)),
            ("trust_proxy", cfg.trust_proxy.to_string()),
            ("trusted_proxies", trusted),
            (
                "client_ip_header",
                proxy.client_ip_header.clone().unwrap_or_default(),
            ),
            ("refresh_grace_s", cfg.refresh_grace_s.to_string()),
            (
                "refresh_grace_allow_local_ip",
                cfg.refresh_grace_allow_local_ip.to_string(),
            ),
            ("access_ttl_s", cfg.access_ttl_s.to_string()),
            ("refresh_ttl_s", cfg.refresh_ttl_s.to_string()),
            ("device_code_ttl_s", cfg.device_code_ttl_s.to_string()),
            (
                "ws_revalidate_ms",
                cfg.ws_revalidate.as_millis().to_string(),
            ),
            ("ws_max_per_user", cfg.ws_max_per_user.to_string()),
            ("ws_max_per_ip", cfg.ws_max_per_ip.to_string()),
            (
                "retention_audit_auth_days",
                retention.audit_auth_days.to_string(),
            ),
            ("retention_audit_days", retention.audit_days.to_string()),
            (
                "retention_telemetry_days",
                retention.telemetry_days.to_string(),
            ),
            (
                "retention_highlight_days",
                retention.highlight_days.to_string(),
            ),
            (
                "retention_clip_object_days",
                retention.clip_object_days.to_string(),
            ),
            ("fingerprint_version", "1".to_owned()),
        ];
        debug_assert!(values.iter().map(|(k, _)| *k).eq(FINGERPRINTED));
        let mut h = Sha256::new();
        for (k, v) in &values {
            // Length-prefixed, so no value can run into the next name.
            h.update((k.len() as u32).to_be_bytes());
            h.update(k.as_bytes());
            h.update((v.len() as u32).to_be_bytes());
            h.update(v.as_bytes());
        }
        Self {
            config_fp: h.finalize().to_vec(),
            key_check: key_check(&cfg.secret_key),
        }
    }
}

/// `HMAC-SHA256(key, "csl-kcv|v1")` truncated to 8 bytes: a MAC over a fixed, domain-separated
/// label reveals nothing usable about the key.
pub fn key_check(key: &[u8; 32]) -> Vec<u8> {
    // INVARIANT: HMAC accepts keys of any length.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(b"csl-kcv|v1");
    mac.finalize().into_bytes()[..8].to_vec()
}

// ---------------------------------------------------------------------------- reads

fn live_secs() -> f64 {
    INSTANCE_LIVE.as_secs_f64()
}

/// `maintenance_job_panics` for the storage views. `single` mode: the local counter, as today.
/// `postgres` mode: the sum over every other row seen within 60 s plus this process's own
/// counter, which for one instance equals today's value (the own row may be up to one upsert
/// old, so the local value is used for it).
pub async fn summed_job_panics(state: &AppState) -> Result<u64, sqlx::Error> {
    let own = job_panics();
    if state.cfg.cluster_mode != ClusterMode::Postgres {
        return Ok(own);
    }
    let me = state.bus.pg().map(|b| b.instance());
    let others: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(job_panics), 0)::bigint FROM api_instances
          WHERE ($1::uuid IS NULL OR id <> $1)
            AND last_seen_at > clock_timestamp() - make_interval(secs => $2::float8)",
    )
    .bind(me)
    .bind(live_secs())
    .fetch_one(&state.db)
    .await?;
    Ok(own.saturating_add(u64::try_from(others).unwrap_or(0)))
}

/// `pg_notification_queue_usage()` (a fraction `0..=1`) in parts per million, rounded up so a
/// non-empty queue never reads 0.
pub fn ppm_from_usage(usage: f64) -> u32 {
    if !usage.is_finite() || usage <= 0.0 {
        return 0;
    }
    ((usage * 1_000_000.0).ceil().min(1_000_000.0)) as u32
}

/// Is a live row listing `role` whose `leader_pid` holds the role's lock (RE-16)? Returns the
/// row's `maintenance_since` age in seconds when it has one.
async fn leader_present(db: &PgPool, role: Role) -> Result<Option<Option<f64>>, sqlx::Error> {
    let key = role.key();
    let row: Option<(Option<f64>,)> = sqlx::query_as(
        "SELECT extract(epoch FROM clock_timestamp() - i.maintenance_since)::float8
           FROM api_instances i
          WHERE i.last_seen_at > clock_timestamp() - make_interval(secs => $1::float8)
            AND $2::text = ANY (i.roles)
            AND i.leader_pid IS NOT NULL
            AND EXISTS (SELECT 1 FROM pg_locks l
                         WHERE l.locktype = 'advisory' AND l.granted AND l.objsubid = 1
                           AND l.database = (SELECT oid FROM pg_database
                                              WHERE datname = current_database())
                           AND l.classid = (($3::bigint >> 32) & 4294967295)::oid
                           AND l.objid = ($3::bigint & 4294967295)::oid
                           AND l.pid = i.leader_pid)
          ORDER BY i.maintenance_since NULLS LAST
          LIMIT 1",
    )
    .bind(live_secs())
    .bind(role.name())
    .bind(key)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(t,)| t))
}

/// The leader-only jobs with their configured interval (`None` = disabled).
fn jobs(state: &AppState) -> [(&'static str, Option<Duration>); 4] {
    let m = &state.cfg.maintenance;
    [
        (JOB_PRUNE, m.prune_every),
        (JOB_PENDING_DELETIONS, m.deletions_every),
        (JOB_RETENTION, m.retention_every),
        (JOB_UPLOAD_REAPER, m.upload_reaper_every),
    ]
}

/// What the job rules of Decision 5 give: `(oldest age, stale jobs, disabled jobs)`.
///
/// `ages` holds `last_success_at` ages per job; `tenure` is the present maintenance leader's
/// tenure. A disabled job is counted and left out of the age. A job without a row has the age
/// of the leader's tenure, or none when there is no leader; a job without an age is not stale.
pub fn job_summary(
    jobs: &[(&'static str, Option<Duration>)],
    ages: &HashMap<String, f64>,
    tenure: Option<f64>,
) -> (Option<u64>, u32, u32) {
    let (mut oldest, mut stale, mut disabled) = (None::<u64>, 0u32, 0u32);
    for (job, every) in jobs {
        let Some(every) = every else {
            disabled += 1;
            continue;
        };
        let age = ages.get(*job).copied().or(tenure);
        let Some(age) = age else { continue };
        let age = age.max(0.0).floor() as u64;
        oldest = Some(oldest.map_or(age, |o| o.max(age)));
        if age > STALE_AFTER_INTERVALS.saturating_mul(every.as_secs()) {
            stale += 1;
        }
    }
    (oldest, stale, disabled)
}

/// [`cluster_health`] for the storage routes: an error omits the `cluster` object (and is
/// logged) instead of failing the whole route (R105-11).
pub async fn cluster_health_or_omit(state: &AppState) -> Option<ClusterHealth> {
    match cluster_health(state).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "cluster health unavailable; omitted from the storage report");
            None
        }
    }
}

/// The `cluster` object of the storage views, `None` in `single` mode (the field is absent).
/// Every value is read from the database, so any instance gives the same answer.
pub async fn cluster_health(state: &AppState) -> Result<Option<ClusterHealth>, sqlx::Error> {
    if state.cfg.cluster_mode != ClusterMode::Postgres {
        return Ok(None);
    }
    let db = &state.db;
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM api_instances
          WHERE last_seen_at > clock_timestamp() - make_interval(secs => $1::float8)",
    )
    .bind(live_secs())
    .fetch_one(db)
    .await?;
    let engine = leader_present(db, Role::Engine).await?;
    let maintenance = leader_present(db, Role::Maintenance).await?;
    let ages: Vec<(String, f64)> = sqlx::query_as(
        "SELECT job, extract(epoch FROM clock_timestamp() - last_success_at)::float8
           FROM maintenance_runs",
    )
    .fetch_all(db)
    .await?;
    let ages: HashMap<String, f64> = ages.into_iter().collect();
    let tenure = maintenance.flatten();
    let (oldest_job_age_s, stale_jobs, disabled_jobs) = job_summary(&jobs(state), &ages, tenure);
    let stats_age: Option<f64> = sqlx::query_scalar(
        "SELECT extract(epoch FROM clock_timestamp() - written_at)::float8
           FROM engine_stats_snapshots WHERE id = 1",
    )
    .fetch_optional(db)
    .await?;
    let usage: f64 = sqlx::query_scalar("SELECT pg_notification_queue_usage()")
        .fetch_one(db)
        .await?;
    let mismatch: bool = sqlx::query_scalar(
        "SELECT count(DISTINCT config_fp) > 1 OR count(DISTINCT key_check) > 1
           FROM api_instances
          WHERE last_seen_at > clock_timestamp() - make_interval(secs => $1::float8)",
    )
    .bind(live_secs())
    .fetch_one(db)
    .await?;
    Ok(Some(ClusterHealth {
        live_instances: u32::try_from(live).unwrap_or(u32::MAX),
        engine_leader_present: engine.is_some(),
        maintenance_leader_present: maintenance.is_some(),
        oldest_job_age_s,
        stale_jobs,
        disabled_jobs,
        engine_stats_age_s: stats_age.map(|a| a.max(0.0).floor() as u64),
        notify_queue_ppm: ppm_from_usage(usage),
        config_mismatch: mismatch,
    }))
}

/// Which of the two published checks differ between this instance and any other live row
/// (the `error` log of Decision 7). `(config_fp differs, key_check differs)`; a row without a
/// value (an instance that does not publish one) is not compared.
pub async fn identity_mismatch(
    db: &PgPool,
    me: uuid::Uuid,
    own: &Identity,
) -> Result<(bool, bool), sqlx::Error> {
    sqlx::query_as(
        "SELECT COALESCE(bool_or(config_fp IS NOT NULL AND config_fp <> $2), false),
                COALESCE(bool_or(key_check IS NOT NULL AND key_check <> $3), false)
           FROM api_instances
          WHERE id <> $1
            AND last_seen_at > clock_timestamp() - make_interval(secs => $4::float8)",
    )
    .bind(me)
    .bind(&own.config_fp)
    .bind(&own.key_check)
    .bind(live_secs())
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::RetentionPolicy;
    use crate::ratelimit::ProxyConfig;

    fn cfg() -> Config {
        Config::with_defaults("postgres://x/y", "http://localhost", [7u8; 32])
    }

    #[test]
    fn the_fingerprinted_settings_are_pinned_and_none_is_a_secret() {
        // Adding or removing a setting is a reviewed change: update this list on purpose.
        assert_eq!(
            FINGERPRINTED,
            [
                "cluster_mode",
                "trust_proxy",
                "trusted_proxies",
                "client_ip_header",
                "refresh_grace_s",
                "refresh_grace_allow_local_ip",
                "access_ttl_s",
                "refresh_ttl_s",
                "device_code_ttl_s",
                "ws_revalidate_ms",
                "ws_max_per_user",
                "ws_max_per_ip",
                "retention_audit_auth_days",
                "retention_audit_days",
                "retention_telemetry_days",
                "retention_highlight_days",
                "retention_clip_object_days",
                "fingerprint_version",
            ]
        );
        for name in FINGERPRINTED {
            for secret in ["secret", "key", "password", "token", "url", "api_key"] {
                assert!(
                    !name.contains(secret),
                    "{name} looks like a secret; secrets use a keyed check, never the fingerprint"
                );
            }
        }
    }

    #[test]
    fn a_setting_changes_the_fingerprint_and_a_secret_only_the_key_check() {
        let proxy = ProxyConfig::default();
        let ret = RetentionPolicy::default();
        let base = Identity::from_parts(&cfg(), &proxy, &ret);
        assert_eq!(base, Identity::from_parts(&cfg(), &proxy, &ret));

        let mut c = cfg();
        c.refresh_grace_s = 60;
        let g = Identity::from_parts(&c, &proxy, &ret);
        assert_ne!(g.config_fp, base.config_fp);
        assert_eq!(g.key_check, base.key_check);

        let p2 = ProxyConfig {
            trusted: vec![crate::ratelimit::IpNet::parse("10.0.0.0/8").unwrap()],
            client_ip_header: None,
        };
        assert_ne!(
            Identity::from_parts(&cfg(), &p2, &ret).config_fp,
            base.config_fp
        );
        let mut r2 = RetentionPolicy::default();
        r2.audit_days += 1;
        assert_ne!(
            Identity::from_parts(&cfg(), &proxy, &r2).config_fp,
            base.config_fp
        );

        // Settings the fingerprint does not cover leave it alone: the database URL (it carries
        // a password), the secret key, the Steam API key.
        let mut c = cfg();
        c.database_url = "postgres://user:other-password@h/db".into();
        c.steam_api_key = Some("steam-key".into());
        let same = Identity::from_parts(&c, &proxy, &ret);
        assert_eq!(same.config_fp, base.config_fp);

        let mut c = cfg();
        c.secret_key = [8u8; 32];
        let k = Identity::from_parts(&c, &proxy, &ret);
        assert_eq!(
            k.config_fp, base.config_fp,
            "a secret is not in the fingerprint"
        );
        assert_ne!(k.key_check, base.key_check);
        assert_eq!(k.key_check.len(), 8);
    }

    #[test]
    fn the_queue_usage_rounds_up_and_clamps() {
        assert_eq!(ppm_from_usage(0.0), 0);
        assert_eq!(ppm_from_usage(1e-9), 1);
        assert_eq!(ppm_from_usage(0.0123456), 12_346);
        assert_eq!(ppm_from_usage(1.0), 1_000_000);
        assert_eq!(ppm_from_usage(3.0), 1_000_000);
        assert_eq!(ppm_from_usage(f64::NAN), 0);
    }

    #[test]
    fn job_ages_follow_the_decision_5_rules() {
        let s = Duration::from_secs;
        let jobs = [
            (JOB_PRUNE, Some(s(10))),
            (JOB_PENDING_DELETIONS, Some(s(100))),
            (JOB_RETENTION, None),
            (JOB_UPLOAD_REAPER, Some(s(1000))),
        ];
        // No rows and no leader: no age, nothing stale, one disabled job.
        assert_eq!(job_summary(&jobs, &HashMap::new(), None), (None, 0, 1));
        // No rows, a leader for 31 s: prune (31 > 30) is stale, the others are not.
        assert_eq!(
            job_summary(&jobs, &HashMap::new(), Some(31.9)),
            (Some(31), 1, 1)
        );
        // A job with a row uses its own age, whatever the tenure.
        let ages = HashMap::from([
            (JOB_PRUNE.to_owned(), 5.0),
            (JOB_UPLOAD_REAPER.to_owned(), 4000.0),
        ]);
        assert_eq!(job_summary(&jobs, &ages, Some(31.0)), (Some(4000), 1, 1));
        // A disabled job with an old row is left out of the age.
        let ages = HashMap::from([(JOB_RETENTION.to_owned(), 99999.0)]);
        assert_eq!(job_summary(&jobs, &ages, None), (None, 0, 1));
        // All disabled.
        let all_off = [(JOB_PRUNE, None), (JOB_RETENTION, None)];
        assert_eq!(
            job_summary(&all_off, &HashMap::new(), Some(5.0)),
            (None, 0, 2)
        );
    }
}
