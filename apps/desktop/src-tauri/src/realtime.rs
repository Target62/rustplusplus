//! Realtime client (`GET /v1/realtime`, API.md §3): one WebSocket while signed in, bearer auth
//! via `Sec-WebSocket-Protocol: csl.v1, bearer.<token>`, `Hello` protocol check, `Ping` every
//! 10 s feeding [`TimeSync`], reconnect with exponential backoff (1 s → 60 s, jittered), and
//! the `Goodbye` reasons (revoked session → sign out; expired token → refresh and reconnect).
//!
//! What the messages *mean* for the app (gate, auto-clip, status) is the [`RealtimeHandler`]'s
//! business (core.rs); this module only keeps the connection healthy.

use crate::auth::{Auth, AuthError};
use crate::timesync::TimeSync;
use crate::util::now_ms;
use async_trait::async_trait;
use csl_contracts::realtime::{ClientMessage, GoodbyeReason, ServerMessage};
use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

pub const PING_EVERY: Duration = Duration::from_secs(10);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// No frame at all (Pong included) for this long: the connection is dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(35);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// A connection that lasted this long resets the backoff.
const STABLE_AFTER: Duration = Duration::from_secs(30);
/// F-47: the upgrade was rate limited (`429`) without a usable `Retry-After`.
const RATE_LIMIT_DEFAULT: Duration = Duration::from_secs(30);
/// A `Retry-After` longer than this is clamped (a bad header must not park the client for days).
const RATE_LIMIT_MAX: Duration = Duration::from_secs(300);

/// The account session as the realtime client needs it ([`Auth`] in the app, a fake in tests).
#[async_trait]
pub trait SessionSource: Send + Sync + 'static {
    fn signed_in(&self) -> watch::Receiver<bool>;
    /// A valid access token and the generation of the session it belongs to.
    async fn access_token(&self) -> Result<(String, u64), AuthError>;
    async fn invalidate(&self);
    /// The server revoked the session of `generation` (`Goodbye { session_revoked }`).
    /// `true`: the current session was dropped. `false`: a sign-in replaced that session since
    /// (SEC-204 re-login), so the client reconnects with the new one.
    async fn revoked(&self, generation: u64) -> bool;
}

#[async_trait]
impl SessionSource for Auth {
    fn signed_in(&self) -> watch::Receiver<bool> {
        self.subscribe()
    }
    async fn access_token(&self) -> Result<(String, u64), AuthError> {
        self.session_token().await
    }
    async fn invalidate(&self) {
        self.invalidate_access().await;
    }
    async fn revoked(&self, generation: u64) -> bool {
        self.session_revoked(generation).await
    }
}

/// Receives the app-level messages (everything but `Hello`/`Pong`/`Goodbye`/`Error`).
pub trait RealtimeHandler: Send + Sync + 'static {
    fn connected(&self, connected: bool);
    /// `out` sends client messages (e.g. `HighlightAck`) on the current connection.
    fn message(&self, msg: ServerMessage, out: &mpsc::UnboundedSender<ClientMessage>);
    /// The server ended the session (`Goodbye { session_revoked }`); the session source has
    /// already signed out. The client then waits for a new sign-in: no reconnect attempts.
    fn session_revoked(&self) {}
}

/// `https://host` → `wss://host/v1/realtime` (`http` → `ws` for local dev).
pub fn realtime_url(api_base: &str) -> String {
    let base = api_base.trim_end_matches('/');
    let ws = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_owned()
    };
    format!("{ws}/v1/realtime")
}

fn backoff(attempt: u32) -> Duration {
    let exp = BACKOFF_BASE
        .saturating_mul(1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX))
        .min(BACKOFF_MAX);
    exp.mul_f64(0.5 + 0.5 * fastrand::f64())
}

/// `Retry-After` as delta-seconds (the form the API sends). An HTTP-date or garbage falls back
/// to [`RATE_LIMIT_DEFAULT`]; the result is clamped to `1 s ..= RATE_LIMIT_MAX`.
fn retry_after(value: Option<&str>) -> Duration {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(RATE_LIMIT_DEFAULT)
        .clamp(Duration::from_secs(1), RATE_LIMIT_MAX)
}

/// Why the WebSocket upgrade failed.
#[derive(Debug)]
enum ConnectError {
    /// The server answered the upgrade with an HTTP status instead of `101`.
    Status {
        code: u16,
        retry_after: Option<String>,
    },
    Other(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { code, .. } => write!(f, "upgrade refused with HTTP {code}"),
            Self::Other(e) => f.write_str(e),
        }
    }
}

#[derive(Clone)]
pub struct RealtimeHandle {
    time: Arc<Mutex<TimeSync>>,
    shutdown: watch::Sender<bool>,
}

impl RealtimeHandle {
    /// Current server-offset estimate (min-RTT filtered).
    pub fn time_sync(&self) -> TimeSync {
        self.time.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

pub fn spawn(
    url: String,
    session: Arc<dyn SessionSource>,
    handler: Arc<dyn RealtimeHandler>,
) -> RealtimeHandle {
    let (shutdown, shutdown_rx) = watch::channel(false);
    let handle = RealtimeHandle {
        time: Arc::new(Mutex::new(TimeSync::default())),
        shutdown,
    };
    let client = Client {
        url,
        session,
        handler,
        time: Arc::clone(&handle.time),
    };
    tokio::spawn(client.run(shutdown_rx));
    handle
}

enum End {
    Shutdown,
    /// Reconnect after a backoff.
    Retry(String),
    /// F-47: the upgrade got `429`; wait at least this long (and at least the normal backoff).
    RateLimited(Duration),
    /// Reconnect right away (fresh token).
    Immediate,
    /// Wait until signed in again.
    SignedOut,
    /// Protocol mismatch: reconnecting will not help until the app is updated.
    Incompatible(u32),
}

struct Client {
    url: String,
    session: Arc<dyn SessionSource>,
    handler: Arc<dyn RealtimeHandler>,
    time: Arc<Mutex<TimeSync>>,
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Client {
    async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let mut signed_in = self.session.signed_in();
        let mut attempt = 0u32;
        loop {
            if *shutdown.borrow() {
                return;
            }
            if !*signed_in.borrow_and_update() {
                tokio::select! {
                    _ = shutdown.changed() => {}
                    r = signed_in.changed() => if r.is_err() { return },
                }
                continue;
            }
            let started = tokio::time::Instant::now();
            let end = self.session_once(&mut shutdown, &mut signed_in).await;
            self.handler.connected(false);
            if started.elapsed() >= STABLE_AFTER {
                attempt = 0;
            }
            let wait = match end {
                End::Shutdown => return,
                End::SignedOut => continue,
                End::Immediate => {
                    attempt = 0;
                    Duration::from_millis(200)
                }
                End::Retry(why) => {
                    let d = backoff(attempt);
                    attempt = attempt.saturating_add(1);
                    tracing::info!(%why, delay_ms = d.as_millis() as u64, "realtime reconnecting");
                    d
                }
                End::RateLimited(after) => {
                    let d = backoff(attempt).max(after);
                    attempt = attempt.saturating_add(1);
                    tracing::warn!(
                        delay_ms = d.as_millis() as u64,
                        "realtime rate limited; backing off"
                    );
                    d
                }
                End::Incompatible(server) => {
                    tracing::error!(
                        server,
                        ours = csl_contracts::PROTOCOL_VERSION,
                        "realtime protocol mismatch; update CSL Capture"
                    );
                    BACKOFF_MAX * 10
                }
            };
            tokio::select! {
                _ = shutdown.changed() => {}
                _ = signed_in.changed() => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    async fn connect(&self, token: &str) -> Result<Ws, ConnectError> {
        let mut req = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|e| ConnectError::Other(e.to_string()))?;
        let protocols =
            HeaderValue::from_str(&format!("csl.v1, bearer.{token}")).map_err(|_| {
                ConnectError::Other("access token is not a valid header value".to_owned())
            })?;
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", protocols);
        match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(req)).await {
            Err(_) => Err(ConnectError::Other("connect timed out".into())),
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp))) => {
                Err(ConnectError::Status {
                    code: resp.status().as_u16(),
                    retry_after: resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                })
            }
            Ok(Err(e)) => Err(ConnectError::Other(e.to_string())),
            Ok(Ok((ws, _))) => Ok(ws),
        }
    }

    async fn session_once(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        signed_in: &mut watch::Receiver<bool>,
    ) -> End {
        let (token, generation) = match self.session.access_token().await {
            Ok(t) => t,
            Err(AuthError::NotSignedIn | AuthError::SessionExpired) => return End::SignedOut,
            Err(e) => return End::Retry(e.to_string()),
        };
        let mut ws = match self.connect(&token).await {
            Ok(ws) => ws,
            Err(ConnectError::Status { code: 401, .. }) => {
                self.session.invalidate().await;
                return End::Retry("upgrade refused with HTTP 401".into());
            }
            Err(ConnectError::Status {
                code: 429,
                retry_after: after,
            }) => return End::RateLimited(retry_after(after.as_deref())),
            Err(e) => return End::Retry(e.to_string()),
        };

        // Hello first.
        let hello = tokio::time::timeout(HELLO_TIMEOUT, next_server_message(&mut ws)).await;
        match hello {
            Ok(Some(ServerMessage::Hello {
                protocol,
                server_time_ms,
            })) => {
                if protocol != csl_contracts::PROTOCOL_VERSION {
                    let _ = ws.close(None).await;
                    return End::Incompatible(protocol);
                }
                let mut ts = self.time.lock().unwrap_or_else(|p| p.into_inner());
                ts.clear();
                ts.seed_from_hello(server_time_ms, now_ms());
            }
            Ok(Some(other)) => return End::Retry(format!("expected hello, got {other:?}")),
            Ok(None) => return End::Retry("closed before hello".into()),
            Err(_) => return End::Retry("no hello".into()),
        }
        self.handler.connected(true);

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ClientMessage>();
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_frame = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    let _ = ws.close(None).await;
                    return End::Shutdown;
                }
                _ = signed_in.changed() => {
                    if !*signed_in.borrow() {
                        let _ = ws.close(None).await;
                        return End::SignedOut;
                    }
                }
                _ = ping.tick() => {
                    if last_frame.elapsed() > IDLE_TIMEOUT {
                        return End::Retry("connection idle".into());
                    }
                    if let Err(e) = send(&mut ws, &ClientMessage::Ping { client_time_ms: now_ms() }).await {
                        return End::Retry(e);
                    }
                }
                Some(out) = out_rx.recv() => {
                    if let Err(e) = send(&mut ws, &out).await {
                        return End::Retry(e);
                    }
                }
                frame = ws.next() => {
                    last_frame = tokio::time::Instant::now();
                    let text = match frame {
                        None => return End::Retry("connection closed".into()),
                        Some(Err(e)) => return End::Retry(e.to_string()),
                        Some(Ok(Message::Text(t))) => t,
                        Some(Ok(Message::Close(_))) => return End::Retry("server closed".into()),
                        Some(Ok(_)) => continue,
                    };
                    let msg = match serde_json::from_str::<ServerMessage>(text.as_str()) {
                        Ok(m) => m,
                        Err(e) => {
                            tracing::warn!(error = %e, "unparsable realtime message ignored");
                            continue;
                        }
                    };
                    match msg {
                        ServerMessage::Pong { client_time_ms, server_time_ms } => {
                            self.time
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .add(client_time_ms, server_time_ms, now_ms());
                        }
                        ServerMessage::Hello { .. } | ServerMessage::Unknown => {}
                        ServerMessage::Error { code, message } => {
                            tracing::warn!(%code, %message, "realtime server rejected a frame");
                        }
                        ServerMessage::Goodbye { reason } => {
                            tracing::info!(?reason, "realtime goodbye");
                            return match reason {
                                GoodbyeReason::SessionRevoked => {
                                    let _ = ws.close(None).await;
                                    if self.session.revoked(generation).await {
                                        self.handler.session_revoked();
                                        End::SignedOut
                                    } else {
                                        // The socket belonged to a session a new sign-in
                                        // replaced (and revoked): reconnect with the new one.
                                        End::Immediate
                                    }
                                }
                                // T2.15: sent with close 1008 when the access token expires.
                                // Refresh and reconnect at once, no backoff.
                                GoodbyeReason::TokenExpired => {
                                    self.session.invalidate().await;
                                    End::Immediate
                                }
                                // T2.15: close 1001 on redeploy. The normal backoff (jittered)
                                // spreads the reconnects of every client.
                                GoodbyeReason::ServerShutdown => {
                                    End::Retry("server shutting down".into())
                                }
                                other => End::Retry(format!("goodbye: {other:?}")),
                            };
                        }
                        other => self.handler.message(other, &out_tx),
                    }
                }
            }
        }
    }
}

async fn next_server_message(ws: &mut Ws) -> Option<ServerMessage> {
    while let Some(frame) = ws.next().await {
        match frame {
            Ok(Message::Text(t)) => match serde_json::from_str(t.as_str()) {
                Ok(m) => return Some(m),
                Err(e) => tracing::warn!(error = %e, "unparsable realtime message ignored"),
            },
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
    None
}

async fn send(ws: &mut Ws, msg: &ClientMessage) -> Result<(), String> {
    let text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    ws.send(Message::text(text))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::extract::ws::{Message as AxMsg, WebSocket, WebSocketUpgrade};
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use csl_contracts::ids::MatchId;
    use csl_contracts::realtime::LiveMatch;
    use csl_contracts::telemetry::{Region, TeamFormat};
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn urls() {
        assert_eq!(
            realtime_url("https://api.example.test/"),
            "wss://api.example.test/v1/realtime"
        );
        assert_eq!(
            realtime_url("http://127.0.0.1:8080"),
            "ws://127.0.0.1:8080/v1/realtime"
        );
    }

    #[test]
    fn backoff_is_bounded_and_jittered() {
        for a in 0..40 {
            let d = backoff(a);
            assert!(d <= BACKOFF_MAX && d >= BACKOFF_BASE / 2, "{a}: {d:?}");
        }
    }

    #[test]
    fn retry_after_is_parsed_and_clamped() {
        assert_eq!(retry_after(Some("30")), Duration::from_secs(30));
        assert_eq!(retry_after(Some(" 7 ")), Duration::from_secs(7));
        assert_eq!(retry_after(Some("0")), Duration::from_secs(1));
        assert_eq!(retry_after(Some("86400")), RATE_LIMIT_MAX);
        assert_eq!(
            retry_after(Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            RATE_LIMIT_DEFAULT
        );
        assert_eq!(retry_after(None), RATE_LIMIT_DEFAULT);
    }

    struct FakeSession {
        signed_in: watch::Sender<bool>,
        invalidated: AtomicU32,
        /// Session generation; a test bumps it to simulate a re-login.
        generation: AtomicU32,
    }

    impl FakeSession {
        fn new(signed_in: watch::Sender<bool>) -> Self {
            Self {
                signed_in,
                invalidated: AtomicU32::new(0),
                generation: AtomicU32::new(0),
            }
        }
    }

    #[async_trait]
    impl SessionSource for FakeSession {
        fn signed_in(&self) -> watch::Receiver<bool> {
            self.signed_in.subscribe()
        }
        async fn access_token(&self) -> Result<(String, u64), AuthError> {
            let generation = self.generation.load(Ordering::SeqCst);
            Ok((
                format!(
                    "tok{}{}",
                    self.invalidated.load(Ordering::SeqCst),
                    if generation > 0 {
                        format!("g{generation}")
                    } else {
                        String::new()
                    }
                ),
                u64::from(generation),
            ))
        }
        async fn invalidate(&self) {
            self.invalidated.fetch_add(1, Ordering::SeqCst);
        }
        async fn revoked(&self, generation: u64) -> bool {
            if u64::from(self.generation.load(Ordering::SeqCst)) != generation {
                return false;
            }
            let _ = self.signed_in.send(false);
            true
        }
    }

    #[derive(Default)]
    struct Handler {
        log: Mutex<Vec<String>>,
    }
    impl RealtimeHandler for Handler {
        fn connected(&self, c: bool) {
            self.log.lock().unwrap().push(format!("connected:{c}"));
        }
        fn session_revoked(&self) {
            self.log.lock().unwrap().push("revoked".into());
        }
        fn message(&self, msg: ServerMessage, out: &mpsc::UnboundedSender<ClientMessage>) {
            if let ServerMessage::MatchUpdate { live } = &msg {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("match:{}", live.round.unwrap_or(0)));
                let _ = out.send(ClientMessage::HighlightAck {
                    highlight_id: csl_contracts::ids::HighlightId::new(),
                    saved: true,
                });
            }
        }
    }

    #[derive(Default)]
    struct Server {
        connections: AtomicU32,
        protocols: Mutex<Vec<String>>,
        acks: AtomicU32,
        pings: AtomicU32,
    }

    async fn ws_route(
        State(s): State<Arc<Server>>,
        headers: HeaderMap,
        ws: WebSocketUpgrade,
    ) -> impl IntoResponse {
        let proto = headers
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        s.protocols.lock().unwrap().push(proto);
        ws.protocols(["csl.v1"])
            .on_upgrade(move |socket| serve_socket(s, socket))
    }

    fn live(round: u32) -> LiveMatch {
        LiveMatch {
            match_id: MatchId::new(),
            format: TeamFormat::FiveVFive,
            region: Region::Eu,
            tournament_name: None,
            teams: vec![],
            round: Some(round),
            started_at: 0,
            own_team_key: None,
            map: None,
        }
    }

    async fn serve_socket(s: Arc<Server>, mut socket: WebSocket) {
        let n = s.connections.fetch_add(1, Ordering::SeqCst) + 1;
        let send = |m: &ServerMessage| AxMsg::Text(serde_json::to_string(m).unwrap().into());
        let _ = socket
            .send(send(&ServerMessage::Hello {
                protocol: csl_contracts::PROTOCOL_VERSION,
                server_time_ms: now_ms() + 500,
            }))
            .await;
        let _ = socket
            .send(send(&ServerMessage::MatchUpdate { live: live(n) }))
            .await;
        while let Some(Ok(AxMsg::Text(t))) = socket.recv().await {
            match serde_json::from_str::<ClientMessage>(t.as_str()).unwrap() {
                ClientMessage::Ping { client_time_ms } => {
                    s.pings.fetch_add(1, Ordering::SeqCst);
                    let _ = socket
                        .send(send(&ServerMessage::Pong {
                            client_time_ms,
                            server_time_ms: now_ms() + 500,
                        }))
                        .await;
                }
                ClientMessage::HighlightAck { .. } => {
                    s.acks.fetch_add(1, Ordering::SeqCst);
                    if n == 1 {
                        // First connection: the token expired.
                        let _ = socket
                            .send(send(&ServerMessage::Goodbye {
                                reason: GoodbyeReason::TokenExpired,
                            }))
                            .await;
                        return;
                    }
                    if n == 2 {
                        let _ = socket
                            .send(send(&ServerMessage::Goodbye {
                                reason: GoodbyeReason::SessionRevoked,
                            }))
                            .await;
                        return;
                    }
                }
                ClientMessage::Unknown => {}
            }
        }
    }

    async fn wait_for(mut f: impl FnMut() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("condition not reached");
    }

    #[tokio::test]
    async fn connects_syncs_time_and_handles_goodbyes() {
        let server = Arc::new(Server::default());
        let app = axum::Router::new()
            .route("/v1/realtime", get(ws_route))
            .with_state(Arc::clone(&server));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (tx, _) = watch::channel(true);
        let session = Arc::new(FakeSession::new(tx));
        let handler = Arc::new(Handler::default());
        let rt = spawn(
            realtime_url(&format!("http://{addr}")),
            Arc::clone(&session) as Arc<dyn SessionSource>,
            Arc::clone(&handler) as Arc<dyn RealtimeHandler>,
        );

        // Connection 1 → TokenExpired → immediate reconnect with a fresh token → connection 2
        // → SessionRevoked → signed out (handler told once), no further connection: the client
        // waits for the next sign-in instead of reconnecting (F-31: the Goodbye is immediate).
        wait_for(|| !*session.signed_in.borrow()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(server.connections.load(Ordering::SeqCst), 2);
        assert_eq!(session.invalidated.load(Ordering::SeqCst), 1);
        assert_eq!(
            *server.protocols.lock().unwrap(),
            vec![
                "csl.v1, bearer.tok0".to_owned(),
                "csl.v1, bearer.tok1".to_owned()
            ]
        );
        assert_eq!(server.acks.load(Ordering::SeqCst), 2);
        let log = handler.log.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![
                "connected:true",
                "match:1",
                "connected:false",
                "connected:true",
                "match:2",
                "revoked",
                "connected:false"
            ]
        );
        // Offset ≈ +500 ms from the Hello seed or a Pong sample.
        let (offset, _) = rt.time_sync().estimate().unwrap();
        assert!((400..=600).contains(&offset), "{offset}");

        // Signing in again reconnects.
        let _ = session.signed_in.send(true);
        wait_for(|| server.connections.load(Ordering::SeqCst) == 3).await;
        rt.shutdown();
    }

    #[tokio::test]
    async fn upgrade_429_waits_for_retry_after() {
        let hits = Arc::new(AtomicU32::new(0));
        let h = Arc::clone(&hits);
        let app = axum::Router::new().route(
            "/v1/realtime",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "2")],
                        "slow down",
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (tx, _) = watch::channel(true);
        let session = Arc::new(FakeSession::new(tx));
        let rt = spawn(
            realtime_url(&format!("http://{addr}")),
            Arc::clone(&session) as Arc<dyn SessionSource>,
            Arc::new(Handler::default()) as Arc<dyn RealtimeHandler>,
        );
        wait_for(|| hits.load(Ordering::SeqCst) == 1).await;
        // The first backoff alone would be 0.5-1 s; Retry-After: 2 holds the client off longer.
        tokio::time::sleep(Duration::from_millis(1700)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        wait_for(|| hits.load(Ordering::SeqCst) == 2).await;
        // A 429 is not an auth failure: the token is kept.
        assert_eq!(session.invalidated.load(Ordering::SeqCst), 0);
        rt.shutdown();
    }

    #[tokio::test]
    async fn server_shutdown_goodbye_reconnects_with_backoff() {
        let times: Arc<Mutex<Vec<tokio::time::Instant>>> = Arc::default();
        let t = Arc::clone(&times);
        let app = axum::Router::new().route(
            "/v1/realtime",
            get(move |ws: WebSocketUpgrade| {
                let t = Arc::clone(&t);
                async move {
                    ws.protocols(["csl.v1"])
                        .on_upgrade(move |mut socket| async move {
                            t.lock().unwrap().push(tokio::time::Instant::now());
                            let send = |m: &ServerMessage| {
                                AxMsg::Text(serde_json::to_string(m).unwrap().into())
                            };
                            let _ = socket
                                .send(send(&ServerMessage::Hello {
                                    protocol: csl_contracts::PROTOCOL_VERSION,
                                    server_time_ms: now_ms(),
                                }))
                                .await;
                            let _ = socket
                                .send(send(&ServerMessage::Goodbye {
                                    reason: GoodbyeReason::ServerShutdown,
                                }))
                                .await;
                            let _ = socket
                                .send(AxMsg::Close(Some(axum::extract::ws::CloseFrame {
                                    code: 1001,
                                    reason: "server shutdown".into(),
                                })))
                                .await;
                        })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (tx, _) = watch::channel(true);
        let session = Arc::new(FakeSession::new(tx));
        let rt = spawn(
            realtime_url(&format!("http://{addr}")),
            Arc::clone(&session) as Arc<dyn SessionSource>,
            Arc::new(Handler::default()) as Arc<dyn RealtimeHandler>,
        );
        wait_for(|| times.lock().unwrap().len() >= 2).await;
        rt.shutdown();
        let times = times.lock().unwrap().clone();
        // First backoff: 0.5-1 s (jittered), unlike the immediate reconnect of token_expired.
        let gap = times[1] - times[0];
        assert!(gap >= Duration::from_millis(450), "{gap:?}");
        // The token stays valid: a shutdown is not an auth problem.
        assert_eq!(session.invalidated.load(Ordering::SeqCst), 0);
    }

    /// F-59: after a re-login the old session is revoked on the server, which closes its
    /// socket with `Goodbye { session_revoked }`. That must not sign out the new session: the
    /// client reconnects at once with the new token.
    #[tokio::test]
    async fn revocation_of_a_replaced_session_reconnects_with_the_new_one() {
        let protocols: Arc<Mutex<Vec<String>>> = Arc::default();
        let p = Arc::clone(&protocols);
        let app = axum::Router::new().route(
            "/v1/realtime",
            get(move |headers: HeaderMap, ws: WebSocketUpgrade| {
                let p = Arc::clone(&p);
                async move {
                    let proto = headers
                        .get("sec-websocket-protocol")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    let n = {
                        let mut p = p.lock().unwrap();
                        p.push(proto);
                        p.len()
                    };
                    ws.protocols(["csl.v1"])
                        .on_upgrade(move |mut socket| async move {
                            let send = |m: &ServerMessage| {
                                AxMsg::Text(serde_json::to_string(m).unwrap().into())
                            };
                            let _ = socket
                                .send(send(&ServerMessage::Hello {
                                    protocol: csl_contracts::PROTOCOL_VERSION,
                                    server_time_ms: now_ms(),
                                }))
                                .await;
                            if n == 1 {
                                // The test re-logs in meanwhile; then the old family is revoked.
                                tokio::time::sleep(Duration::from_millis(400)).await;
                                let _ = socket
                                    .send(send(&ServerMessage::Goodbye {
                                        reason: GoodbyeReason::SessionRevoked,
                                    }))
                                    .await;
                                return;
                            }
                            while let Some(Ok(_)) = socket.recv().await {}
                        })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let (tx, _) = watch::channel(true);
        let session = Arc::new(FakeSession::new(tx));
        let handler = Arc::new(Handler::default());
        let rt = spawn(
            realtime_url(&format!("http://{addr}")),
            Arc::clone(&session) as Arc<dyn SessionSource>,
            Arc::clone(&handler) as Arc<dyn RealtimeHandler>,
        );
        wait_for(|| protocols.lock().unwrap().len() == 1).await;
        // Re-login: a new session generation.
        session.generation.store(1, Ordering::SeqCst);
        wait_for(|| protocols.lock().unwrap().len() == 2).await;
        assert_eq!(
            *protocols.lock().unwrap(),
            vec![
                "csl.v1, bearer.tok0".to_owned(),
                "csl.v1, bearer.tok0g1".to_owned()
            ]
        );
        assert!(
            *session.signed_in.borrow(),
            "the new session stays signed in"
        );
        assert!(!handler.log.lock().unwrap().contains(&"revoked".to_owned()));
        assert_eq!(session.invalidated.load(Ordering::SeqCst), 0);

        // A revocation of the current session still signs out.
        assert!(SessionSource::revoked(session.as_ref(), 1).await);
        assert!(!*session.signed_in.borrow());
        rt.shutdown();
    }
}
