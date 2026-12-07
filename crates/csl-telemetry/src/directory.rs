//! CSL directory adapters: who is this SteamID in CSL, which team, which tournament/match.
//!
//! We do **not** know of any public CSL / 8v8.gg API. [`CslDirectory`] is the seam; two
//! implementations exist:
//!
//! * [`StaticDirectory`] - admin-entered data (JSON-loadable). Works today, no CSL cooperation.
//! * [`HttpCslDirectory`] - a client for the **proposed** REST API documented in
//!   `docs/csl-integration-spec.md`. It only works if CSL implements that API (or an adapter
//!   that speaks it). Nothing here describes an existing CSL endpoint.

use async_trait::async_trait;
use csl_contracts::ids::SteamId;
use csl_contracts::telemetry::{Region, TeamFormat};
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------------------- data model

/// A player as known to CSL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslPlayer {
    /// CSL's own stable player id (opaque string).
    pub csl_player_id: String,
    pub steam_id: SteamId,
    pub display_name: String,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default)]
    pub team_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslRosterMember {
    pub csl_player_id: String,
    pub steam_id: SteamId,
    pub display_name: String,
    /// e.g. "captain", "player", "substitute".
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslTeam {
    pub team_id: String,
    pub name: String,
    #[serde(default)]
    pub region: Option<Region>,
    #[serde(default)]
    pub roster: Vec<CslRosterMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslTournament {
    pub tournament_id: String,
    pub name: String,
    #[serde(default)]
    pub region: Option<Region>,
    #[serde(default)]
    pub format: Option<TeamFormat>,
}

/// A scheduled/played match. `external_ref` is the id the telemetry plugin reports in
/// `MatchStarted.external_ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslMatch {
    pub external_ref: String,
    #[serde(default)]
    pub tournament_id: Option<String>,
    #[serde(default)]
    pub tournament_name: Option<String>,
    pub format: TeamFormat,
    pub region: Region,
    #[serde(default)]
    pub scheduled_at: Option<UnixMillis>,
    /// "scheduled" | "live" | "completed" | "cancelled" (free text; opaque to us).
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub teams: Vec<CslTeam>,
}

/// Start of an account-linking flow (`POST /account-links`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStartRequest {
    /// The SteamID of the CSL Capture user (already verified via Steam OpenID).
    pub steam_id: SteamId,
    /// Where CSL sends the browser back with `?code=...&state=...`.
    pub redirect_uri: String,
    /// Opaque anti-CSRF value chosen by CSL Capture, echoed back by CSL.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStart {
    pub link_id: String,
    /// URL the user opens to sign in to CSL and approve the link.
    pub authorize_url: String,
    pub expires_in_s: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCompleteRequest {
    pub code: String,
    pub state: String,
}

#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    #[error("operation not supported by this directory")]
    Unsupported,
    #[error("directory rejected our credentials (HTTP {0})")]
    Unauthorized(u16),
    #[error("directory returned HTTP {0}")]
    Status(u16),
    #[error("directory request failed: {0}")]
    Transport(String),
    #[error("directory request timed out")]
    Timeout,
    #[error("directory returned an invalid response: {0}")]
    Decode(String),
    #[error("invalid directory configuration: {0}")]
    Config(String),
}

#[async_trait]
pub trait CslDirectory: Send + Sync {
    /// CSL profile for a SteamID, `Ok(None)` if CSL has no such player.
    async fn player_by_steam(&self, steam_id: SteamId)
    -> Result<Option<CslPlayer>, DirectoryError>;
    async fn team(&self, team_id: &str) -> Result<Option<CslTeam>, DirectoryError>;
    async fn tournament(
        &self,
        tournament_id: &str,
    ) -> Result<Option<CslTournament>, DirectoryError>;
    /// Look a match up by the `external_ref` reported by the telemetry plugin.
    async fn match_by_external_ref(
        &self,
        external_ref: &str,
    ) -> Result<Option<CslMatch>, DirectoryError>;
    async fn start_account_link(&self, req: &LinkStartRequest)
    -> Result<LinkStart, DirectoryError>;
    async fn complete_account_link(
        &self,
        link_id: &str,
        req: &LinkCompleteRequest,
    ) -> Result<CslPlayer, DirectoryError>;
}

// ------------------------------------------------------------------------- static directory

/// Serde-loadable contents of a [`StaticDirectory`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticDirectoryData {
    #[serde(default)]
    pub players: Vec<CslPlayer>,
    #[serde(default)]
    pub teams: Vec<CslTeam>,
    #[serde(default)]
    pub tournaments: Vec<CslTournament>,
    #[serde(default)]
    pub matches: Vec<CslMatch>,
}

/// Directory backed by admin-entered data. Account linking is unsupported (there is no CSL
/// identity provider to link against); the backend should fall back to Steam-only identity.
#[derive(Debug, Clone, Default)]
pub struct StaticDirectory {
    players: HashMap<SteamId, CslPlayer>,
    teams: HashMap<String, CslTeam>,
    tournaments: HashMap<String, CslTournament>,
    matches: HashMap<String, CslMatch>,
}

impl StaticDirectory {
    pub fn new(data: StaticDirectoryData) -> Self {
        let mut d = Self::default();
        for p in data.players {
            d.players.insert(p.steam_id, p);
        }
        // Roster members of teams also resolve as players if not listed explicitly.
        for t in data.teams {
            for m in &t.roster {
                d.players.entry(m.steam_id).or_insert_with(|| CslPlayer {
                    csl_player_id: m.csl_player_id.clone(),
                    steam_id: m.steam_id,
                    display_name: m.display_name.clone(),
                    team_id: Some(t.team_id.clone()),
                    team_name: Some(t.name.clone()),
                });
            }
            d.teams.insert(t.team_id.clone(), t);
        }
        for t in data.tournaments {
            d.tournaments.insert(t.tournament_id.clone(), t);
        }
        for m in data.matches {
            d.matches.insert(m.external_ref.clone(), m);
        }
        d
    }

    pub fn from_json(json: &str) -> Result<Self, DirectoryError> {
        let data: StaticDirectoryData =
            serde_json::from_str(json).map_err(|e| DirectoryError::Decode(e.to_string()))?;
        Ok(Self::new(data))
    }

    pub fn from_json_file(path: &std::path::Path) -> Result<Self, DirectoryError> {
        let s = std::fs::read_to_string(path).map_err(|e| DirectoryError::Config(e.to_string()))?;
        Self::from_json(&s)
    }
}

#[async_trait]
impl CslDirectory for StaticDirectory {
    async fn player_by_steam(
        &self,
        steam_id: SteamId,
    ) -> Result<Option<CslPlayer>, DirectoryError> {
        Ok(self.players.get(&steam_id).cloned())
    }
    async fn team(&self, team_id: &str) -> Result<Option<CslTeam>, DirectoryError> {
        Ok(self.teams.get(team_id).cloned())
    }
    async fn tournament(
        &self,
        tournament_id: &str,
    ) -> Result<Option<CslTournament>, DirectoryError> {
        Ok(self.tournaments.get(tournament_id).cloned())
    }
    async fn match_by_external_ref(
        &self,
        external_ref: &str,
    ) -> Result<Option<CslMatch>, DirectoryError> {
        Ok(self.matches.get(external_ref).cloned())
    }
    async fn start_account_link(&self, _: &LinkStartRequest) -> Result<LinkStart, DirectoryError> {
        Err(DirectoryError::Unsupported)
    }
    async fn complete_account_link(
        &self,
        _: &str,
        _: &LinkCompleteRequest,
    ) -> Result<CslPlayer, DirectoryError> {
        Err(DirectoryError::Unsupported)
    }
}

// ------------------------------------------------------------------------------- TTL cache

/// Tiny bounded TTL cache. Caches negative results (`None`) with a shorter TTL.
struct TtlCache<K, V> {
    ttl: Duration,
    negative_ttl: Duration,
    capacity: usize,
    map: Mutex<HashMap<K, (Instant, Option<V>)>>,
}

impl<K: Eq + Hash + Clone, V: Clone> TtlCache<K, V> {
    fn new(ttl: Duration, negative_ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl,
            negative_ttl,
            capacity,
            map: Mutex::new(HashMap::new()),
        }
    }

    fn get(&self, k: &K) -> Option<Option<V>> {
        let map = self.map.lock().ok()?;
        let (at, v) = map.get(k)?;
        let ttl = if v.is_some() {
            self.ttl
        } else {
            self.negative_ttl
        };
        (at.elapsed() < ttl).then(|| v.clone())
    }

    fn put(&self, k: K, v: Option<V>) {
        if self.ttl.is_zero() {
            return;
        }
        let Ok(mut map) = self.map.lock() else { return };
        if map.len() >= self.capacity && !map.contains_key(&k) {
            let (ttl, nttl) = (self.ttl, self.negative_ttl);
            map.retain(|_, (at, v)| at.elapsed() < if v.is_some() { ttl } else { nttl });
            if map.len() >= self.capacity {
                map.clear();
            }
        }
        map.insert(k, (Instant::now(), v));
    }
}

// --------------------------------------------------------------------------- HTTP directory

/// Configuration of [`HttpCslDirectory`].
#[derive(Clone)]
pub struct HttpDirectoryConfig {
    /// Base URL of the proposed CSL directory API including version prefix, e.g.
    /// `https://api.example-csl.invalid/csl-directory/v1`.
    pub base_url: String,
    /// Bearer credential issued by CSL to CSL Capture. Never logged.
    pub api_key: String,
    pub request_timeout: Duration,
    /// Retries after the first attempt, for idempotent GETs only.
    pub max_retries: u32,
    /// Delay before retry `n` is `retry_base_delay * 2^n`.
    pub retry_base_delay: Duration,
    pub cache_ttl: Duration,
    pub negative_cache_ttl: Duration,
    pub cache_capacity: usize,
}

impl HttpDirectoryConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            request_timeout: Duration::from_secs(5),
            max_retries: 2,
            retry_base_delay: Duration::from_millis(200),
            cache_ttl: Duration::from_secs(300),
            negative_cache_ttl: Duration::from_secs(30),
            cache_capacity: 4096,
        }
    }
}

impl fmt::Debug for HttpDirectoryConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpDirectoryConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("request_timeout", &self.request_timeout)
            .field("max_retries", &self.max_retries)
            .finish_non_exhaustive()
    }
}

/// Maximum accepted size of a directory response body.
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Client for the **proposed** CSL directory API (see `docs/csl-integration-spec.md` §5).
pub struct HttpCslDirectory {
    cfg: HttpDirectoryConfig,
    base: reqwest::Url,
    client: reqwest::Client,
    players: TtlCache<SteamId, CslPlayer>,
    teams: TtlCache<String, CslTeam>,
    tournaments: TtlCache<String, CslTournament>,
    matches: TtlCache<String, CslMatch>,
}

impl fmt::Debug for HttpCslDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpCslDirectory")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl HttpCslDirectory {
    /// Production constructor. `base_url` must be `https`, except for loopback hosts
    /// (`localhost`, `127.0.0.0/8`, `::1`) which are allowed for local mocks and dev.
    pub fn new(cfg: HttpDirectoryConfig) -> Result<Self, DirectoryError> {
        Self::build(cfg, false)
    }

    /// Dev/test constructor: additionally allows plain `http` to any host. Never use in
    /// production: the bearer API key would be sent in clear text.
    pub fn new_insecure_for_tests(cfg: HttpDirectoryConfig) -> Result<Self, DirectoryError> {
        Self::build(cfg, true)
    }

    fn build(cfg: HttpDirectoryConfig, allow_insecure: bool) -> Result<Self, DirectoryError> {
        let client = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            // The API key must only ever go to the configured host.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-capture-directory/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| DirectoryError::Config(e.to_string()))?;
        Self::with_client_inner(cfg, client, allow_insecure)
    }

    /// Use a caller-configured client (proxy, extra root CAs, tests).
    /// The same https-or-loopback rule as [`HttpCslDirectory::new`] applies.
    pub fn with_client(
        cfg: HttpDirectoryConfig,
        client: reqwest::Client,
    ) -> Result<Self, DirectoryError> {
        Self::with_client_inner(cfg, client, false)
    }

    fn with_client_inner(
        cfg: HttpDirectoryConfig,
        client: reqwest::Client,
        allow_insecure: bool,
    ) -> Result<Self, DirectoryError> {
        let base = reqwest::Url::parse(&cfg.base_url)
            .map_err(|e| DirectoryError::Config(format!("base_url: {e}")))?;
        if base.cannot_be_a_base() || !matches!(base.scheme(), "http" | "https") {
            return Err(DirectoryError::Config("base_url must be http(s)".into()));
        }
        if base.scheme() == "http" && !allow_insecure && !is_loopback(&base) {
            return Err(DirectoryError::Config(
                "base_url must use https (plain http is only allowed for loopback hosts)".into(),
            ));
        }
        let mk = |_: ()| (cfg.cache_ttl, cfg.negative_cache_ttl, cfg.cache_capacity);
        let (t, n, c) = mk(());
        Ok(Self {
            players: TtlCache::new(t, n, c),
            teams: TtlCache::new(t, n, c),
            tournaments: TtlCache::new(t, n, c),
            matches: TtlCache::new(t, n, c),
            cfg,
            base,
            client,
        })
    }

    fn url(&self, segments: &[&str]) -> reqwest::Url {
        let mut u = self.base.clone();
        if let Ok(mut s) = u.path_segments_mut() {
            s.pop_if_empty().extend(segments);
        }
        u
    }

    /// Reads a JSON body with a hard size cap (also checked against `Content-Length`).
    async fn read_json<T: serde::de::DeserializeOwned>(
        mut resp: reqwest::Response,
    ) -> Result<T, DirectoryError> {
        if resp
            .content_length()
            .is_some_and(|l| l > MAX_RESPONSE_BYTES)
        {
            return Err(DirectoryError::Decode("response too large".into()));
        }
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| DirectoryError::Transport(e.without_url().to_string()))?
        {
            if buf.len() as u64 + chunk.len() as u64 > MAX_RESPONSE_BYTES {
                return Err(DirectoryError::Decode("response too large".into()));
            }
            buf.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&buf).map_err(|e| DirectoryError::Decode(e.to_string()))
    }

    async fn send_once(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, DirectoryError> {
        req.bearer_auth(&self.cfg.api_key)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    DirectoryError::Timeout
                } else {
                    DirectoryError::Transport(e.without_url().to_string())
                }
            })
    }

    /// GET with retry on transport errors, timeouts, 429 and 5xx. 404 -> `Ok(None)`.
    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        segments: &[&str],
    ) -> Result<Option<T>, DirectoryError> {
        let url = self.url(segments);
        let mut attempt = 0u32;
        loop {
            let outcome = match self.send_once(self.client.get(url.clone())).await {
                Ok(resp) => {
                    let st = resp.status().as_u16();
                    match st {
                        200..=299 => {
                            return Self::read_json::<T>(resp).await.map(Some);
                        }
                        404 => return Ok(None),
                        401 | 403 => return Err(DirectoryError::Unauthorized(st)),
                        429 | 500..=599 => DirectoryError::Status(st),
                        _ => return Err(DirectoryError::Status(st)),
                    }
                }
                Err(e @ (DirectoryError::Timeout | DirectoryError::Transport(_))) => e,
                Err(e) => return Err(e),
            };
            if attempt >= self.cfg.max_retries {
                return Err(outcome);
            }
            let delay = self
                .cfg
                .retry_base_delay
                .saturating_mul(1u32 << attempt.min(10));
            tracing::debug!(attempt, ?delay, "csl directory request failed, retrying");
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    /// POST without retries (not idempotent).
    async fn post_json<B: Serialize, T: serde::de::DeserializeOwned>(
        &self,
        segments: &[&str],
        body: &B,
    ) -> Result<T, DirectoryError> {
        let resp = self
            .send_once(self.client.post(self.url(segments)).json(body))
            .await?;
        let st = resp.status().as_u16();
        match st {
            200..=299 => Self::read_json::<T>(resp).await,
            401 | 403 => Err(DirectoryError::Unauthorized(st)),
            _ => Err(DirectoryError::Status(st)),
        }
    }

    async fn cached_get<K, V>(
        &self,
        cache: &TtlCache<K, V>,
        key: K,
        segments: &[&str],
    ) -> Result<Option<V>, DirectoryError>
    where
        K: Eq + Hash + Clone,
        V: Clone + serde::de::DeserializeOwned,
    {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit);
        }
        let v = self.get_json::<V>(segments).await?;
        cache.put(key, v.clone());
        Ok(v)
    }
}

#[async_trait]
impl CslDirectory for HttpCslDirectory {
    async fn player_by_steam(
        &self,
        steam_id: SteamId,
    ) -> Result<Option<CslPlayer>, DirectoryError> {
        let id = steam_id.to_string();
        self.cached_get(&self.players, steam_id, &["players", "by-steam", &id])
            .await
    }
    async fn team(&self, team_id: &str) -> Result<Option<CslTeam>, DirectoryError> {
        self.cached_get(&self.teams, team_id.to_string(), &["teams", team_id])
            .await
    }
    async fn tournament(
        &self,
        tournament_id: &str,
    ) -> Result<Option<CslTournament>, DirectoryError> {
        self.cached_get(
            &self.tournaments,
            tournament_id.to_string(),
            &["tournaments", tournament_id],
        )
        .await
    }
    async fn match_by_external_ref(
        &self,
        external_ref: &str,
    ) -> Result<Option<CslMatch>, DirectoryError> {
        self.cached_get(
            &self.matches,
            external_ref.to_string(),
            &["matches", external_ref],
        )
        .await
    }
    async fn start_account_link(
        &self,
        req: &LinkStartRequest,
    ) -> Result<LinkStart, DirectoryError> {
        self.post_json(&["account-links"], req).await
    }
    async fn complete_account_link(
        &self,
        link_id: &str,
        req: &LinkCompleteRequest,
    ) -> Result<CslPlayer, DirectoryError> {
        self.post_json(&["account-links", link_id, "complete"], req)
            .await
    }
}

// ------------------------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[derive(Debug, Clone)]
    struct Req {
        method: String,
        path: String,
        auth: Option<String>,
        body: String,
    }

    struct Resp(u16, String);

    type Handler = Arc<dyn Fn(&Req, usize) -> Resp + Send + Sync>;

    /// Test-only HTTP/1.1 server. Handler receives the request and the 0-based request count.
    async fn spawn(handler: Handler) -> (SocketAddr, Arc<Mutex<Vec<Req>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log: Arc<Mutex<Vec<Req>>> = Arc::default();
        let log2 = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let handler = handler.clone();
                let log = log2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let head_end = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break p + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.lines();
                    let first = lines.next().unwrap_or("").to_string();
                    let mut parts = first.split(' ');
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let mut auth = None;
                    let mut clen = 0usize;
                    for l in lines {
                        let lower = l.to_ascii_lowercase();
                        if let Some(v) = lower.strip_prefix("content-length:") {
                            clen = v.trim().parse().unwrap_or(0);
                        }
                        if lower.starts_with("authorization:") {
                            auth = Some(l["authorization:".len()..].trim().to_string());
                        }
                    }
                    while buf.len() < head_end + clen {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    let req = Req {
                        method,
                        path,
                        auth,
                        body,
                    };
                    let idx = {
                        let mut g = log.lock().unwrap();
                        g.push(req.clone());
                        g.len() - 1
                    };
                    let Resp(status, rbody) = handler(&req, idx);
                    let out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{rbody}",
                        rbody.len()
                    );
                    let _ = sock.write_all(out.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (addr, log)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap()
    }

    fn dir(addr: SocketAddr, tweak: impl FnOnce(&mut HttpDirectoryConfig)) -> HttpCslDirectory {
        let mut cfg = HttpDirectoryConfig::new(format!("http://{addr}/csl/v1"), "k-123");
        cfg.retry_base_delay = Duration::from_millis(5);
        tweak(&mut cfg);
        HttpCslDirectory::with_client(cfg, client()).unwrap()
    }

    const PLAYER: &str = r#"{"csl_player_id":"p-9","steam_id":"76561198000000001","display_name":"Ace","team_id":"t1","team_name":"Alpha"}"#;

    #[tokio::test]
    async fn player_lookup_sends_auth_caches_hits_and_misses() {
        let h: Handler = Arc::new(|r, _| {
            if r.path.ends_with("/76561198000000001") {
                Resp(200, PLAYER.into())
            } else {
                Resp(404, "{}".into())
            }
        });
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        let p = d
            .player_by_steam(SteamId(76561198000000001))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(p.display_name, "Ace");
        assert_eq!(p.team_name.as_deref(), Some("Alpha"));
        // cached
        d.player_by_steam(SteamId(76561198000000001)).await.unwrap();
        assert_eq!(d.player_by_steam(SteamId(5)).await.unwrap(), None);
        assert_eq!(d.player_by_steam(SteamId(5)).await.unwrap(), None); // negative cached
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].method, "GET");
        assert_eq!(log[0].path, "/csl/v1/players/by-steam/76561198000000001");
        assert_eq!(log[0].auth.as_deref(), Some("Bearer k-123"));
    }

    #[tokio::test]
    async fn oversized_response_is_rejected() {
        let h: Handler = Arc::new(|_, _| {
            let pad = "x".repeat(MAX_RESPONSE_BYTES as usize + 10);
            Resp(200, format!(r#"{{"display_name":"{pad}"}}"#))
        });
        let (addr, _log) = spawn(h).await;
        let d = dir(addr, |c| c.max_retries = 0);
        let e = d.player_by_steam(SteamId(76561198000000001)).await;
        assert!(matches!(e, Err(DirectoryError::Decode(_))), "{e:?}");
    }

    #[tokio::test]
    async fn retries_5xx_then_succeeds_and_gives_up_after_max() {
        let h: Handler = Arc::new(|_, i| {
            if i < 2 {
                Resp(503, "{}".into())
            } else {
                Resp(200, PLAYER.into())
            }
        });
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        assert!(
            d.player_by_steam(SteamId(76561198000000001))
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(log.lock().unwrap().len(), 3);

        let h: Handler = Arc::new(|_, _| Resp(500, "{}".into()));
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |c| c.max_retries = 1);
        let e = d.team("x").await.unwrap_err();
        assert!(matches!(e, DirectoryError::Status(500)));
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn auth_failure_not_retried_and_errors_not_cached() {
        let h: Handler = Arc::new(|_, _| Resp(401, "{}".into()));
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        let e = d.tournament("t").await.unwrap_err();
        assert!(matches!(e, DirectoryError::Unauthorized(401)));
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn timeout_is_reported_and_retried() {
        // Listener that accepts but never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(0usize));
        let hits2 = hits.clone();
        tokio::spawn(async move {
            let mut held = vec![];
            while let Ok((s, _)) = listener.accept().await {
                *hits2.lock().unwrap() += 1;
                held.push(s);
            }
        });
        let c = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(80))
            .build()
            .unwrap();
        let mut cfg = HttpDirectoryConfig::new(format!("http://{addr}/v1"), "k");
        cfg.retry_base_delay = Duration::from_millis(1);
        cfg.max_retries = 1;
        let d = HttpCslDirectory::with_client(cfg, c).unwrap();
        let e = d.team("t").await.unwrap_err();
        assert!(matches!(e, DirectoryError::Timeout));
        assert_eq!(*hits.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn match_ref_is_path_encoded_and_decoded() {
        let body = r#"{"external_ref":"8v8/2026 #7","tournament_name":"Cup","format":"5v5","region":"eu","status":"live","teams":[{"team_id":"a","name":"A","roster":[{"csl_player_id":"1","steam_id":"76561198000000001","display_name":"Ace"}]}]}"#;
        let h: Handler = Arc::new(move |_, _| Resp(200, body.into()));
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        let m = d
            .match_by_external_ref("8v8/2026 #7")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m.format, TeamFormat::FiveVFive);
        assert_eq!(m.region, Region::Eu);
        assert_eq!(m.teams[0].roster[0].steam_id, SteamId(76561198000000001));
        assert_eq!(
            log.lock().unwrap()[0].path,
            "/csl/v1/matches/8v8%2F2026%20%237"
        );
    }

    #[tokio::test]
    async fn account_linking_posts_json_without_retry() {
        let h: Handler = Arc::new(|r, _| {
            if r.path.ends_with("/account-links") {
                Resp(200, r#"{"link_id":"L1","authorize_url":"https://csl.example/a?x=1","expires_in_s":600}"#.into())
            } else if r.path.ends_with("/account-links/L1/complete") {
                Resp(200, PLAYER.into())
            } else {
                Resp(404, "{}".into())
            }
        });
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        let ls = d
            .start_account_link(&LinkStartRequest {
                steam_id: SteamId(76561198000000001),
                redirect_uri: "https://app.example/cb".into(),
                state: "st".into(),
            })
            .await
            .unwrap();
        assert_eq!(ls.link_id, "L1");
        let p = d
            .complete_account_link(
                "L1",
                &LinkCompleteRequest {
                    code: "c".into(),
                    state: "st".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(p.csl_player_id, "p-9");
        {
            let log = log.lock().unwrap();
            assert_eq!(log[0].method, "POST");
            let v: serde_json::Value = serde_json::from_str(&log[0].body).unwrap();
            assert_eq!(v["steam_id"], "76561198000000001");
            assert_eq!(v["state"], "st");
        }
        // 5xx on POST is not retried
        let h: Handler = Arc::new(|_, _| Resp(502, "{}".into()));
        let (addr, log) = spawn(h).await;
        let d = dir(addr, |_| {});
        let e = d
            .complete_account_link(
                "L",
                &LinkCompleteRequest {
                    code: "c".into(),
                    state: "s".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(e, DirectoryError::Status(502)));
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn bad_json_is_decode_error() {
        let h: Handler = Arc::new(|_, _| Resp(200, "<html>".into()));
        let (addr, _) = spawn(h).await;
        let d = dir(addr, |_| {});
        assert!(matches!(d.team("t").await, Err(DirectoryError::Decode(_))));
    }

    #[test]
    fn config_validation_and_redacted_debug() {
        assert!(matches!(
            HttpCslDirectory::new(HttpDirectoryConfig::new("not a url", "k")),
            Err(DirectoryError::Config(_))
        ));
        assert!(matches!(
            HttpCslDirectory::new(HttpDirectoryConfig::new("ftp://x/", "k")),
            Err(DirectoryError::Config(_))
        ));
        let dbg = format!(
            "{:?}",
            HttpDirectoryConfig::new("https://x/v1", "topsecret")
        );
        assert!(!dbg.contains("topsecret"));
    }

    #[test]
    fn plain_http_only_for_loopback_or_insecure_ctor() {
        let mk = |u: &str| HttpDirectoryConfig::new(u, "k");
        assert!(HttpCslDirectory::new(mk("https://dir.example.org/v1")).is_ok());
        for ok in [
            "http://127.0.0.1:9/v1",
            "http://localhost/v1",
            "http://[::1]:9/v1",
        ] {
            assert!(HttpCslDirectory::new(mk(ok)).is_ok(), "{ok}");
        }
        for bad in [
            "http://dir.example.org/v1",
            "http://10.0.0.5/v1",
            "http://127.0.0.1.evil.org/",
        ] {
            assert!(HttpCslDirectory::new(mk(bad)).is_err(), "{bad}");
            assert!(HttpCslDirectory::with_client(mk(bad), reqwest::Client::new()).is_err());
            assert!(HttpCslDirectory::new_insecure_for_tests(mk(bad)).is_ok());
        }
    }

    #[test]
    fn cache_expires_and_is_bounded() {
        // Wide margins between the TTLs: under a loaded CI host a nominal 8 ms sleep has been
        // seen to overshoot a 20 ms positive TTL. The positive TTL is 1.5 s so a scheduling
        // delay of over a second is needed to flake.
        let c: TtlCache<u32, u32> =
            TtlCache::new(Duration::from_millis(1_500), Duration::from_millis(30), 2);
        c.put(1, Some(10));
        c.put(2, None);
        assert_eq!(c.get(&1), Some(Some(10)));
        assert_eq!(c.get(&2), Some(None));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(c.get(&2), None); // negative ttl shorter
        assert_eq!(c.get(&1), Some(Some(10)));
        c.put(3, Some(30));
        c.put(4, Some(40)); // over capacity: purge/clear
        assert!(c.map.lock().unwrap().len() <= 2);
        std::thread::sleep(Duration::from_millis(1_600));
        assert_eq!(c.get(&4), None);
    }

    #[tokio::test]
    async fn static_directory_from_json() {
        let json = r#"{
          "teams":[{"team_id":"a","name":"Alpha","region":"na","roster":[
              {"csl_player_id":"1","steam_id":"76561198000000001","display_name":"Ace","role":"captain"}]}],
          "players":[{"csl_player_id":"2","steam_id":"76561198000000002","display_name":"Bo"}],
          "tournaments":[{"tournament_id":"T","name":"Cup","format":"2v2"}],
          "matches":[{"external_ref":"M1","format":"2v2","region":"na","teams":[]}]
        }"#;
        let d = StaticDirectory::from_json(json).unwrap();
        let ace = d
            .player_by_steam(SteamId(76561198000000001))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ace.team_name.as_deref(), Some("Alpha"));
        assert!(
            d.player_by_steam(SteamId(76561198000000002))
                .await
                .unwrap()
                .is_some()
        );
        assert!(d.player_by_steam(SteamId(3)).await.unwrap().is_none());
        assert_eq!(d.team("a").await.unwrap().unwrap().roster.len(), 1);
        assert_eq!(
            d.tournament("T").await.unwrap().unwrap().format,
            Some(TeamFormat::TwoVTwo)
        );
        assert!(d.match_by_external_ref("M1").await.unwrap().is_some());
        assert!(matches!(
            d.start_account_link(&LinkStartRequest {
                steam_id: SteamId(1),
                redirect_uri: String::new(),
                state: String::new()
            })
            .await,
            Err(DirectoryError::Unsupported)
        ));
        assert!(StaticDirectory::from_json("{bad").is_err());
    }
}
