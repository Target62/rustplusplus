//! Runtime configuration, read from environment variables and validated at startup.

use base64::Engine;
use std::net::SocketAddr;
use std::time::Duration;

/// Invalid or missing configuration (T2.15, m-12: a typed library error; only the binary uses
/// `anyhow`). The message names the variable and what is wrong with it; it never contains a
/// secret value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

pub type ConfigResult<T> = Result<T, ConfigError>;

/// `format!` into a [`ConfigError`].
macro_rules! config_err {
    ($($arg:tt)*) => { $crate::config::ConfigError(format!($($arg)*)) };
}
/// Return early with a [`ConfigError`].
macro_rules! bail {
    ($($arg:tt)*) => { return Err($crate::config::config_err!($($arg)*)) };
}
pub(crate) use {bail, config_err};

/// `anyhow::Context`-like helper for [`ConfigError`]: the message, then the underlying error.
pub(crate) trait Context<T> {
    fn context(self, msg: &str) -> ConfigResult<T>;
    fn with_context<M: Into<String>>(self, msg: impl FnOnce() -> M) -> ConfigResult<T>;
}

impl<T, E: std::fmt::Display> Context<T> for Result<T, E> {
    fn context(self, msg: &str) -> ConfigResult<T> {
        self.map_err(|e| ConfigError(format!("{msg}: {e}")))
    }
    fn with_context<M: Into<String>>(self, msg: impl FnOnce() -> M) -> ConfigResult<T> {
        self.map_err(|e| ConfigError(format!("{}: {e}", msg().into())))
    }
}

impl<T> Context<T> for Option<T> {
    fn context(self, msg: &str) -> ConfigResult<T> {
        self.ok_or_else(|| ConfigError(msg.to_owned()))
    }
    fn with_context<M: Into<String>>(self, msg: impl FnOnce() -> M) -> ConfigResult<T> {
        self.ok_or_else(|| ConfigError(msg().into()))
    }
}

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
/// S3/R2 minimum multipart part size (all but the last part).
pub const MIN_PART_SIZE: u64 = 5 * MIB;
/// S3/R2 maximum number of parts.
pub const MAX_PARTS: u64 = 10_000;
/// Presigned part URLs live at most this long (SECURITY.md).
pub const MAX_PRESIGN_TTL_S: u64 = 900;
/// Bounds of `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` (F-34): at least a minute (the engine also needs
/// more than its reorder window + clock grace), at most the 72 h ingest age limit.
const MIN_EVENT_AGE_MS: i64 = 60_000;
const MAX_EVENT_AGE_MS: i64 = 72 * 3_600_000;

/// `CSL_CLUSTER_MODE` (ADR-0018, Decision 1): how this process behaves next to other API
/// instances on the same database. All instances of one deployment use the same mode, and the
/// mode is only switched at N = 1 (see the ADR's rollout rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClusterMode {
    /// Today's behaviour: direct hub calls, in-process engine, maintenance in the process.
    /// Exactly one instance per database.
    #[default]
    Single,
    /// Cross-instance delivery over `LISTEN/NOTIFY`, singleton roles by advisory lock
    /// (ADR-0018 phases 1 and 2; refused at startup until they are implemented, see
    /// [`crate::cluster::check_startup`]).
    Postgres,
}

impl ClusterMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Postgres => "postgres",
        }
    }
}

impl std::str::FromStr for ClusterMode {
    type Err = ConfigError;

    /// Exact lowercase names only: a typo must never fall back to `single` silently.
    fn from_str(s: &str) -> ConfigResult<Self> {
        match s {
            "single" => Ok(Self::Single),
            "postgres" => Ok(Self::Postgres),
            other => bail!("CSL_CLUSTER_MODE must be \"single\" or \"postgres\", got {other:?}"),
        }
    }
}

/// Largest `CSL_WS_REVALIDATE_S` in `postgres` mode: it is the revocation backstop there
/// (ADR-0018 Decision 2, "Revocation bound"). `single` keeps `1..=3600`.
pub const MAX_WS_REVALIDATE_S_POSTGRES: u64 = 60;

/// Object-storage settings (`CSL_R2_*`). Maps 1:1 onto `csl_storage::R2Config`.
#[derive(Clone)]
pub struct R2Config {
    /// Cloudflare account id; only used to derive the endpoint when `CSL_R2_ENDPOINT` is unset.
    pub account_id: Option<String>,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub bucket: String,
    /// S3 endpoint: `CSL_R2_ENDPOINT`, or `https://<account_id>.r2.cloudflarestorage.com`.
    pub endpoint: String,
    /// `CSL_R2_REGION` (R2 only accepts `auto`).
    pub region: String,
    /// `CSL_R2_PATH_STYLE` (default true).
    pub path_style: bool,
}

impl std::fmt::Debug for R2Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("R2Config")
            .field("bucket", &self.bucket)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl R2Config {
    /// The `csl-storage` configuration for this backend configuration.
    pub fn storage_config(&self) -> csl_storage::R2Config {
        csl_storage::R2Config {
            endpoint: self.endpoint.clone(),
            bucket: self.bucket.clone(),
            region: self.region.clone(),
            access_key_id: self.access_key_id.clone(),
            secret_access_key: csl_storage::Secret::new(self.secret_access_key.clone()),
            path_style: self.path_style,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub bind_addr: SocketAddr,
    pub database_url: String,
    /// ADR-0018: `CSL_CLUSTER_MODE` (default `single`).
    pub cluster_mode: ClusterMode,
    /// ADR-0018: `CSL_DATABASE_SESSION_URL`, the explicit value only; use
    /// [`Config::session_url`], which falls back to `database_url`. For the connections that
    /// need a real session (the guard lock now; the listener and the leader session in phases
    /// 1 and 2): `LISTEN` and session advisory locks do not work through a transaction-mode
    /// pooler.
    pub database_session_url: Option<String>,
    pub db_max_connections: u32,
    /// Externally visible base URL (no trailing slash), e.g. `https://api.example.com`.
    pub public_base_url: String,
    /// 32-byte key encrypting game-server HMAC secrets at rest.
    pub secret_key: [u8; 32],
    pub admin_origins: Vec<String>,
    pub steam_api_key: Option<String>,
    /// Steam OpenID endpoint. Default: `https://steamcommunity.com/openid/login`.
    pub steam_openid_endpoint: String,
    /// Steam Web API base. Default: `https://api.steampowered.com`.
    pub steam_api_base_url: String,
    /// SteamID64s that receive the `admin` role on login (bootstrap of the first admin).
    pub bootstrap_admin_steam_ids: Vec<u64>,
    pub r2: Option<R2Config>,
    /// Directory holding the built admin SPA (`CSL_ADMIN_DIR`); served under `/admin`.
    pub admin_dir: Option<std::path::PathBuf>,
    /// Apply embedded migrations at startup (`CSL_AUTO_MIGRATE`, default true). With `false`
    /// the process refuses to start while migrations are pending (run `csl-api migrate`).
    pub auto_migrate: bool,
    /// Highlight engine `tick(now)` period (`CSL_HIGHLIGHT_TICK_MS`, AGENT-04: 250..=1000).
    pub highlight_tick: Duration,
    /// How often dirty highlight-engine snapshots are persisted (`CSL_HIGHLIGHT_SNAPSHOT_S`).
    pub highlight_snapshot_every: Duration,
    /// F-34: the highlight engine ignores events older than this at receive time
    /// (`CSL_HIGHLIGHT_MAX_EVENT_AGE_MS`, default 600000 = 10 min, 60000..=259200000; the upper
    /// bound is the 72 h age limit of telemetry ingest itself). Counted in
    /// `ignored_stale` (`GET /v1/admin/stats/telemetry`).
    pub highlight_max_event_age_ms: i64,
    /// Trust the last `X-Forwarded-For` entry as the client IP (only behind a proxy you control).
    pub trust_proxy: bool,
    /// TLS is terminated by a proxy/edge in front of the API (`CSL_TLS_TERMINATED_UPSTREAM`,
    /// default false). Only then does the API send
    /// `Strict-Transport-Security: max-age=31536000; includeSubDomains` (F-25 / SEC-030).
    pub tls_terminated_upstream: bool,
    /// Periodic jobs (`CSL_MAINT_*`), see [`crate::maintenance`].
    pub maintenance: crate::maintenance::MaintenanceConfig,
    /// F-25: global cap on the declared bytes of all active multipart uploads
    /// (`CSL_UPLOAD_INFLIGHT_MAX_BYTES`, default 256 GiB; `0` disables). Over the cap, new
    /// uploads get `429 rate_limited` (`reason: upload_capacity`) with `Retry-After`.
    pub upload_inflight_max_bytes: u64,
    /// Active uploads created longer ago than this no longer count towards the cap (abandoned;
    /// the bucket lifecycle aborts them) (`CSL_UPLOAD_INFLIGHT_STALE_S`, default 12 h).
    pub upload_inflight_stale: Duration,
    /// F-77: an upload still in `created`/`uploading` this long after it was created is
    /// reaped by the maintenance job (`CSL_UPLOAD_REAP_AFTER_S`, default 3 days = the bucket's
    /// abort-incomplete-multipart lifecycle, `infra/terraform/r2` `multipart_abort_after_days`;
    /// 1 h..=365 d and at least `CSL_UPLOAD_INFLIGHT_STALE_S`).
    pub upload_reap_after: Duration,
    /// m-8: how long `DELETE /v1/me` spends deleting the account's objects before it answers;
    /// what is left stays queued for the maintenance job. Below the 30 s request timeout so a
    /// slow store never turns an erasure into a 504. Not an environment variable (tests).
    pub account_delete_inline_budget: Duration,

    /// ADR-0017: refresh retry window G in seconds (`CSL_REFRESH_GRACE_S`): `0` (default, off,
    /// exactly the previous behaviour) or `30..=120` and below `access_ttl_s`. Turn it on only
    /// after the deployment's client-IP resolution was verified (runbook gate).
    pub refresh_grace_s: u64,
    /// `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP`: arm the window for private/loopback client addresses
    /// too (tests and LAN deployments only; default false, a startup `warn!` when set).
    pub refresh_grace_allow_local_ip: bool,
    pub access_ttl_s: u64,
    pub refresh_ttl_s: u64,
    pub device_code_ttl_s: u64,
    pub device_poll_interval_s: u32,

    pub max_clip_bytes: u64,
    pub user_quota_bytes: u64,
    pub default_part_size: u64,
    pub presign_ttl_s: u64,
    pub download_ttl_s: u64,

    pub rl_auth_ip_per_min: u32,
    pub rl_device_poll_ip_per_min: u32,
    pub rl_presign_user_per_min: u32,

    pub json_body_limit: usize,
    pub telemetry_body_limit: usize,
    pub request_timeout: Duration,

    pub ws_heartbeat: Duration,
    pub ws_idle_timeout: Duration,
    /// How often a socket re-checks that its token family is still valid
    /// (`CSL_WS_REVALIDATE_S`, default 60, 1..=3600). Backstop only: revocations made on this
    /// instance are pushed immediately (F-31).
    pub ws_revalidate: Duration,
    pub ws_queue: usize,
    /// SEC-021: concurrent sockets per user (`CSL_WS_MAX_PER_USER`, default 8, 1..=1000).
    pub ws_max_per_user: usize,
    /// SEC-021: concurrent sockets per client IP bucket, IPv4 /32 or IPv6 /64
    /// (`CSL_WS_MAX_PER_IP`, default 64, 1..=100000). LAN events behind one NAT need headroom.
    pub ws_max_per_ip: usize,
    /// SEC-021: WebSocket upgrade attempts per client IP bucket and minute, counted before
    /// authentication (`CSL_RL_WS_UPGRADE_IP_PER_MIN`, default 120).
    pub rl_ws_upgrade_ip_per_min: u32,
    /// SEC-021: WebSocket upgrades per user and minute (`CSL_RL_WS_UPGRADE_USER_PER_MIN`,
    /// default 30).
    pub rl_ws_upgrade_user_per_min: u32,
    /// ADR-0016: requests per minute per monitoring credential (`CSL_RL_MONITOR_PER_MIN`, 30).
    pub rl_monitor_per_min: u32,
}

impl std::fmt::Debug for Config {
    // Never print secrets.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("bind_addr", &self.bind_addr)
            .field("public_base_url", &self.public_base_url)
            .field(
                "steam_api_key",
                &self.steam_api_key.as_ref().map(|_| "<set>"),
            )
            .field("r2", &self.r2.as_ref().map(|r| &r.bucket))
            .finish_non_exhaustive()
    }
}

impl Config {
    /// Defaults for everything optional; the three required values are explicit.
    pub fn with_defaults(
        database_url: impl Into<String>,
        public_base_url: impl Into<String>,
        secret_key: [u8; 32],
    ) -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], 8080)),
            database_url: database_url.into(),
            cluster_mode: ClusterMode::Single,
            database_session_url: None,
            db_max_connections: 20,
            public_base_url: public_base_url.into().trim_end_matches('/').to_owned(),
            secret_key,
            admin_origins: vec![],
            steam_api_key: None,
            steam_openid_endpoint: "https://steamcommunity.com/openid/login".into(),
            steam_api_base_url: "https://api.steampowered.com".into(),
            bootstrap_admin_steam_ids: vec![],
            r2: None,
            admin_dir: None,
            auto_migrate: true,
            highlight_tick: Duration::from_millis(500),
            highlight_snapshot_every: Duration::from_secs(5),
            highlight_max_event_age_ms: csl_highlights::EngineConfig::default()
                .ingest
                .max_event_age_ms,
            trust_proxy: false,
            tls_terminated_upstream: false,
            maintenance: crate::maintenance::MaintenanceConfig::default(),
            upload_inflight_max_bytes: 256 * GIB,
            upload_inflight_stale: Duration::from_secs(12 * 3600),
            upload_reap_after: Duration::from_secs(3 * 86_400),
            account_delete_inline_budget: Duration::from_secs(10),
            refresh_grace_s: 0,
            refresh_grace_allow_local_ip: false,
            access_ttl_s: 15 * 60,
            refresh_ttl_s: 60 * 24 * 3600,
            device_code_ttl_s: 600,
            device_poll_interval_s: 5,
            max_clip_bytes: 4 * GIB,
            user_quota_bytes: 50 * GIB,
            default_part_size: 16 * MIB,
            presign_ttl_s: MAX_PRESIGN_TTL_S,
            download_ttl_s: 600,
            rl_auth_ip_per_min: 60,
            rl_device_poll_ip_per_min: 600,
            rl_presign_user_per_min: 120,
            json_body_limit: 256 * 1024,
            telemetry_body_limit: 1024 * 1024,
            request_timeout: Duration::from_secs(30),
            ws_heartbeat: Duration::from_secs(20),
            ws_idle_timeout: Duration::from_secs(60),
            ws_revalidate: Duration::from_secs(60),
            ws_queue: 256,
            ws_max_per_user: 8,
            ws_max_per_ip: 64,
            rl_ws_upgrade_ip_per_min: 120,
            rl_ws_upgrade_user_per_min: 30,
            rl_monitor_per_min: 30,
        }
    }

    /// The highlight engine configuration: library defaults plus the `CSL_HIGHLIGHT_*`
    /// overrides (F-34).
    pub fn highlight_engine_config(&self) -> csl_highlights::EngineConfig {
        let mut e = csl_highlights::EngineConfig::default();
        e.ingest.max_event_age_ms = self.highlight_max_event_age_ms;
        e
    }

    /// The URL of the dedicated session connections (ADR-0018 Decision 1):
    /// `CSL_DATABASE_SESSION_URL`, else `CSL_DATABASE_URL`.
    pub fn session_url(&self) -> &str {
        self.database_session_url
            .as_deref()
            .unwrap_or(&self.database_url)
    }

    pub fn from_env() -> ConfigResult<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Build from any key lookup (env in production, a map in tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> ConfigResult<Self> {
        let req = |k: &str| {
            get(k)
                .filter(|v| !v.trim().is_empty())
                .with_context(|| format!("missing required environment variable {k}"))
        };
        let opt = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        fn num<T: std::str::FromStr>(k: &str, v: Option<String>, default: T) -> ConfigResult<T> {
            match v {
                None => Ok(default),
                Some(s) => s
                    .parse()
                    .map_err(|_| config_err!("invalid value for {k}: {s:?}")),
            }
        }

        let mut c = Self::with_defaults(
            req("CSL_DATABASE_URL")?,
            req("CSL_PUBLIC_BASE_URL")?,
            parse_secret_key(&req("CSL_SECRET_KEY")?)?,
        );
        if let Some(v) = opt("CSL_BIND_ADDR") {
            c.bind_addr = v.parse().with_context(|| "invalid CSL_BIND_ADDR")?;
        }
        if let Some(v) = opt("CSL_CLUSTER_MODE") {
            c.cluster_mode = v.parse()?;
        }
        c.database_session_url = opt("CSL_DATABASE_SESSION_URL");
        c.db_max_connections = num(
            "CSL_DB_MAX_CONNECTIONS",
            opt("CSL_DB_MAX_CONNECTIONS"),
            c.db_max_connections,
        )?;
        if let Some(v) = opt("CSL_ADMIN_ORIGINS") {
            c.admin_origins = v
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
                .collect();
        }
        c.steam_api_key = opt("CSL_STEAM_API_KEY");
        if let Some(v) = opt("CSL_STEAM_OPENID_ENDPOINT") {
            c.steam_openid_endpoint = v;
        }
        if let Some(v) = opt("CSL_STEAM_API_BASE_URL") {
            c.steam_api_base_url = v.trim_end_matches('/').to_owned();
        }
        if let Some(v) = opt("CSL_BOOTSTRAP_ADMIN_STEAM_IDS") {
            c.bootstrap_admin_steam_ids = v
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.parse::<u64>().with_context(|| {
                        format!("invalid steam id {s:?} in CSL_BOOTSTRAP_ADMIN_STEAM_IDS")
                    })
                })
                .collect::<ConfigResult<_>>()?;
        }
        c.r2 = parse_r2(&opt)?;
        if let Some(v) = opt("CSL_ADMIN_DIR") {
            let dir = std::path::PathBuf::from(v);
            if dir.join("index.html").is_file() {
                c.admin_dir = Some(dir);
            } else {
                // The image always sets CSL_ADMIN_DIR, even when built without the SPA.
                tracing::warn!(dir = %dir.display(), "CSL_ADMIN_DIR has no index.html: /admin is not served");
            }
        }
        if let Some(v) = opt("CSL_AUTO_MIGRATE") {
            c.auto_migrate = parse_bool("CSL_AUTO_MIGRATE", &v)?;
        }
        let tick_ms: u64 = num("CSL_HIGHLIGHT_TICK_MS", opt("CSL_HIGHLIGHT_TICK_MS"), 500)?;
        if !(100..=5_000).contains(&tick_ms) {
            bail!("CSL_HIGHLIGHT_TICK_MS must be 100..=5000 (AGENT-04 recommends 250..=1000)");
        }
        c.highlight_tick = Duration::from_millis(tick_ms);
        c.highlight_snapshot_every = Duration::from_secs(num(
            "CSL_HIGHLIGHT_SNAPSHOT_S",
            opt("CSL_HIGHLIGHT_SNAPSHOT_S"),
            5,
        )?);
        c.highlight_max_event_age_ms = num(
            "CSL_HIGHLIGHT_MAX_EVENT_AGE_MS",
            opt("CSL_HIGHLIGHT_MAX_EVENT_AGE_MS"),
            c.highlight_max_event_age_ms,
        )?;
        c.trust_proxy = matches!(opt("CSL_TRUST_PROXY").as_deref(), Some("1" | "true"));
        if let Some(v) = opt("CSL_TLS_TERMINATED_UPSTREAM") {
            c.tls_terminated_upstream = parse_bool("CSL_TLS_TERMINATED_UPSTREAM", &v)?;
        }
        c.maintenance = crate::maintenance::MaintenanceConfig::from_lookup(&opt)?;
        c.upload_inflight_max_bytes = num(
            "CSL_UPLOAD_INFLIGHT_MAX_BYTES",
            opt("CSL_UPLOAD_INFLIGHT_MAX_BYTES"),
            c.upload_inflight_max_bytes,
        )?;
        c.upload_inflight_stale = Duration::from_secs(num(
            "CSL_UPLOAD_INFLIGHT_STALE_S",
            opt("CSL_UPLOAD_INFLIGHT_STALE_S"),
            c.upload_inflight_stale.as_secs(),
        )?);
        c.upload_reap_after = Duration::from_secs(num(
            "CSL_UPLOAD_REAP_AFTER_S",
            opt("CSL_UPLOAD_REAP_AFTER_S"),
            c.upload_reap_after.as_secs(),
        )?);
        c.access_ttl_s = num("CSL_ACCESS_TTL_S", opt("CSL_ACCESS_TTL_S"), c.access_ttl_s)?;
        c.refresh_grace_s = num(
            "CSL_REFRESH_GRACE_S",
            opt("CSL_REFRESH_GRACE_S"),
            c.refresh_grace_s,
        )?;
        if let Some(v) = opt("CSL_REFRESH_GRACE_ALLOW_LOCAL_IP") {
            c.refresh_grace_allow_local_ip = parse_bool("CSL_REFRESH_GRACE_ALLOW_LOCAL_IP", &v)?;
        }
        c.refresh_ttl_s = num(
            "CSL_REFRESH_TTL_S",
            opt("CSL_REFRESH_TTL_S"),
            c.refresh_ttl_s,
        )?;
        c.max_clip_bytes = num(
            "CSL_MAX_CLIP_BYTES",
            opt("CSL_MAX_CLIP_BYTES"),
            c.max_clip_bytes,
        )?;
        c.user_quota_bytes = num(
            "CSL_USER_QUOTA_BYTES",
            opt("CSL_USER_QUOTA_BYTES"),
            c.user_quota_bytes,
        )?;
        c.default_part_size = num(
            "CSL_PART_SIZE_BYTES",
            opt("CSL_PART_SIZE_BYTES"),
            c.default_part_size,
        )?;
        c.presign_ttl_s = num(
            "CSL_PRESIGN_TTL_S",
            opt("CSL_PRESIGN_TTL_S"),
            c.presign_ttl_s,
        )?;
        c.rl_auth_ip_per_min = num(
            "CSL_RL_AUTH_IP_PER_MIN",
            opt("CSL_RL_AUTH_IP_PER_MIN"),
            c.rl_auth_ip_per_min,
        )?;
        c.rl_device_poll_ip_per_min = num(
            "CSL_RL_DEVICE_POLL_IP_PER_MIN",
            opt("CSL_RL_DEVICE_POLL_IP_PER_MIN"),
            c.rl_device_poll_ip_per_min,
        )?;
        c.rl_presign_user_per_min = num(
            "CSL_RL_PRESIGN_USER_PER_MIN",
            opt("CSL_RL_PRESIGN_USER_PER_MIN"),
            c.rl_presign_user_per_min,
        )?;
        // F-31: revocations are pushed to sockets at once; this periodic re-check is the
        // backstop (other API instances, family expiry).
        let revalidate_s: u64 = num(
            "CSL_WS_REVALIDATE_S",
            opt("CSL_WS_REVALIDATE_S"),
            c.ws_revalidate.as_secs(),
        )?;
        if !(1..=3600).contains(&revalidate_s) {
            bail!("CSL_WS_REVALIDATE_S must be 1..=3600");
        }
        c.ws_revalidate = Duration::from_secs(revalidate_s);
        // SEC-021: socket caps and upgrade rate limits.
        c.ws_max_per_user = num(
            "CSL_WS_MAX_PER_USER",
            opt("CSL_WS_MAX_PER_USER"),
            c.ws_max_per_user,
        )?;
        if !(1..=1000).contains(&c.ws_max_per_user) {
            bail!("CSL_WS_MAX_PER_USER must be 1..=1000");
        }
        c.ws_max_per_ip = num(
            "CSL_WS_MAX_PER_IP",
            opt("CSL_WS_MAX_PER_IP"),
            c.ws_max_per_ip,
        )?;
        if !(1..=100_000).contains(&c.ws_max_per_ip) {
            bail!("CSL_WS_MAX_PER_IP must be 1..=100000");
        }
        c.rl_ws_upgrade_ip_per_min = num(
            "CSL_RL_WS_UPGRADE_IP_PER_MIN",
            opt("CSL_RL_WS_UPGRADE_IP_PER_MIN"),
            c.rl_ws_upgrade_ip_per_min,
        )?;
        c.rl_ws_upgrade_user_per_min = num(
            "CSL_RL_WS_UPGRADE_USER_PER_MIN",
            opt("CSL_RL_WS_UPGRADE_USER_PER_MIN"),
            c.rl_ws_upgrade_user_per_min,
        )?;
        if c.rl_ws_upgrade_ip_per_min == 0 || c.rl_ws_upgrade_user_per_min == 0 {
            bail!("CSL_RL_WS_UPGRADE_*_PER_MIN must be positive");
        }
        c.rl_monitor_per_min = num(
            "CSL_RL_MONITOR_PER_MIN",
            opt("CSL_RL_MONITOR_PER_MIN"),
            c.rl_monitor_per_min,
        )?;
        if c.rl_monitor_per_min == 0 {
            bail!("CSL_RL_MONITOR_PER_MIN must be positive");
        }
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> ConfigResult<()> {
        let url = url::Url::parse(&self.public_base_url)
            .with_context(|| "CSL_PUBLIC_BASE_URL is not a valid URL")?;
        let host = url.host_str().context("CSL_PUBLIC_BASE_URL has no host")?;
        let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
        match url.scheme() {
            "https" => {}
            "http" if local => {}
            _ => bail!("CSL_PUBLIC_BASE_URL must be https (http is allowed only for localhost)"),
        }
        if url.path() != "/" && !url.path().is_empty() {
            bail!("CSL_PUBLIC_BASE_URL must not contain a path");
        }
        if self.default_part_size < MIN_PART_SIZE || self.default_part_size > 5 * GIB {
            bail!("CSL_PART_SIZE_BYTES must be 5 MiB..=5 GiB (the S3/R2 part size limits)");
        }
        if self.presign_ttl_s == 0 || self.presign_ttl_s > MAX_PRESIGN_TTL_S {
            bail!("CSL_PRESIGN_TTL_S must be 1..=900");
        }
        if self.max_clip_bytes == 0 || self.max_clip_bytes > MAX_PARTS * 5 * GIB {
            bail!("CSL_MAX_CLIP_BYTES out of range");
        }
        if self.user_quota_bytes < self.max_clip_bytes {
            bail!("CSL_USER_QUOTA_BYTES must be >= CSL_MAX_CLIP_BYTES");
        }
        if self.upload_inflight_max_bytes != 0
            && self.upload_inflight_max_bytes < self.max_clip_bytes
        {
            bail!("CSL_UPLOAD_INFLIGHT_MAX_BYTES must be 0 (off) or >= CSL_MAX_CLIP_BYTES");
        }
        if self.upload_inflight_stale < Duration::from_secs(900) {
            bail!("CSL_UPLOAD_INFLIGHT_STALE_S must be at least 900 (presigned URL lifetime)");
        }
        if !(Duration::from_secs(3600)..=Duration::from_secs(365 * 86_400))
            .contains(&self.upload_reap_after)
        {
            bail!("CSL_UPLOAD_REAP_AFTER_S must be 3600..=31536000 (1 hour to 365 days)");
        }
        if self.upload_reap_after < self.upload_inflight_stale {
            bail!("CSL_UPLOAD_REAP_AFTER_S must be >= CSL_UPLOAD_INFLIGHT_STALE_S");
        }
        if self.tls_terminated_upstream && !self.public_base_url.starts_with("https://") {
            tracing::warn!(
                "CSL_TLS_TERMINATED_UPSTREAM is set but CSL_PUBLIC_BASE_URL is not https; \
                 browsers ignore HSTS on plain http"
            );
        }
        if !(MIN_EVENT_AGE_MS..=MAX_EVENT_AGE_MS).contains(&self.highlight_max_event_age_ms) {
            bail!(
                "CSL_HIGHLIGHT_MAX_EVENT_AGE_MS must be {MIN_EVENT_AGE_MS}..={MAX_EVENT_AGE_MS} \
                 (1 min .. 72 h)"
            );
        }
        self.highlight_engine_config()
            .validate()
            .map_err(|e| config_err!("invalid highlight engine configuration: {e}"))?;
        if self.access_ttl_s == 0 || self.refresh_ttl_s <= self.access_ttl_s {
            bail!("token TTLs invalid: refresh must outlive access");
        }
        // ADR-0017: 0 (off) or at least the clients' 30 s retry budget, and below the access TTL.
        if !(self.refresh_grace_s == 0 || (30..=120).contains(&self.refresh_grace_s))
            || self.refresh_grace_s >= self.access_ttl_s
        {
            bail!(
                "CSL_REFRESH_GRACE_S must be 0 (off) or 30..=120 and below CSL_ACCESS_TTL_S, \
                 got {}",
                self.refresh_grace_s
            );
        }
        self.validate_cluster()?;
        let steam = url::Url::parse(&self.steam_openid_endpoint)
            .with_context(|| "CSL_STEAM_OPENID_ENDPOINT is not a valid URL")?;
        if steam.scheme() != "https" && !matches!(steam.host_str(), Some("127.0.0.1" | "localhost"))
        {
            bail!("CSL_STEAM_OPENID_ENDPOINT must be https");
        }
        Ok(())
    }
}

/// A `postgres://` or `postgresql://` URL that sqlx can connect with (sqlx itself accepts any
/// scheme, which would only fail later at connect time).
pub(crate) fn is_pg_url(u: &str) -> bool {
    use std::str::FromStr;
    url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "postgres" | "postgresql"))
        && sqlx::postgres::PgConnectOptions::from_str(u).is_ok()
}

impl Config {
    /// ADR-0018 Decision 1: the settings that depend on `CSL_CLUSTER_MODE`. Messages name the
    /// variable and never echo a URL (it carries the database password).
    fn validate_cluster(&self) -> ConfigResult<()> {
        // A session URL that is set must parse in either mode (`single` mode's guard lock
        // connects with it); `postgres` mode also needs the effective URL to be usable.
        if let Some(u) = &self.database_session_url
            && !is_pg_url(u)
        {
            bail!(
                "CSL_DATABASE_SESSION_URL is not a valid PostgreSQL connection URL \
                 (postgres://user:password@host:port/database)"
            );
        }
        if self.cluster_mode == ClusterMode::Postgres {
            if !is_pg_url(self.session_url()) {
                bail!(
                    "CSL_CLUSTER_MODE=postgres needs a usable session URL: set \
                     CSL_DATABASE_SESSION_URL (or a valid CSL_DATABASE_URL) to a direct \
                     PostgreSQL connection, not a transaction-mode pooler"
                );
            }
            let s = self.ws_revalidate.as_secs();
            if s > MAX_WS_REVALIDATE_S_POSTGRES {
                bail!(
                    "CSL_WS_REVALIDATE_S must be at most {MAX_WS_REVALIDATE_S_POSTGRES} with \
                     CSL_CLUSTER_MODE=postgres (it is the revocation backstop), got {s}"
                );
            }
        }
        Ok(())
    }
}

fn parse_bool(name: &str, v: &str) -> ConfigResult<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => bail!("{name} must be true or false, got {other:?}"),
    }
}

/// `CSL_R2_*`: nothing set -> `None`; anything set -> everything required must be set, with a
/// message naming each missing variable (fail fast at startup, never a half-configured store).
fn parse_r2(opt: &impl Fn(&str) -> Option<String>) -> ConfigResult<Option<R2Config>> {
    const ALL: [&str; 7] = [
        "CSL_R2_ACCOUNT_ID",
        "CSL_R2_ENDPOINT",
        "CSL_R2_ACCESS_KEY_ID",
        "CSL_R2_SECRET_ACCESS_KEY",
        "CSL_R2_BUCKET",
        "CSL_R2_REGION",
        "CSL_R2_PATH_STYLE",
    ];
    if ALL.iter().all(|k| opt(k).is_none()) {
        return Ok(None);
    }
    let mut missing: Vec<&str> = [
        "CSL_R2_ACCESS_KEY_ID",
        "CSL_R2_SECRET_ACCESS_KEY",
        "CSL_R2_BUCKET",
    ]
    .into_iter()
    .filter(|k| opt(k).is_none())
    .collect();
    if opt("CSL_R2_ENDPOINT").is_none() && opt("CSL_R2_ACCOUNT_ID").is_none() {
        missing.push("CSL_R2_ENDPOINT (or CSL_R2_ACCOUNT_ID)");
    }
    if !missing.is_empty() {
        bail!(
            "incomplete object storage configuration: missing {}",
            missing.join(", ")
        );
    }
    let account_id = opt("CSL_R2_ACCOUNT_ID");
    let endpoint = match opt("CSL_R2_ENDPOINT") {
        Some(e) => e.trim_end_matches('/').to_owned(),
        None => format!(
            "https://{}.r2.cloudflarestorage.com",
            account_id.as_deref().unwrap_or_default()
        ),
    };
    let ep = url::Url::parse(&endpoint).with_context(|| "CSL_R2_ENDPOINT is not a valid URL")?;
    let local = matches!(ep.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if ep.scheme() != "https" && !(ep.scheme() == "http" && local) {
        bail!("CSL_R2_ENDPOINT must be https (http is allowed only for localhost emulators)");
    }
    let path_style = match opt("CSL_R2_PATH_STYLE") {
        Some(v) => parse_bool("CSL_R2_PATH_STYLE", &v)?,
        None => true,
    };
    let (Some(access_key_id), Some(secret_access_key), Some(bucket)) = (
        opt("CSL_R2_ACCESS_KEY_ID"),
        opt("CSL_R2_SECRET_ACCESS_KEY"),
        opt("CSL_R2_BUCKET"),
    ) else {
        bail!("incomplete object storage configuration");
    };
    Ok(Some(R2Config {
        account_id,
        access_key_id,
        secret_access_key,
        bucket,
        endpoint,
        region: opt("CSL_R2_REGION").unwrap_or_else(|| "auto".to_owned()),
        path_style,
    }))
}

/// 32 bytes as 64 hex chars or base64 (standard or URL-safe, padded or not).
pub fn parse_secret_key(s: &str) -> ConfigResult<[u8; 32]> {
    let s = s.trim();
    let bytes = if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex::decode(s).context("CSL_SECRET_KEY is not valid hex")?
    } else {
        let t = s.trim_end_matches('=');
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(t)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t))
            .context("CSL_SECRET_KEY must be 32 bytes encoded as hex or base64")?
    };
    bytes
        .try_into()
        .map_err(|_| config_err!("CSL_SECRET_KEY must decode to exactly 32 bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| m.get(k).cloned()
    }

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn minimal_env_parses() {
        let c = Config::from_lookup(env(&[
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com/"),
            ("CSL_SECRET_KEY", KEY),
        ]))
        .unwrap();
        assert_eq!(c.public_base_url, "https://api.example.com");
        assert!(c.r2.is_none());
        assert_eq!(c.max_clip_bytes, 4 * GIB);
        assert!(!c.tls_terminated_upstream);
        assert_eq!(c.upload_inflight_max_bytes, 256 * GIB);
        assert_eq!(
            c.maintenance,
            crate::maintenance::MaintenanceConfig::default()
        );
    }

    #[test]
    fn adr0017_refresh_grace_settings() {
        let base = [
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        let with = |extra: &[(&str, &str)]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            Config::from_lookup(env(&v))
        };
        let c = with(&[]).unwrap();
        assert_eq!(c.refresh_grace_s, 0, "default: the window is off");
        assert!(!c.refresh_grace_allow_local_ip);
        for ok in ["0", "30", "60", "120"] {
            assert_eq!(
                with(&[("CSL_REFRESH_GRACE_S", ok)])
                    .unwrap()
                    .refresh_grace_s,
                ok.parse::<u64>().unwrap()
            );
        }
        for bad in ["1", "29", "121", "900", "-5", "abc"] {
            assert!(with(&[("CSL_REFRESH_GRACE_S", bad)]).is_err(), "{bad}");
        }
        // below the access TTL
        assert!(with(&[("CSL_REFRESH_GRACE_S", "60"), ("CSL_ACCESS_TTL_S", "60")]).is_err());
        assert!(with(&[("CSL_REFRESH_GRACE_S", "60"), ("CSL_ACCESS_TTL_S", "61")]).is_ok());
        assert!(
            with(&[("CSL_REFRESH_GRACE_ALLOW_LOCAL_IP", "1")])
                .unwrap()
                .refresh_grace_allow_local_ip
        );
        assert!(with(&[("CSL_REFRESH_GRACE_ALLOW_LOCAL_IP", "maybe")]).is_err());
    }

    #[test]
    fn t28_settings_parse() {
        let c = Config::from_lookup(env(&[
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
            ("CSL_TLS_TERMINATED_UPSTREAM", "true"),
            ("CSL_UPLOAD_INFLIGHT_MAX_BYTES", "0"),
            ("CSL_UPLOAD_INFLIGHT_STALE_S", "3600"),
            ("CSL_UPLOAD_REAP_AFTER_S", "7200"),
            ("CSL_MAINT_DELETIONS_INTERVAL_S", "0"),
            ("CSL_MAINT_RETENTION_INTERVAL_S", "7200"),
            ("CSL_MAINT_RETENTION_BATCH", "50"),
        ]))
        .unwrap();
        assert!(c.tls_terminated_upstream);
        assert_eq!(c.upload_inflight_max_bytes, 0);
        assert_eq!(c.upload_inflight_stale, Duration::from_secs(3600));
        assert_eq!(c.upload_reap_after, Duration::from_secs(7200));
        assert_eq!(c.maintenance.deletions_every, None, "0 disables a job");
        assert_eq!(
            c.maintenance.retention_every,
            Some(Duration::from_secs(7200))
        );
        assert_eq!(c.maintenance.retention_batch, 50);
        assert_eq!(c.maintenance.prune_every, Some(Duration::from_secs(600)));
    }

    #[test]
    fn adr0016_monitor_rate_limit_setting() {
        let base = [
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        assert_eq!(
            Config::from_lookup(env(&base)).unwrap().rl_monitor_per_min,
            30
        );
        let mut with = base.to_vec();
        with.push(("CSL_RL_MONITOR_PER_MIN", "12"));
        assert_eq!(
            Config::from_lookup(env(&with)).unwrap().rl_monitor_per_min,
            12
        );
        for bad in ["0", "-1", "x"] {
            let mut v = base.to_vec();
            v.push(("CSL_RL_MONITOR_PER_MIN", bad));
            assert!(Config::from_lookup(env(&v)).is_err(), "{bad}");
        }
    }

    #[test]
    fn t29_settings_parse() {
        let base = [
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        let c = Config::from_lookup(env(&base)).unwrap();
        assert_eq!(c.ws_revalidate, Duration::from_secs(60));
        assert_eq!((c.ws_max_per_user, c.ws_max_per_ip), (8, 64));
        assert_eq!(
            (c.rl_ws_upgrade_ip_per_min, c.rl_ws_upgrade_user_per_min),
            (120, 30)
        );
        assert_eq!(
            c.maintenance.sha256,
            crate::verifier::VerifierConfig::default()
        );
        let mut v = base.to_vec();
        v.extend_from_slice(&[
            ("CSL_WS_REVALIDATE_S", "15"),
            ("CSL_MAINT_SHA256_INTERVAL_S", "5"),
            ("CSL_MAINT_SHA256_BATCH", "3"),
            ("CSL_MAINT_SHA256_MAX_BYTES", "1073741824"),
            ("CSL_MAINT_SHA256_CONCURRENCY", "4"),
            ("CSL_MAINT_SHA256_MAX_ATTEMPTS", "2"),
            ("CSL_WS_MAX_PER_USER", "3"),
            ("CSL_WS_MAX_PER_IP", "500"),
            ("CSL_RL_WS_UPGRADE_IP_PER_MIN", "10"),
            ("CSL_RL_WS_UPGRADE_USER_PER_MIN", "5"),
        ]);
        let c = Config::from_lookup(env(&v)).unwrap();
        assert_eq!(c.ws_revalidate, Duration::from_secs(15));
        assert_eq!((c.ws_max_per_user, c.ws_max_per_ip), (3, 500));
        assert_eq!(
            (c.rl_ws_upgrade_ip_per_min, c.rl_ws_upgrade_user_per_min),
            (10, 5)
        );
        let s = &c.maintenance.sha256;
        assert_eq!(s.every, Some(Duration::from_secs(5)));
        assert_eq!((s.batch, s.max_bytes), (3, 1 << 30));
        assert_eq!((s.concurrency, s.max_attempts), (4, 2));
        for bad in [
            ("CSL_WS_REVALIDATE_S", "0"),
            ("CSL_WS_REVALIDATE_S", "7200"),
            ("CSL_MAINT_SHA256_MAX_BYTES", "10"),
            ("CSL_MAINT_SHA256_CONCURRENCY", "0"),
            ("CSL_MAINT_SHA256_MAX_ATTEMPTS", "x"),
            ("CSL_WS_MAX_PER_USER", "0"),
            ("CSL_WS_MAX_PER_IP", "0"),
            ("CSL_RL_WS_UPGRADE_IP_PER_MIN", "0"),
            ("CSL_RL_WS_UPGRADE_USER_PER_MIN", "-1"),
        ] {
            let mut v = base.to_vec();
            v.push(bad);
            assert!(Config::from_lookup(env(&v)).is_err(), "{bad:?}");
        }
        let mut v = base.to_vec();
        v.push(("CSL_MAINT_SHA256_INTERVAL_S", "0"));
        assert_eq!(
            Config::from_lookup(env(&v))
                .unwrap()
                .maintenance
                .sha256
                .every,
            None
        );
    }

    #[test]
    fn rejects_bad_values() {
        let base = [
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        let with = |extra: (&'static str, &'static str)| {
            let mut v = base.to_vec();
            v.push(extra);
            Config::from_lookup(env(&v))
        };
        assert!(with(("CSL_PUBLIC_BASE_URL", "http://api.example.com")).is_err());
        assert!(with(("CSL_SECRET_KEY", "short")).is_err());
        assert!(with(("CSL_PART_SIZE_BYTES", "1024")).is_err());
        assert!(with(("CSL_PRESIGN_TTL_S", "3600")).is_err());
        assert!(with(("CSL_R2_BUCKET", "b")).is_err());
        assert!(with(("CSL_AUTO_MIGRATE", "maybe")).is_err());
        assert!(
            with(("CSL_ADMIN_DIR", "/definitely/not/here"))
                .unwrap()
                .admin_dir
                .is_none(),
            "a missing SPA only disables /admin"
        );
        assert!(with(("CSL_HIGHLIGHT_TICK_MS", "5")).is_err());
        assert!(with(("CSL_BOOTSTRAP_ADMIN_STEAM_IDS", "abc")).is_err());
        assert!(with(("CSL_TLS_TERMINATED_UPSTREAM", "perhaps")).is_err());
        assert!(with(("CSL_UPLOAD_INFLIGHT_MAX_BYTES", "1024")).is_err());
        assert!(with(("CSL_UPLOAD_INFLIGHT_STALE_S", "60")).is_err());
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "3599")).is_err());
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "31536001")).is_err());
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "0")).is_err());
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "3d")).is_err());
        // below the capacity-staleness window (default 12 h)
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "7200")).is_err());
        assert!(with(("CSL_UPLOAD_REAP_AFTER_S", "172800")).is_ok());
        assert!(with(("CSL_MAINT_RETENTION_INTERVAL_S", "soon")).is_err());
        assert!(with(("CSL_MAINT_DELETIONS_BATCH", "0")).is_err());
        assert!(Config::from_lookup(env(&[("CSL_DATABASE_URL", "x")])).is_err());
    }

    #[test]
    fn r2_config_is_complete_or_rejected_with_names() {
        let base = [
            ("CSL_DATABASE_URL", "postgres://x"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            Config::from_lookup(env(&v))
        };
        let full = [
            ("CSL_R2_ACCOUNT_ID", "acc123"),
            ("CSL_R2_ACCESS_KEY_ID", "k"),
            ("CSL_R2_SECRET_ACCESS_KEY", "topsecretvalue"),
            ("CSL_R2_BUCKET", "clips"),
        ];
        let r2 = with(&full).unwrap().r2.unwrap();
        assert_eq!(r2.endpoint, "https://acc123.r2.cloudflarestorage.com");
        assert_eq!(r2.region, "auto");
        assert!(r2.path_style);
        assert!(!format!("{r2:?}").contains("topsecretvalue"));
        // terraform `backend_env` shape: endpoint instead of account id
        let tf = with(&[
            ("CSL_R2_ENDPOINT", "https://x.r2.cloudflarestorage.com/"),
            ("CSL_R2_ACCESS_KEY_ID", "k"),
            ("CSL_R2_SECRET_ACCESS_KEY", "s"),
            ("CSL_R2_BUCKET", "clips"),
            ("CSL_R2_REGION", "auto"),
            ("CSL_R2_PATH_STYLE", "false"),
        ])
        .unwrap()
        .r2
        .unwrap();
        assert_eq!(tf.endpoint, "https://x.r2.cloudflarestorage.com");
        assert!(!tf.path_style);
        let e = with(&[("CSL_R2_BUCKET", "b"), ("CSL_R2_ACCOUNT_ID", "a")]).unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("CSL_R2_ACCESS_KEY_ID") && msg.contains("CSL_R2_SECRET_ACCESS_KEY"),
            "{msg}"
        );
        assert!(
            with(&[
                ("CSL_R2_ENDPOINT", "http://evil.example.com"),
                ("CSL_R2_ACCESS_KEY_ID", "k"),
                ("CSL_R2_SECRET_ACCESS_KEY", "s"),
                ("CSL_R2_BUCKET", "b"),
            ])
            .is_err()
        );
    }

    /// ADR-0018 phase 0, Decision 1: `CSL_CLUSTER_MODE`, `CSL_DATABASE_SESSION_URL` and the
    /// startup errors that depend on them.
    #[test]
    fn adr0018_cluster_settings() {
        let base = [
            (
                "CSL_DATABASE_URL",
                "postgres://u:secretpw@db.internal:5432/csl",
            ),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            ("CSL_SECRET_KEY", KEY),
        ];
        let with = |extra: &[(&str, &str)]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            Config::from_lookup(env(&v))
        };
        // Defaults: single mode, the session URL is the database URL.
        let c = with(&[]).unwrap();
        assert_eq!(c.cluster_mode, ClusterMode::Single);
        assert_eq!(c.database_session_url, None);
        assert_eq!(c.session_url(), c.database_url);
        // Explicit values, surrounding blanks tolerated like every other variable.
        let c = with(&[
            ("CSL_CLUSTER_MODE", " postgres "),
            (
                "CSL_DATABASE_SESSION_URL",
                "postgres://u:pw@db.direct:5432/csl",
            ),
        ])
        .unwrap();
        assert_eq!(c.cluster_mode, ClusterMode::Postgres);
        assert_eq!(c.session_url(), "postgres://u:pw@db.direct:5432/csl");
        assert_eq!(
            with(&[("CSL_CLUSTER_MODE", "single")])
                .unwrap()
                .cluster_mode,
            ClusterMode::Single
        );
        // An empty value is unset, as for every variable.
        assert_eq!(
            with(&[("CSL_CLUSTER_MODE", "  ")]).unwrap().cluster_mode,
            ClusterMode::Single
        );

        // Unknown modes (also other casings: no silent fallback to `single`).
        for bad in ["cluster", "Postgres", "SINGLE", "redis", "1"] {
            let e = with(&[("CSL_CLUSTER_MODE", bad)]).unwrap_err().to_string();
            assert!(e.contains("CSL_CLUSTER_MODE"), "{bad}: {e}");
        }

        // postgres mode: revalidation is the revocation backstop, at most 60 s.
        for ok in ["1", "60"] {
            with(&[
                ("CSL_CLUSTER_MODE", "postgres"),
                ("CSL_WS_REVALIDATE_S", ok),
            ])
            .unwrap();
        }
        for bad in ["61", "3600"] {
            let e = with(&[
                ("CSL_CLUSTER_MODE", "postgres"),
                ("CSL_WS_REVALIDATE_S", bad),
            ])
            .unwrap_err()
            .to_string();
            assert!(e.contains("CSL_WS_REVALIDATE_S") && e.contains("60"), "{e}");
        }
        // ... while single keeps today's 1..=3600.
        assert_eq!(
            with(&[("CSL_WS_REVALIDATE_S", "3600")])
                .unwrap()
                .ws_revalidate,
            Duration::from_secs(3600)
        );
        assert_eq!(
            with(&[
                ("CSL_CLUSTER_MODE", "single"),
                ("CSL_WS_REVALIDATE_S", "600")
            ])
            .unwrap()
            .ws_revalidate,
            Duration::from_secs(600)
        );

        // A session URL that does not parse is an error in both modes, and the message never
        // echoes the value (it carries a password).
        for mode in ["single", "postgres"] {
            let e = with(&[
                ("CSL_CLUSTER_MODE", mode),
                ("CSL_DATABASE_SESSION_URL", "not a url, password=hunter2"),
            ])
            .unwrap_err()
            .to_string();
            assert!(e.contains("CSL_DATABASE_SESSION_URL"), "{e}");
            assert!(!e.contains("hunter2"), "{e}");
        }
        // postgres mode without a usable session URL: neither the explicit one nor a valid
        // database URL to fall back to.
        let mut v = base.to_vec();
        v[0] = ("CSL_DATABASE_URL", "mysql://u:secretpw@db/csl");
        v.push(("CSL_CLUSTER_MODE", "postgres"));
        let e = Config::from_lookup(env(&v)).unwrap_err().to_string();
        assert!(e.contains("CSL_DATABASE_SESSION_URL"), "{e}");
        assert!(!e.contains("secretpw"), "{e}");
        // ... which an explicit session URL fixes.
        v.push((
            "CSL_DATABASE_SESSION_URL",
            "postgres://u:pw@db.direct:5432/csl",
        ));
        Config::from_lookup(env(&v)).unwrap();
    }

    #[test]
    fn base64_key_accepted() {
        let k = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        assert_eq!(parse_secret_key(&k).unwrap(), [7u8; 32]);
    }
}
