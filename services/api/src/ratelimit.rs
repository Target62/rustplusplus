//! In-memory rate limiter and client-IP resolution (SEC-008). Per instance in both cluster
//! modes (ADR-0018 Decision 3, which rejected a shared limiter): with N instances a client gets
//! up to N times each budget, the accepted bound for N <= 3.
//!
//! * **Sliding-window counter**, one minute: `estimate = ceil(prev * remaining/window) + cur`.
//!   The `ceil` keeps it at least as strict as "`limit` requests in any 60 s" for small counts.
//! * **O(1) per request, bounded memory**: keys are spread over [`SHARDS`] independently locked
//!   shards. A shard keeps only the current and the previous window; rolling the window is a
//!   `mem::take` (amortised O(1): every entry is freed once, by the request that rolls). A
//!   shard holds at most `max_keys / SHARDS` keys per window; keys beyond that share one
//!   per-shard overflow counter with the same limit (an attacker flooding new keys throttles
//!   only other *new* keys of that shard, never existing ones, and never grows memory).
//! * **IPv6 /64 bucketing**: a key `"<prefix>:<ip>"` whose suffix is an IP address is counted
//!   per IPv4 address or per IPv6 /64 (an end site gets a /64, so per-address limits would be
//!   trivially bypassed). IPv4-mapped IPv6 addresses count as IPv4.
//! * **Client IP** ([`client_ip`]): the TCP peer, unless the deployment configures trusted
//!   proxies (`CSL_TRUSTED_PROXIES`, CIDR list) or the legacy `CSL_TRUST_PROXY=1`; see
//!   [`ProxyConfig`].

use axum::http::HeaderMap;
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{LazyLock, Mutex};

const WINDOW_MS: i64 = 60_000;
/// Number of independently locked shards.
pub const SHARDS: usize = 64;
/// Default bound on tracked keys per window (all shards together).
pub const DEFAULT_MAX_KEYS: usize = 100_000;

/// Every rate-limit class of the API in one place (T2.15, code review m-23): the bucket key
/// prefix and where its per-minute budget comes from. Handlers call
/// [`crate::state::AppState::limit`] with a class and the subject (client IP or user id), so
/// a key or a budget cannot drift between call sites.
///
/// | class | key | budget / min |
/// |---|---|---|
/// | `AuthIp` | `auth:{ip}` | `CSL_RL_AUTH_IP_PER_MIN` (60) |
/// | `DeviceStartIp` | `device_start:{ip}` | max(auth / 6, min(auth, 10)) |
/// | `CodeMissIp` | `code_miss:{ip}` | auth / 3 |
/// | `DevicePollIp` | `poll:{ip}` | `CSL_RL_DEVICE_POLL_IP_PER_MIN` (600) |
/// | `PresignUser` | `presign:{user}` | `CSL_RL_PRESIGN_USER_PER_MIN` (120) |
/// | `UploadCreateUser` | `upload_create:{user}` | `CSL_RL_UPLOAD_CREATE_PER_MIN` (30) |
/// | `UploadCompleteUser` | `upload_complete:{user}` | `CSL_RL_UPLOAD_COMPLETE_PER_MIN` (60) |
/// | `AccountExportUser` | `account_export:{user}` | 2 |
/// | `AccountDeleteUser` | `account_delete:{user}` | 3 |
/// | `TelemetryIp` | `telemetry:{ip}` | 1200 |
/// | `WsUpgradeIp` | `ws_upgrade_ip:{ip bucket}` | `CSL_RL_WS_UPGRADE_IP_PER_MIN` (120) |
/// | `WsUpgradeUser` | `ws_upgrade_user:{user}` | `CSL_RL_WS_UPGRADE_USER_PER_MIN` (30) |
/// | `MonitorCredential` | `mon:{credential id}` | `CSL_RL_MONITOR_PER_MIN` (30; ADR-0016) |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Limit {
    AuthIp,
    DeviceStartIp,
    CodeMissIp,
    DevicePollIp,
    PresignUser,
    UploadCreateUser,
    UploadCompleteUser,
    AccountExportUser,
    AccountDeleteUser,
    TelemetryIp,
    WsUpgradeIp,
    WsUpgradeUser,
    MonitorCredential,
}

impl Limit {
    pub const ALL: [Self; 13] = [
        Self::AuthIp,
        Self::DeviceStartIp,
        Self::CodeMissIp,
        Self::DevicePollIp,
        Self::PresignUser,
        Self::UploadCreateUser,
        Self::UploadCompleteUser,
        Self::AccountExportUser,
        Self::AccountDeleteUser,
        Self::TelemetryIp,
        Self::WsUpgradeIp,
        Self::WsUpgradeUser,
        Self::MonitorCredential,
    ];

    /// Bucket key prefix (the key is `"{prefix}:{subject}"`; an IP subject is bucketed per
    /// IPv4 address / IPv6 /64 by the limiter).
    pub fn prefix(self) -> &'static str {
        match self {
            Self::AuthIp => "auth",
            Self::DeviceStartIp => "device_start",
            Self::CodeMissIp => "code_miss",
            Self::DevicePollIp => "poll",
            Self::PresignUser => "presign",
            Self::UploadCreateUser => "upload_create",
            Self::UploadCompleteUser => "upload_complete",
            Self::AccountExportUser => "account_export",
            Self::AccountDeleteUser => "account_delete",
            Self::TelemetryIp => "telemetry",
            Self::WsUpgradeIp => "ws_upgrade_ip",
            Self::WsUpgradeUser => "ws_upgrade_user",
            Self::MonitorCredential => "mon",
        }
    }

    /// Requests per minute allowed for one subject.
    pub fn per_min(self, cfg: &crate::config::Config) -> u32 {
        let auth = cfg.rl_auth_ip_per_min;
        match self {
            Self::AuthIp => auth,
            // SEC-005/008: device requests are cheap to create and fill a table.
            Self::DeviceStartIp => (auth / 6).max(auth.min(10)).max(1),
            // Unknown/expired user codes: codes cannot be enumerated.
            Self::CodeMissIp => (auth / 3).max(1),
            Self::DevicePollIp => cfg.rl_device_poll_ip_per_min,
            Self::PresignUser => cfg.rl_presign_user_per_min,
            Self::UploadCreateUser => crate::quota::POLICY.rl_create_per_min,
            Self::UploadCompleteUser => crate::quota::POLICY.rl_complete_per_min,
            Self::AccountExportUser => 2,
            Self::AccountDeleteUser => 3,
            Self::TelemetryIp => 1200,
            Self::WsUpgradeIp => cfg.rl_ws_upgrade_ip_per_min,
            Self::WsUpgradeUser => cfg.rl_ws_upgrade_user_per_min,
            Self::MonitorCredential => cfg.rl_monitor_per_min,
        }
    }

    /// The limiter key for `subject`.
    pub fn key(self, subject: impl std::fmt::Display) -> String {
        format!("{}:{subject}", self.prefix())
    }
}

#[derive(Default)]
struct Shard {
    /// Index of the current window (`now_ms / WINDOW_MS`).
    window: i64,
    cur: HashMap<Box<str>, u32>,
    prev: HashMap<Box<str>, u32>,
    overflow_cur: u32,
    overflow_prev: u32,
}

impl Shard {
    fn roll(&mut self, window: i64) {
        if window == self.window {
            return;
        }
        if window == self.window + 1 {
            self.prev = std::mem::take(&mut self.cur);
            self.overflow_prev = self.overflow_cur;
        } else if window > self.window {
            self.prev = HashMap::new();
            self.cur = HashMap::new();
            self.overflow_prev = 0;
        } else {
            // Clock went backwards: keep counting in the current window.
            return;
        }
        self.overflow_cur = 0;
        self.window = window;
    }
}

pub struct RateLimiter {
    shards: Box<[Mutex<Shard>]>,
    max_keys_per_shard: usize,
    hasher: RandomState,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_MAX_KEYS)
    }
}

/// `prev` weighted by the part of the previous window still inside the sliding minute,
/// rounded up, plus `cur`.
fn estimate(prev: u32, cur: u32, elapsed_ms: i64) -> u64 {
    let remaining = u64::try_from((WINDOW_MS - elapsed_ms).clamp(0, WINDOW_MS)).unwrap_or(0);
    let window = u64::try_from(WINDOW_MS).unwrap_or(60_000);
    (u64::from(prev) * remaining).div_ceil(window) + u64::from(cur)
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Limiter tracking at most about `max_keys` keys per window.
    pub fn with_capacity(max_keys: usize) -> Self {
        Self {
            shards: (0..SHARDS).map(|_| Mutex::new(Shard::default())).collect(),
            max_keys_per_shard: max_keys.div_ceil(SHARDS).max(1),
            hasher: RandomState::new(),
        }
    }

    /// Count one hit for `key`; `Err(retry_after_seconds)` when over `limit` per minute.
    pub fn check(&self, key: &str, limit: u32, now_ms: i64) -> Result<(), u64> {
        let key = bucket_key(key);
        let shard_ix =
            usize::try_from(self.hasher.hash_one(key.as_ref()) % SHARDS as u64).unwrap_or(0);
        let mut shard = self.shards[shard_ix]
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let window = now_ms.div_euclid(WINDOW_MS);
        shard.roll(window);
        let elapsed = now_ms.rem_euclid(WINDOW_MS);
        let retry = || {
            let s = (WINDOW_MS - elapsed).div_euclid(1000);
            u64::try_from(s).unwrap_or(1).max(1)
        };
        let prev = shard.prev.get(key.as_ref()).copied().unwrap_or(0);
        let full = shard.cur.len() >= self.max_keys_per_shard;
        match shard.cur.get_mut(key.as_ref()) {
            Some(cur) => {
                if estimate(prev, *cur, elapsed) >= u64::from(limit) {
                    return Err(retry());
                }
                *cur += 1;
            }
            None if full => {
                // Bounded memory: untracked keys share the shard's overflow counter.
                let (p, c) = (shard.overflow_prev, shard.overflow_cur);
                if estimate(p, c, elapsed) >= u64::from(limit) {
                    return Err(retry());
                }
                shard.overflow_cur += 1;
            }
            None => {
                if estimate(prev, 0, elapsed) >= u64::from(limit) {
                    return Err(retry());
                }
                shard.cur.insert(key.into_owned().into_boxed_str(), 1);
            }
        }
        Ok(())
    }

    /// Number of keys tracked in the current windows (tests / metrics).
    pub fn tracked_keys(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.lock().unwrap_or_else(|p| p.into_inner()).cur.len())
            .sum()
    }
}

/// Normalise `"<prefix>:<ip>"` keys: IPv6 to its /64, IPv4-mapped IPv6 to IPv4. Other keys
/// (e.g. `"presign:<user uuid>"`) are returned unchanged.
pub fn bucket_key(key: &str) -> Cow<'_, str> {
    let Some((prefix, rest)) = key.split_once(':') else {
        return Cow::Borrowed(key);
    };
    match rest.parse::<IpAddr>() {
        Ok(ip) => Cow::Owned(format!("{prefix}:{}", ip_bucket(ip))),
        Err(_) => Cow::Borrowed(key),
    }
}

/// Rate-limit bucket of an address: IPv4 /32, IPv6 /64.
pub fn ip_bucket(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                let net = Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
                format!("{net}/64")
            }
        },
    }
}

// ------------------------------------------------------------------ client IP

/// An IP network (`10.0.0.0/8`, `2001:db8::/32`, or a single address).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl std::fmt::Display for IpNet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

impl IpNet {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let (a, p) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = a.parse().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match p {
            Some(p) => p.parse::<u8>().ok().filter(|p| *p <= max)?,
            None => max,
        };
        Some(Self { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        match (self.addr, ip) {
            (IpAddr::V4(n), IpAddr::V4(i)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(n) & mask == u32::from(i) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(i)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(n) & mask == u128::from(i) & mask
            }
            _ => false,
        }
    }
}

/// IPv4-mapped IPv6 (`::ffff:1.2.3.4`, dual-stack sockets) as IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Reverse-proxy topology. **Off by default**: the TCP peer is the client.
///
/// * `CSL_TRUSTED_PROXIES=10.0.0.0/8,2001:db8::/32,…` — proxies (CDN/LB ranges) whose
///   forwarding headers are believed. Only when the TCP peer is in this set are headers read;
///   direct connections to the origin cannot spoof their address. `X-Forwarded-For` is walked
///   from the right, skipping trusted hops; the first untrusted address is the client (works
///   for any number of trusted hops, e.g. Cloudflare → load balancer → API).
/// * `CSL_CLIENT_IP_HEADER=cf-connecting-ip` — use this single-address header (set by the edge)
///   instead of `X-Forwarded-For`, still only from trusted peers. With Cloudflare, list
///   Cloudflare's published ranges in `CSL_TRUSTED_PROXIES` and lock the origin to them.
/// * Legacy `CSL_TRUST_PROXY=1` without `CSL_TRUSTED_PROXIES`: exactly one trusted hop (the
///   right-most `X-Forwarded-For` entry). Only correct behind a single proxy that the origin
///   is locked to.
#[derive(Debug, Clone, Default)]
pub struct ProxyConfig {
    pub trusted: Vec<IpNet>,
    pub client_ip_header: Option<String>,
}

impl ProxyConfig {
    /// Parse the environment; invalid values are an error (call at startup to fail fast).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut cfg = Self::default();
        if let Some(v) = get("CSL_TRUSTED_PROXIES") {
            for item in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                cfg.trusted.push(
                    IpNet::parse(item)
                        .ok_or_else(|| format!("invalid CIDR {item:?} in CSL_TRUSTED_PROXIES"))?,
                );
            }
        }
        if let Some(h) = get("CSL_CLIENT_IP_HEADER").map(|h| h.trim().to_ascii_lowercase())
            && !h.is_empty()
        {
            if axum::http::HeaderName::from_bytes(h.as_bytes()).is_err() {
                return Err(format!("invalid CSL_CLIENT_IP_HEADER {h:?}"));
            }
            cfg.client_ip_header = Some(h);
        }
        Ok(cfg)
    }

    fn is_trusted(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|n| n.contains(ip))
    }
}

/// Process-wide proxy configuration from the environment. An invalid value is logged and the
/// safe default (no trusted proxies) is used; [`validate_proxy_env`] lets startup fail instead.
static PROXY: LazyLock<ProxyConfig> = LazyLock::new(|| {
    ProxyConfig::from_lookup(|k| std::env::var(k).ok()).unwrap_or_else(|e| {
        tracing::error!(error = %e, "ignoring invalid trusted-proxy configuration");
        ProxyConfig::default()
    })
});

/// The process-wide proxy configuration (ADR-0018: part of the configuration fingerprint).
pub fn proxy_config() -> &'static ProxyConfig {
    &PROXY
}

/// Validate `CSL_TRUSTED_PROXIES` / `CSL_CLIENT_IP_HEADER` (for the binary's startup checks).
pub fn validate_proxy_env() -> Result<(), String> {
    ProxyConfig::from_lookup(|k| std::env::var(k).ok()).map(|_| ())
}

/// Client address for rate limiting and audit, as a string (`"unknown"` without a peer).
/// `legacy_trust_proxy` is `Config::trust_proxy` (`CSL_TRUST_PROXY`).
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>, legacy_trust_proxy: bool) -> String {
    resolve_client_ip(headers, peer, legacy_trust_proxy, &PROXY)
}

pub fn resolve_client_ip(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    legacy_trust_proxy: bool,
    cfg: &ProxyConfig,
) -> String {
    let Some(peer) = peer.map(canonical) else {
        return "unknown".to_owned();
    };
    let header_ip = |name: &str| -> Option<IpAddr> {
        headers
            .get(name)?
            .to_str()
            .ok()?
            .trim()
            .parse::<IpAddr>()
            .ok()
            .map(canonical)
    };
    if !cfg.trusted.is_empty() {
        if !cfg.is_trusted(peer) {
            return peer.to_string();
        }
        if let Some(h) = &cfg.client_ip_header {
            return header_ip(h).unwrap_or(peer).to_string();
        }
        let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) else {
            return peer.to_string();
        };
        let mut client = peer;
        for entry in xff.rsplit(',') {
            match entry.trim().parse::<IpAddr>().map(canonical) {
                Ok(ip) if cfg.is_trusted(ip) => client = ip,
                Ok(ip) => return ip.to_string(),
                // A malformed hop: nothing to its left can be trusted.
                Err(_) => return client.to_string(),
            }
        }
        return client.to_string();
    }
    if legacy_trust_proxy {
        if let Some(h) = &cfg.client_ip_header {
            return header_ip(h).unwrap_or(peer).to_string();
        }
        if let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|last| last.trim().parse::<IpAddr>().ok())
        {
            return canonical(ip).to_string();
        }
    }
    peer.to_string()
}

/// ADR-0017 (c): may a rotation from this resolved client address arm the refresh retry window?
/// Only when `ip` parses, is global unicast (IPv4-mapped IPv6 is folded to IPv4 first, as in
/// [`ip_bucket`]) and is not itself inside the trusted-proxy set (a proxy address means the
/// client address was not resolved). Loopback, private, link-local, CGNAT, ULA, documentation,
/// multicast, unspecified, 6to4 and the IETF-reserved `2001::/23` block (includes Teredo
/// `2001::/32`, whose clients of one server share a /64) are not vouched.
/// `allow_local` (`CSL_REFRESH_GRACE_ALLOW_LOCAL_IP`, tests and LAN deployments) lifts only the
/// address-class rule.
pub fn vouched_ip(ip: &str, proxies: &ProxyConfig, allow_local: bool) -> bool {
    let Ok(ip) = ip.parse::<IpAddr>() else {
        return false;
    };
    let ip = canonical(ip);
    if proxies.is_trusted(ip) {
        return false;
    }
    allow_local || is_global_unicast(ip)
}

/// [`vouched_ip`] with the process-wide proxy configuration.
pub fn vouched_client_ip(ip: &str, allow_local: bool) -> bool {
    vouched_ip(ip, &PROXY, allow_local)
}

fn is_global_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
                || (o[0] == 192 && o[1] == 88 && o[2] == 99) // 6to4 relay anycast
                || (o[0] == 198 && (o[1] & 0xfe) == 18)) // 198.18.0.0/15 benchmarking
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            // Global unicast is 2000::/3; carve out what is not routable to one subscriber.
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && s[1] < 0x0200) // 2001::/23 IETF protocol assignments, Teredo
                && !(s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                && s[0] != 0x2002 // 6to4
                && !(s[0] == 0x3fff && s[1] < 0x1000) // 3fff::/20 documentation
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vouched_ip_rules() {
        let none = ProxyConfig::default();
        let v = |s: &str| vouched_ip(s, &none, false);
        for ok in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700::1",
            "::ffff:8.8.8.8",
            "2a00:1450::1",
        ] {
            assert!(v(ok), "{ok} is global unicast");
        }
        for bad in [
            "unknown",
            "",
            "10.0.0.5",
            "::ffff:10.0.0.5",
            "127.0.0.1",
            "::1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "::",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "203.0.113.7",
            "198.51.100.7",
            "192.0.2.7",
            "198.18.0.1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "2001:db8::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2", // Teredo
            "2002:808:808::1",                      // 6to4
            "ff02::1",
        ] {
            assert!(!v(bad), "{bad} must not be vouched");
        }
        // the override lifts only the address class; garbage is still refused
        assert!(vouched_ip("10.0.0.5", &none, true));
        assert!(vouched_ip("127.0.0.1", &none, true));
        assert!(!vouched_ip("unknown", &none, true));
        // an address inside the trusted-proxy set is a proxy, not a client
        let proxies = ProxyConfig {
            trusted: vec![IpNet::parse("8.8.8.0/24").unwrap()],
            client_ip_header: None,
        };
        assert!(!vouched_ip("8.8.8.8", &proxies, false));
        assert!(!vouched_ip("8.8.8.8", &proxies, true));
        assert!(vouched_ip("1.1.1.1", &proxies, false));
    }

    #[test]
    fn limit_classes_have_distinct_keys_and_the_documented_budgets() {
        let prefixes: std::collections::HashSet<_> =
            Limit::ALL.iter().map(|l| l.prefix()).collect();
        assert_eq!(prefixes.len(), Limit::ALL.len());
        let mut cfg =
            crate::config::Config::with_defaults("postgres://x", "http://localhost", [0; 32]);
        // The previous per-site formulas of the auth-derived budgets.
        for auth in [1, 3, 10, 60, 600] {
            cfg.rl_auth_ip_per_min = auth;
            assert_eq!(Limit::AuthIp.per_min(&cfg), auth);
            assert_eq!(
                Limit::DeviceStartIp.per_min(&cfg),
                (auth / 6).max(auth.min(10)).max(1)
            );
            assert_eq!(Limit::CodeMissIp.per_min(&cfg), (auth / 3).max(1));
        }
        assert_eq!(Limit::TelemetryIp.key("1.2.3.4"), "telemetry:1.2.3.4");
    }

    #[test]
    fn limits_per_key_and_resets() {
        let rl = RateLimiter::new();
        for _ in 0..3 {
            assert!(rl.check("a", 3, 1_000).is_ok());
        }
        assert!(rl.check("a", 3, 1_500).is_err());
        assert!(rl.check("b", 3, 1_500).is_ok());
        // Sliding window: shortly after the boundary the previous window still counts ...
        assert!(rl.check("a", 3, WINDOW_MS + 1_000).is_err());
        // ... and is forgotten after a full window.
        assert!(rl.check("a", 3, 2 * WINDOW_MS + 1).is_ok());
    }

    #[test]
    fn boundary_burst_is_not_doubled() {
        // 3 hits at the very end of a window, then a burst right after the boundary.
        let rl = RateLimiter::new();
        for _ in 0..3 {
            assert!(rl.check("k", 3, WINDOW_MS - 10).is_ok());
        }
        assert!(rl.check("k", 3, WINDOW_MS + 10).is_err());
        // Half a window later half of the previous count has decayed (ceil(1.5) = 2).
        assert!(rl.check("k", 3, WINDOW_MS + WINDOW_MS / 2).is_ok());
        assert!(rl.check("k", 3, WINDOW_MS + WINDOW_MS / 2).is_err());
    }

    #[test]
    fn retry_after_is_positive() {
        let rl = RateLimiter::new();
        assert!(rl.check("r", 1, 59_900).is_ok());
        assert_eq!(rl.check("r", 1, 59_950), Err(1));
        let rl = RateLimiter::new();
        assert!(rl.check("r", 1, 0).is_ok());
        assert_eq!(rl.check("r", 1, 0), Err(60));
    }

    #[test]
    fn ipv6_is_bucketed_per_64() {
        let rl = RateLimiter::new();
        // 3 different addresses inside one /64 share a budget of 2.
        assert!(rl.check("auth:2001:db8:1:2::1", 2, 0).is_ok());
        assert!(rl.check("auth:2001:db8:1:2:ffff::9", 2, 0).is_ok());
        assert!(rl.check("auth:2001:db8:1:2:dead:beef:0:1", 2, 0).is_err());
        // another /64 is independent
        assert!(rl.check("auth:2001:db8:1:3::1", 2, 0).is_ok());
        assert_eq!(bucket_key("auth:2001:db8:1:2::1"), "auth:2001:db8:1:2::/64");
        assert_eq!(bucket_key("auth:::ffff:10.0.0.1"), "auth:10.0.0.1");
        assert_eq!(bucket_key("auth:10.0.0.1"), "auth:10.0.0.1");
        let uuid = "presign:0192b7a0-0000-7000-8000-000000000000";
        assert_eq!(bucket_key(uuid), uuid);
        assert_eq!(bucket_key("plain"), "plain");
    }

    #[test]
    fn memory_is_bounded_and_overflow_is_limited() {
        let rl = RateLimiter::with_capacity(640);
        for i in 0..10_000 {
            let _ = rl.check(
                &format!("auth:10.{}.{}.{}", i >> 16, (i >> 8) & 255, i & 255),
                5,
                0,
            );
        }
        assert!(rl.tracked_keys() <= 640, "{}", rl.tracked_keys());
        // Keys tracked before the flood keep their own budget.
        let rl = RateLimiter::with_capacity(64);
        assert!(rl.check("auth:192.0.2.1", 2, 0).is_ok());
        for i in 0..5_000 {
            let _ = rl.check(&format!("auth:198.51.{}.{}", i >> 8, i & 255), 2, 0);
        }
        assert!(rl.check("auth:192.0.2.1", 2, 0).is_ok());
        assert!(rl.check("auth:192.0.2.1", 2, 0).is_err());
        // Overflowed new keys are throttled as a group, not tracked individually.
        assert!(rl.check("auth:203.0.113.77", 2, 0).is_err());
        // The next window starts clean.
        assert!(rl.check("auth:203.0.113.77", 2, 2 * WINDOW_MS).is_ok());
    }

    #[test]
    fn sec_008_many_keys_then_checks_are_fast() {
        // Regression for SEC-008 (2): 60 001 distinct keys, then 1 000 checks < 50 ms.
        let rl = RateLimiter::new();
        for i in 0..60_001u32 {
            let _ = rl.check(
                &format!("auth:2001:db8:{:x}:{:x}::1", i >> 16, i & 0xffff),
                60,
                1,
            );
        }
        let start = std::time::Instant::now();
        for i in 0..1_000u32 {
            let _ = rl.check(&format!("auth:10.0.{}.{}", i >> 8, i & 255), 60, 2);
        }
        let took = start.elapsed();
        assert!(took < std::time::Duration::from_millis(50), "{took:?}");
    }

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    #[test]
    fn client_ip_defaults_to_peer() {
        let cfg = ProxyConfig::default();
        let peer = Some("203.0.113.9".parse().unwrap());
        let h = hm(&[
            ("x-forwarded-for", "1.1.1.1"),
            ("cf-connecting-ip", "2.2.2.2"),
        ]);
        assert_eq!(resolve_client_ip(&h, peer, false, &cfg), "203.0.113.9");
        assert_eq!(resolve_client_ip(&h, None, false, &cfg), "unknown");
        // dual-stack socket peer
        let mapped = Some("::ffff:203.0.113.9".parse().unwrap());
        assert_eq!(resolve_client_ip(&h, mapped, false, &cfg), "203.0.113.9");
    }

    #[test]
    fn client_ip_legacy_single_hop() {
        let cfg = ProxyConfig::default();
        let peer = Some("10.0.0.2".parse().unwrap());
        let h = hm(&[("x-forwarded-for", "6.6.6.6, 198.51.100.7")]);
        assert_eq!(resolve_client_ip(&h, peer, true, &cfg), "198.51.100.7");
        let junk = hm(&[("x-forwarded-for", "not-an-ip")]);
        assert_eq!(resolve_client_ip(&junk, peer, true, &cfg), "10.0.0.2");
    }

    #[test]
    fn client_ip_trusted_proxy_chain() {
        let cfg = ProxyConfig::from_lookup(|k| match k {
            "CSL_TRUSTED_PROXIES" => Some("10.0.0.0/8, 173.245.48.0/20".into()),
            _ => None,
        })
        .unwrap();
        let lb = Some("10.1.2.3".parse().unwrap());
        // client -> Cloudflare (173.245.48.5) -> LB (10.1.2.3) -> API; the client spoofs a
        // left-most entry that must be ignored.
        let h = hm(&[("x-forwarded-for", "1.2.3.4, 198.51.100.20, 173.245.48.5")]);
        assert_eq!(resolve_client_ip(&h, lb, false, &cfg), "198.51.100.20");
        // A direct (untrusted) connection cannot spoof via headers.
        let direct = Some("198.51.100.99".parse().unwrap());
        assert_eq!(resolve_client_ip(&h, direct, false, &cfg), "198.51.100.99");
        // All hops trusted: the left-most one is used.
        let h = hm(&[("x-forwarded-for", "10.9.9.9")]);
        assert_eq!(resolve_client_ip(&h, lb, false, &cfg), "10.9.9.9");
        // Malformed hop: stop at the last trusted address.
        let h = hm(&[("x-forwarded-for", "1.2.3.4, garbage, 173.245.48.5")]);
        assert_eq!(resolve_client_ip(&h, lb, false, &cfg), "173.245.48.5");
    }

    #[test]
    fn client_ip_header_from_trusted_edge() {
        let cfg = ProxyConfig::from_lookup(|k| match k {
            "CSL_TRUSTED_PROXIES" => Some("173.245.48.0/20".into()),
            "CSL_CLIENT_IP_HEADER" => Some("CF-Connecting-IP".into()),
            _ => None,
        })
        .unwrap();
        let edge = Some("173.245.48.1".parse().unwrap());
        let h = hm(&[
            ("cf-connecting-ip", "2001:db8::42"),
            ("x-forwarded-for", "9.9.9.9"),
        ]);
        assert_eq!(resolve_client_ip(&h, edge, false, &cfg), "2001:db8::42");
        let direct = Some("198.51.100.1".parse().unwrap());
        assert_eq!(resolve_client_ip(&h, direct, false, &cfg), "198.51.100.1");
    }

    #[test]
    fn proxy_config_validation() {
        assert!(
            ProxyConfig::from_lookup(|k| (k == "CSL_TRUSTED_PROXIES").then(|| "10.0.0.0/33".into()))
                .is_err()
        );
        assert!(
            ProxyConfig::from_lookup(|k| (k == "CSL_TRUSTED_PROXIES").then(|| "nope".into()))
                .is_err()
        );
        assert!(
            ProxyConfig::from_lookup(|k| (k == "CSL_CLIENT_IP_HEADER").then(|| "bad header".into()))
                .is_err()
        );
        let n = IpNet::parse("2001:db8::/32").unwrap();
        assert!(n.contains("2001:db8:ffff::1".parse().unwrap()));
        assert!(!n.contains("2001:db9::1".parse().unwrap()));
        assert!(
            IpNet::parse("0.0.0.0/0")
                .unwrap()
                .contains("8.8.8.8".parse().unwrap())
        );
        assert!(
            IpNet::parse("10.0.0.1")
                .unwrap()
                .contains("::ffff:10.0.0.1".parse().unwrap())
        );
    }
}
