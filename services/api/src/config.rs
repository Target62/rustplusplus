//! Runtime configuration, read from environment variables and validated at startup.

use anyhow::{Context, bail};
use base64::Engine;
use std::net::SocketAddr;
use std::time::Duration;

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
/// S3/R2 minimum multipart part size (all but the last part).
pub const MIN_PART_SIZE: u64 = 5 * MIB;
/// S3/R2 maximum number of parts.
pub const MAX_PARTS: u64 = 10_000;
/// Presigned part URLs live at most this long (SECURITY.md).
pub const MAX_PRESIGN_TTL_S: u64 = 900;

#[derive(Debug, Clone)]
pub struct R2Config {
    pub account_id: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub bucket: String,
    /// Optional endpoint override (S3-compatible emulator in tests).
    pub endpoint: Option<String>,
}

#[derive(Clone)]
pub struct Config {
    pub bind_addr: SocketAddr,
    pub database_url: String,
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
    /// Trust the last `X-Forwarded-For` entry as the client IP (only behind a proxy you control).
    pub trust_proxy: bool,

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
    /// How often a socket re-checks that its token family is still valid.
    pub ws_revalidate: Duration,
    pub ws_queue: usize,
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
            db_max_connections: 10,
            public_base_url: public_base_url.into().trim_end_matches('/').to_owned(),
            secret_key,
            admin_origins: vec![],
            steam_api_key: None,
            steam_openid_endpoint: "https://steamcommunity.com/openid/login".into(),
            steam_api_base_url: "https://api.steampowered.com".into(),
            bootstrap_admin_steam_ids: vec![],
            r2: None,
            trust_proxy: false,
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
        }
    }

    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Build from any key lookup (env in production, a map in tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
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
        fn num<T: std::str::FromStr>(k: &str, v: Option<String>, default: T) -> anyhow::Result<T> {
            match v {
                None => Ok(default),
                Some(s) => s
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid value for {k}: {s:?}")),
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
        c.db_max_connections = num("CSL_DB_MAX_CONNECTIONS", opt("CSL_DB_MAX_CONNECTIONS"), 10)?;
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
                .collect::<anyhow::Result<_>>()?;
        }
        let r2 = [
            opt("CSL_R2_ACCOUNT_ID"),
            opt("CSL_R2_ACCESS_KEY_ID"),
            opt("CSL_R2_SECRET_ACCESS_KEY"),
            opt("CSL_R2_BUCKET"),
        ];
        if r2.iter().any(Option::is_some) {
            let [
                Some(account_id),
                Some(access_key_id),
                Some(secret_access_key),
                Some(bucket),
            ] = r2
            else {
                bail!(
                    "CSL_R2_ACCOUNT_ID, CSL_R2_ACCESS_KEY_ID, CSL_R2_SECRET_ACCESS_KEY and CSL_R2_BUCKET must be set together"
                );
            };
            c.r2 = Some(R2Config {
                account_id,
                access_key_id,
                secret_access_key,
                bucket,
                endpoint: opt("CSL_R2_ENDPOINT"),
            });
        }
        c.trust_proxy = matches!(opt("CSL_TRUST_PROXY").as_deref(), Some("1" | "true"));
        c.access_ttl_s = num("CSL_ACCESS_TTL_S", opt("CSL_ACCESS_TTL_S"), c.access_ttl_s)?;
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
        c.rl_presign_user_per_min = num(
            "CSL_RL_PRESIGN_USER_PER_MIN",
            opt("CSL_RL_PRESIGN_USER_PER_MIN"),
            c.rl_presign_user_per_min,
        )?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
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
        if self.default_part_size < MIN_PART_SIZE {
            bail!("CSL_PART_SIZE_BYTES must be at least 5 MiB");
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
        if self.access_ttl_s == 0 || self.refresh_ttl_s <= self.access_ttl_s {
            bail!("token TTLs invalid: refresh must outlive access");
        }
        let steam = url::Url::parse(&self.steam_openid_endpoint)
            .with_context(|| "CSL_STEAM_OPENID_ENDPOINT is not a valid URL")?;
        if steam.scheme() != "https" && !matches!(steam.host_str(), Some("127.0.0.1" | "localhost"))
        {
            bail!("CSL_STEAM_OPENID_ENDPOINT must be https");
        }
        Ok(())
    }
}

/// 32 bytes as 64 hex chars or base64 (standard or URL-safe, padded or not).
pub fn parse_secret_key(s: &str) -> anyhow::Result<[u8; 32]> {
    let s = s.trim();
    let bytes = if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex::decode(s)?
    } else {
        let t = s.trim_end_matches('=');
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(t)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t))
            .context("CSL_SECRET_KEY must be 32 bytes encoded as hex or base64")?
    };
    bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("CSL_SECRET_KEY must decode to exactly 32 bytes"))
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
        assert!(with(("CSL_BOOTSTRAP_ADMIN_STEAM_IDS", "abc")).is_err());
        assert!(Config::from_lookup(env(&[("CSL_DATABASE_URL", "x")])).is_err());
    }

    #[test]
    fn base64_key_accepted() {
        let k = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        assert_eq!(parse_secret_key(&k).unwrap(), [7u8; 32]);
    }
}
