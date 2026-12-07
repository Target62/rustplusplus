//! Backend account client: device-code sign-in (ADR-0010), token refresh (single flight),
//! `GET /v1/me`, sign-out, account export/deletion, and the thumbnail endpoints.
//!
//! The refresh token lives in the OS credential store ([`crate::token_store`]); the access
//! token only in memory. Every authenticated call goes through [`Auth::access_token`], which
//! holds one async lock while refreshing so concurrent callers (uploader, realtime, commands)
//! trigger a single `POST /v1/auth/refresh` and all receive the rotated token.
//!
//! Every pair the server issues replaces the in-memory pair unconditionally (D17-09, T2.49).
//! Refresh tokens are single use: once `POST /v1/auth/refresh` has answered, the token that was
//! sent is spent, and presenting it again is reuse, which revokes the whole session family. So
//! a failed credential-store write never keeps the old refresh token: the new pair is used, the
//! failure is logged (never with token values) and reported through
//! [`Auth::subscribe_unsaved`] (the core shows a warning toast), the spent token is removed
//! from the store, and the write is retried on a later token request ([`PERSIST_RETRY`]).
//!
//! Transient refresh failures (transport error, 408, 425, 429, 5xx) do not sign out and are
//! **not** retried automatically with the same token: a 408 (the server's request timeout) or
//! a lost response can follow a rotation that committed, and under today's server rules a
//! second refresh with the same token is then reuse. The error is shared by every caller
//! waiting on the single flight, no new refresh is sent for [`REFRESH_BACKOFF`], and a still
//! valid access token keeps being handed out meanwhile; whether to refresh again is decided by
//! the next token request after that. ADR-0017's retry window will make a same-token retry
//! safe; until it ships this is the least harmful choice.
//!
//! A device sign-in while a session exists (the SEC-204 re-login after `reauth_required`)
//! replaces it: the new pair is stored first, then [`Auth::revoke_replaced`] revokes the old
//! refresh family on the server (`POST /v1/auth/logout` with the old access token). Each sign-in
//! starts a new session generation, so a `Goodbye { session_revoked }` for the replaced session
//! does not sign the new one out ([`Auth::session_revoked`]).

use crate::contracts_ext::{AuthEvent, CommandError, ErrorCode};
use crate::token_store::TokenStore;
use crate::util::now_ms;
use csl_contracts::api::{
    ApiError, DeviceAuthStart, DeviceTokenRequest, DeviceTokenResponse, DownloadUrl, Me,
    RefreshRequest, THUMBNAIL_CONTENT_TYPE, ThumbnailUploadRequest, TokenPair,
};
use csl_contracts::ids::ClipId;
use csl_contracts::time::UnixMillis;
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, watch};

/// Refresh when the access token has less than this left.
const REFRESH_MARGIN_MS: i64 = 60_000;

/// After a failed credential-store write, the next attempt is made on a token request at
/// least this much later.
pub const PERSIST_RETRY: Duration = Duration::from_secs(30);

/// After a transient refresh failure, no new `POST /v1/auth/refresh` for this long (every
/// caller gets the same error, or the still valid access token).
pub const REFRESH_BACKOFF: Duration = Duration::from_secs(5);

/// HTTP statuses of a refresh that may succeed later (the uploader's retry set).
fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500..=599)
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AuthError {
    #[error("not signed in")]
    NotSignedIn,
    /// The session is no longer valid (refresh rejected): signed out.
    #[error("your session expired; sign in again")]
    SessionExpired,
    #[error("could not reach CSL Capture cloud: {0}")]
    Transport(String),
    #[error("CSL Capture cloud answered {status}{}", .error.as_ref().map(|e| format!(": {}", e.message)).unwrap_or_default())]
    Api {
        status: u16,
        error: Option<ApiError>,
    },
    #[error("unexpected answer from CSL Capture cloud: {0}")]
    Decode(String),
}

impl AuthError {
    /// A failure that may go away on its own (network, 408, 425, 429, 5xx): not a sign-out.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Api { status, .. } => transient_status(*status),
            _ => false,
        }
    }
}

impl From<AuthError> for CommandError {
    fn from(e: AuthError) -> Self {
        match e {
            AuthError::NotSignedIn | AuthError::SessionExpired => {
                let mut c = CommandError::not_signed_in();
                if matches!(e, AuthError::SessionExpired) {
                    c.message = "Your session expired. Sign in with Steam again.".into();
                }
                c
            }
            // Sensitive actions may ask for a fresh sign-in (T2.2b; generic 403 for now).
            AuthError::Api {
                status: 403,
                ref error,
            } if error.as_ref().is_some_and(|e| e.code == "reauth_required") => {
                // SEC-204: the UI offers a fresh Steam login, then retries.
                CommandError::new(
                    ErrorCode::ReauthRequired,
                    "For your security, log in with Steam again to confirm it is you.",
                )
            }
            AuthError::Api { status: 429, .. } => CommandError::network(
                "CSL Capture cloud is busy (too many requests). Try again in a minute.",
            ),
            other => CommandError::network(other.to_string()),
        }
    }
}

#[derive(Default)]
struct Session {
    access: Option<(String, UnixMillis)>,
    refresh: Option<String>,
    /// `refresh` is not in the credential store (its write failed); retried later.
    unsaved: bool,
    /// Last credential-store write attempt.
    saved_at: Option<Instant>,
    /// After a transient refresh failure: no new refresh before this; callers get the error.
    backoff: Option<(Instant, AuthError)>,
}

pub struct Auth {
    http: reqwest::Client,
    base: String,
    store: Box<dyn TokenStore>,
    session: Mutex<Session>,
    signed_in: watch::Sender<bool>,
    /// `true` while the current refresh token could not be saved to the credential store.
    unsaved: watch::Sender<bool>,
    /// Running device-code poll (cancelled by a new `sign_in` or `sign_out`).
    poll: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// SEC-211: client for presigned storage URLs; never follows redirects.
    storage: tokio::sync::OnceCell<reqwest::Client>,
    /// Session generation: bumped (under the session lock) by every completed sign-in.
    generation: AtomicU64,
    /// Tokens of the session the last sign-in replaced, until [`Auth::revoke_replaced`].
    replaced: std::sync::Mutex<Option<Session>>,
}

pub fn http_client() -> Result<reqwest::Client, CommandError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("csl-capture-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CommandError::internal(format!("HTTP client: {e}")))
}

/// SEC-211: presigned storage `PUT`s go only to the checked URL, never to a redirect target.
fn storage_client() -> Result<reqwest::Client, AuthError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("csl-capture-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| AuthError::Transport(format!("HTTP client: {e}")))
}

impl Auth {
    /// `base` is the API origin without `/v1`. Restores a stored session.
    pub fn new(http: reqwest::Client, base: &str, store: Box<dyn TokenStore>) -> Arc<Self> {
        let refresh = store.load().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the stored session");
            None
        });
        let (signed_in, _) = watch::channel(refresh.is_some());
        let (unsaved, _) = watch::channel(false);
        Arc::new(Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            store,
            session: Mutex::new(Session {
                refresh,
                ..Session::default()
            }),
            signed_in,
            unsaved,
            poll: std::sync::Mutex::new(None),
            storage: tokio::sync::OnceCell::new(),
            generation: AtomicU64::new(0),
            replaced: std::sync::Mutex::new(None),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// The current session generation (bumped by every completed sign-in).
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn is_signed_in(&self) -> bool {
        *self.signed_in.borrow()
    }

    /// Changes of the signed-in state (sign-in completed, sign-out, session expired).
    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.signed_in.subscribe()
    }

    /// Changes of "the sign-in could not be saved to the credential store" (`true`: the
    /// session works but may not survive a restart). The core shows a warning on `true`.
    pub fn subscribe_unsaved(&self) -> watch::Receiver<bool> {
        self.unsaved.subscribe()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Adopt a pair the server has just issued. The refresh token that was sent is spent, so
    /// the new pair replaces the in-memory one unconditionally, whatever the credential store
    /// does (D17-09): keeping the old refresh token would make the next refresh a reuse.
    fn set_tokens(&self, s: &mut Session, t: TokenPair) {
        s.refresh = Some(t.refresh_token);
        s.access = Some((t.access_token, t.access_expires_at));
        s.backoff = None;
        self.persist(s);
    }

    /// Write the in-memory refresh token to the credential store. On failure the session goes
    /// on in memory: the failure is logged (store error only, never a token), the stored token
    /// (spent by now) is removed so a restart cannot present it, and `unsaved` is set.
    fn persist(&self, s: &mut Session) {
        let Some(refresh) = s.refresh.as_deref() else {
            return;
        };
        s.saved_at = Some(Instant::now());
        match self.store.save(refresh) {
            Ok(()) => {
                if s.unsaved {
                    tracing::info!(
                        "sign-in saved to the credential store after an earlier failure"
                    );
                }
                s.unsaved = false;
                self.unsaved
                    .send_if_modified(|v| std::mem::replace(v, false));
            }
            Err(e) => {
                if s.unsaved {
                    tracing::debug!(error = %e, "credential store still failing; retrying later");
                } else {
                    tracing::warn!(
                        error = %e,
                        "could not save the sign-in to the credential store; \
                         keeping it in memory and retrying later"
                    );
                }
                if let Err(e) = self.store.clear() {
                    tracing::debug!(error = %e, "could not remove the outdated stored sign-in");
                }
                s.unsaved = true;
                self.unsaved
                    .send_if_modified(|v| !std::mem::replace(v, true));
            }
        }
    }

    /// Retry a failed credential-store write, at most every [`PERSIST_RETRY`].
    fn retry_persist(&self, s: &mut Session) {
        if s.unsaved && s.saved_at.is_none_or(|t| t.elapsed() >= PERSIST_RETRY) {
            self.persist(s);
        }
    }

    async fn drop_session(&self, s: &mut Session) {
        *s = Session::default();
        if let Err(e) = self.store.clear() {
            tracing::warn!(error = %e, "could not clear the stored session");
        }
        self.unsaved
            .send_if_modified(|v| std::mem::replace(v, false));
        self.signed_in.send_replace(false);
    }

    /// A valid access token, refreshing (once, for all concurrent callers) when needed.
    pub async fn access_token(&self) -> Result<String, AuthError> {
        let mut s = self.session.lock().await;
        self.access_token_locked(&mut s).await
    }

    /// [`Self::access_token`] and the generation of the session it belongs to, read together
    /// (realtime: a revocation is matched against the session the socket was opened with).
    pub async fn session_token(&self) -> Result<(String, u64), AuthError> {
        let mut s = self.session.lock().await;
        let token = self.access_token_locked(&mut s).await?;
        Ok((token, self.generation.load(Ordering::SeqCst)))
    }

    /// Single flight: the caller holds the session lock for the whole refresh, so concurrent
    /// callers wait and then see its outcome (the new pair, or the shared backoff error).
    async fn access_token_locked(&self, s: &mut Session) -> Result<String, AuthError> {
        self.retry_persist(s);
        if let Some((tok, exp)) = &s.access
            && exp - now_ms() > REFRESH_MARGIN_MS
        {
            return Ok(tok.clone());
        }
        let Some(refresh) = s.refresh.clone() else {
            return Err(AuthError::NotSignedIn);
        };
        if let Some((until, failure)) = &s.backoff
            && Instant::now() < *until
        {
            let failure = failure.clone();
            return still_valid_access(s).ok_or(failure);
        }
        let failure = match self.refresh_once(s, refresh).await {
            Err(e) if e.is_transient() => e,
            done => return done,
        };
        // No automatic retry with the same token (module docs: a 408 or a lost response may
        // follow a committed rotation). The next token request after the backoff decides;
        // until then a still valid access token is used.
        tracing::warn!(error = %failure, "session refresh failed; trying again later");
        s.backoff = Some((Instant::now() + REFRESH_BACKOFF, failure.clone()));
        still_valid_access(s).ok_or(failure)
    }

    /// One `POST /v1/auth/refresh` with `refresh`.
    async fn refresh_once(&self, s: &mut Session, refresh: String) -> Result<String, AuthError> {
        let resp = self
            .http
            .post(self.url("/v1/auth/refresh"))
            .json(&RefreshRequest {
                refresh_token: refresh,
            })
            .send()
            .await
            .map_err(transport)?;
        match resp.status() {
            StatusCode::UNAUTHORIZED => {
                tracing::info!("refresh token rejected; signing out");
                self.drop_session(s).await;
                Err(AuthError::SessionExpired)
            }
            st if st.is_success() => {
                let pair: TokenPair = resp
                    .json()
                    .await
                    .map_err(|e| AuthError::Decode(e.to_string()))?;
                let tok = pair.access_token.clone();
                self.set_tokens(s, pair);
                Ok(tok)
            }
            st => Err(api_error(st, resp).await),
        }
    }

    /// Forget the cached access token (after a 401 or `Goodbye{token_expired}`).
    pub async fn invalidate_access(&self) {
        self.session.lock().await.access = None;
    }

    /// Forget the cached access token only if it is still `rejected`: a caller whose request
    /// was refused does not discard a token another caller has refreshed meanwhile (one
    /// refresh for concurrent 401s).
    async fn invalidate_access_if(&self, rejected: &str) {
        let mut s = self.session.lock().await;
        if s.access.as_ref().is_some_and(|(t, _)| t == rejected) {
            s.access = None;
        }
    }

    /// Authenticated request; on 401 refresh once and retry.
    async fn authed(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<reqwest::Response, AuthError> {
        for attempt in 0..2 {
            let token = self.access_token().await?;
            let mut req = self
                .http
                .request(method.clone(), self.url(path))
                .bearer_auth(&token);
            if let Some(b) = &body {
                req = req.json(b);
            }
            let resp = req.send().await.map_err(transport)?;
            if resp.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                self.invalidate_access_if(&token).await;
                continue;
            }
            if resp.status() == StatusCode::UNAUTHORIZED {
                return Err(AuthError::SessionExpired);
            }
            if !resp.status().is_success() {
                let st = resp.status();
                return Err(api_error(st, resp).await);
            }
            return Ok(resp);
        }
        Err(AuthError::SessionExpired)
    }

    async fn authed_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> Result<T, AuthError> {
        let body = body
            .map(|b| serde_json::to_value(b).map_err(|e| AuthError::Decode(e.to_string())))
            .transpose()?;
        self.authed(method, path, body)
            .await?
            .json()
            .await
            .map_err(|e| AuthError::Decode(e.to_string()))
    }

    // ------------------------------------------------------------------ device flow

    /// `POST /v1/auth/device`: start a sign-in. Poll with [`Auth::poll_device`].
    pub async fn start_device(&self) -> Result<DeviceAuthStart, AuthError> {
        let resp = self
            .http
            .post(self.url("/v1/auth/device"))
            .send()
            .await
            .map_err(transport)?;
        if !resp.status().is_success() {
            let st = resp.status();
            return Err(api_error(st, resp).await);
        }
        let start: DeviceAuthStart = resp
            .json()
            .await
            .map_err(|e| AuthError::Decode(e.to_string()))?;
        // SEC-211: the link is opened in the browser (and shown in the UI).
        crate::url_policy::check_verification_url(&self.base, &start.verification_url)
            .map_err(AuthError::Decode)?;
        Ok(start)
    }

    /// Poll `POST /v1/auth/device/token` until approved, denied or expired, honouring the
    /// server interval and `slow_down` (RFC 8628 §3.5). Stores the tokens on success.
    pub async fn poll_device(&self, start: &DeviceAuthStart) -> AuthEvent {
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(u64::from(start.expires_in_s));
        let mut interval = Duration::from_secs(u64::from(start.poll_interval_s.max(1)));
        loop {
            tokio::time::sleep(interval).await;
            if tokio::time::Instant::now() >= deadline {
                return AuthEvent::Expired;
            }
            let resp = match self
                .http
                .post(self.url("/v1/auth/device/token"))
                .json(&DeviceTokenRequest {
                    device_code: start.device_code.clone(),
                })
                .send()
                .await
            {
                Ok(r) => r,
                // A network blip: keep polling until the code expires.
                Err(e) => {
                    tracing::warn!(error = %e.without_url(), "device token poll failed");
                    continue;
                }
            };
            let status = resp.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                // Legacy slow-down (HTTP 429) or per-IP limit: back off.
                let retry = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(interval.as_secs() + 5);
                interval = Duration::from_secs(retry.clamp(1, 60));
                continue;
            }
            if status.is_server_error() {
                continue;
            }
            if !status.is_success() {
                let e = api_error(status, resp).await;
                return AuthEvent::Failed {
                    message: e.to_string(),
                };
            }
            match resp.json::<DeviceTokenResponse>().await {
                Ok(DeviceTokenResponse::Pending) => {}
                Ok(DeviceTokenResponse::SlowDown { interval_s }) => {
                    interval = Duration::from_secs(u64::from(interval_s.clamp(1, 120)));
                }
                Ok(DeviceTokenResponse::Expired) => return AuthEvent::Expired,
                Ok(DeviceTokenResponse::Denied) => return AuthEvent::Denied,
                Ok(DeviceTokenResponse::Complete { tokens }) => {
                    let mut s = self.session.lock().await;
                    let previous = Session {
                        access: s.access.clone(),
                        refresh: s.refresh.clone(),
                        ..Session::default()
                    };
                    // The device code is spent: the pair is used even if the credential
                    // store fails (a warning follows through `subscribe_unsaved`).
                    self.set_tokens(&mut s, tokens);
                    self.generation.fetch_add(1, Ordering::SeqCst);
                    drop(s);
                    if previous.refresh.is_some() {
                        // Revoked on the server by `revoke_replaced`, once the completion
                        // has been reported.
                        *self.replaced.lock().unwrap_or_else(|p| p.into_inner()) = Some(previous);
                    }
                    self.signed_in.send_replace(true);
                    return AuthEvent::Complete;
                }
                Err(e) => {
                    return AuthEvent::Failed {
                        message: format!("unexpected sign-in answer: {e}"),
                    };
                }
            }
        }
    }

    /// Keep the handle of the running poll so a new sign-in or sign-out cancels it.
    pub fn set_poll_task(&self, task: tokio::task::JoinHandle<()>) {
        let mut g = self.poll.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(old) = g.replace(task) {
            old.abort();
        }
    }

    pub fn cancel_poll(&self) {
        if let Some(t) = self.poll.lock().unwrap_or_else(|p| p.into_inner()).take() {
            t.abort();
        }
    }

    // ------------------------------------------------------------------ account

    pub async fn me(&self) -> Result<Me, AuthError> {
        self.authed_json(Method::GET, "/v1/me", None::<&()>).await
    }

    /// `POST /v1/auth/logout` (best effort) and forget the session locally.
    pub async fn sign_out(&self) {
        self.cancel_poll();
        self.revoke_replaced().await;
        if self.is_signed_in() {
            match self.authed(Method::POST, "/v1/auth/logout", None).await {
                Ok(_) | Err(AuthError::NotSignedIn | AuthError::SessionExpired) => {}
                Err(e) => tracing::warn!(error = %e, "logout request failed; signing out locally"),
            }
        }
        let mut s = self.session.lock().await;
        self.drop_session(&mut s).await;
    }

    /// The server revoked the session of `generation` (`Goodbye { session_revoked }`, F-31):
    /// forget it here and return `true`. Unlike [`Self::sign_out`] no logout request is sent:
    /// the refresh family is already revoked server-side (logout elsewhere, refresh-token
    /// reuse, role change, account deletion), so using its tokens again could only fail.
    ///
    /// If a sign-in has replaced that session since (the revoked family is the replaced one,
    /// e.g. by [`Self::revoke_replaced`]), the current session is kept and this returns `false`.
    pub async fn session_revoked(&self, generation: u64) -> bool {
        let mut s = self.session.lock().await;
        if self.generation.load(Ordering::SeqCst) != generation {
            tracing::info!("a replaced session was revoked; the current session stays");
            return false;
        }
        if s.refresh.is_some() || self.is_signed_in() {
            tracing::info!("session revoked by the server; signed out");
        }
        self.drop_session(&mut s).await;
        true
    }

    /// Revoke on the server the session the last sign-in replaced (SEC-204 re-login), so its
    /// refresh family does not stay usable until it expires. Best effort: a failure is logged
    /// and the old family then expires on its own. Never touches the current session.
    ///
    /// `POST /v1/auth/logout` revokes the family of the bearer token, so it is called with the
    /// old access token. When that is missing or about to expire, the old refresh token is
    /// exchanged first; the rotated pair belongs to the old family and is discarded.
    pub async fn revoke_replaced(&self) {
        let old = self
            .replaced
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(old) = old else { return };
        match self.revoke_session(old).await {
            Ok(true) => tracing::info!("previous session revoked after a new sign-in"),
            Ok(false) => tracing::info!("previous session had already ended on the server"),
            Err(e) => tracing::warn!(
                error = %e,
                "could not revoke the previous session; it expires on its own"
            ),
        }
    }

    /// `Ok(false)`: the server no longer accepts the session (revoked or expired).
    async fn revoke_session(&self, old: Session) -> Result<bool, AuthError> {
        let access = match old.access {
            Some((token, exp)) if exp - now_ms() > REFRESH_MARGIN_MS => token,
            _ => {
                let Some(refresh) = old.refresh else {
                    return Ok(false);
                };
                let resp = self
                    .http
                    .post(self.url("/v1/auth/refresh"))
                    .json(&RefreshRequest {
                        refresh_token: refresh,
                    })
                    .send()
                    .await
                    .map_err(transport)?;
                match resp.status() {
                    StatusCode::UNAUTHORIZED => return Ok(false),
                    st if st.is_success() => {
                        resp.json::<TokenPair>()
                            .await
                            .map_err(|e| AuthError::Decode(e.to_string()))?
                            .access_token
                    }
                    st => return Err(api_error(st, resp).await),
                }
            }
        };
        let resp = self
            .http
            .post(self.url("/v1/auth/logout"))
            .bearer_auth(access)
            .send()
            .await
            .map_err(transport)?;
        match resp.status() {
            st if st.is_success() => Ok(true),
            StatusCode::UNAUTHORIZED => Ok(false),
            st => Err(api_error(st, resp).await),
        }
    }

    /// `GET /v1/me/export`: the account's data as JSON bytes.
    pub async fn export(&self) -> Result<Vec<u8>, AuthError> {
        let resp = self.authed(Method::GET, "/v1/me/export", None).await?;
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| AuthError::Transport(e.without_url().to_string()))
    }

    /// `DELETE /v1/me`, then forget the session.
    pub async fn delete_account(&self) -> Result<(), AuthError> {
        self.authed(Method::DELETE, "/v1/me", None).await?;
        let mut s = self.session.lock().await;
        self.drop_session(&mut s).await;
        Ok(())
    }

    // ------------------------------------------------------------------ thumbnails

    /// `POST /v1/clips/{id}/thumbnail` → presigned PUT, PUT the JPEG, then
    /// `POST /v1/clips/{id}/thumbnail/complete`.
    pub async fn upload_thumbnail(&self, clip: ClipId, jpeg: Vec<u8>) -> Result<(), AuthError> {
        let request = ThumbnailUploadRequest {
            content_type: THUMBNAIL_CONTENT_TYPE.to_owned(),
            size_bytes: jpeg.len() as u64,
        };
        let target: DownloadUrl = self
            .authed_json(
                Method::POST,
                &format!("/v1/clips/{clip}/thumbnail"),
                Some(&request),
            )
            .await?;
        // SEC-211: https on an allowed storage host, no redirects. The presigned URL carries
        // its own authorization: no bearer token to R2.
        let url = crate::url_policy::check_upload_url(&self.base, &target.url)
            .map_err(AuthError::Decode)?;
        let storage = self
            .storage
            .get_or_try_init(|| async { storage_client() })
            .await?;
        let resp = storage
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, THUMBNAIL_CONTENT_TYPE)
            .body(jpeg)
            .send()
            .await
            .map_err(transport)?;
        if !resp.status().is_success() {
            return Err(AuthError::Api {
                status: resp.status().as_u16(),
                error: None,
            });
        }
        self.authed(
            Method::POST,
            &format!("/v1/clips/{clip}/thumbnail/complete"),
            None,
        )
        .await?;
        Ok(())
    }
}

/// The access token if it has not expired yet (it may be inside the refresh margin).
fn still_valid_access(s: &Session) -> Option<String> {
    s.access
        .as_ref()
        .filter(|(_, exp)| *exp > now_ms())
        .map(|(t, _)| t.clone())
}

fn transport(e: reqwest::Error) -> AuthError {
    AuthError::Transport(e.without_url().to_string())
}

async fn api_error(status: StatusCode, resp: reqwest::Response) -> AuthError {
    let error = resp.json::<ApiError>().await.ok();
    AuthError::Api {
        status: status.as_u16(),
        error,
    }
}

/// A token failure as the upload queue sees it: a transient refresh failure stays retryable
/// (never "sign in again"), a rejected session is `Unauthorized`.
fn uploader_error(e: AuthError) -> csl_uploader::BackendError {
    use csl_uploader::BackendError;
    match e {
        AuthError::Transport(m) => BackendError::Transport(m),
        AuthError::Api { status, error } if transient_status(status) => {
            BackendError::api(status, error)
        }
        AuthError::SessionExpired => BackendError::Unauthorized,
        other => BackendError::Auth(other.to_string()),
    }
}

/// The session generation whose account the upload queue has confirmed (SEC-302). `None`:
/// no account is confirmed, so the queue gets no token at all.
pub type ConfirmedSession = Arc<std::sync::Mutex<Option<u64>>>;

/// [`csl_uploader::TokenProvider`] over the shared session.
///
/// SEC-302: a token is handed out only for the session generation the upload service has
/// matched to an account ([`ConfirmedSession`]). Between a sign-in and that confirmation (or
/// after a sign-out) every upload request fails as an authentication error instead of running
/// with a token of an account the queued item may not belong to.
pub struct UploaderTokens {
    pub auth: Arc<Auth>,
    pub confirmed: ConfirmedSession,
}

#[async_trait::async_trait]
impl csl_uploader::TokenProvider for UploaderTokens {
    async fn access_token(&self) -> Result<String, csl_uploader::BackendError> {
        let (token, generation) = self.auth.session_token().await.map_err(uploader_error)?;
        let confirmed = *self.confirmed.lock().unwrap_or_else(|p| p.into_inner());
        if confirmed != Some(generation) {
            return Err(csl_uploader::BackendError::Auth(
                "the signed-in account is not confirmed for uploads yet".into(),
            ));
        }
        Ok(token)
    }
    async fn invalidate(&self) {
        self.auth.invalidate_access().await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::token_store::MemoryStore;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::{delete, get, post};
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    pub struct FakeApi {
        pub polls: AtomicU32,
        pub refreshes: AtomicU32,
        pub deleted: AtomicU32,
        pub reject_refresh: std::sync::atomic::AtomicBool,
        pub base: std::sync::OnceLock<String>,
        /// `(content_type, size_bytes)` of thumbnail requests, then the PUT's bytes.
        pub thumb_request: Mutex<Option<ThumbnailUploadRequest>>,
        pub thumb_put: Mutex<Option<(String, Vec<u8>)>>,
        pub thumb_completed: AtomicU32,
        pub logouts: AtomicU32,
        /// Bearer token of each logout, and the refresh token of each refresh (F-59 tests).
        pub logout_bearers: std::sync::Mutex<Vec<String>>,
        pub refresh_tokens: std::sync::Mutex<Vec<String>>,
        /// SEC-211 test: presign a storage URL that redirects to `/r2/thumb.jpg`.
        pub thumb_redirect: std::sync::atomic::AtomicBool,
        /// D17-09 tests: like the server, a refresh token presented twice is reuse (401).
        pub detect_reuse: std::sync::atomic::AtomicBool,
        pub used_refresh: std::sync::Mutex<std::collections::HashSet<String>>,
        pub reuse_detected: AtomicU32,
        /// Answer refreshes with this status (0: normal). With `commit_then_fail` the rotation
        /// commits first (the token is spent), as when the server times out after the commit.
        pub refresh_status: std::sync::atomic::AtomicU16,
        pub commit_then_fail: std::sync::atomic::AtomicBool,
        /// Bearer token of each `GET /v1/me`.
        pub me_bearers: std::sync::Mutex<Vec<String>>,
    }

    fn pair(n: u32, ttl_ms: i64) -> TokenPair {
        TokenPair {
            access_token: format!("access-{n}"),
            access_expires_at: now_ms() + ttl_ms,
            refresh_token: format!("refresh-{n}"),
        }
    }

    pub async fn serve(api: Arc<FakeApi>) -> String {
        let app = Router::new()
            .route(
                "/v1/auth/device",
                post(|State(api): State<Arc<FakeApi>>| async move {
                    Json(DeviceAuthStart {
                        device_code: "dev-code".into(),
                        user_code: "ABCD-EFGH".into(),
                        verification_url: format!(
                            "{}/auth/steam/start?user_code=ABCD-EFGH",
                            api.base.get().unwrap()
                        ),
                        expires_in_s: 30,
                        poll_interval_s: 1,
                    })
                }),
            )
            .route(
                "/v1/auth/device/token",
                post(|State(api): State<Arc<FakeApi>>| async move {
                    let n = api.polls.fetch_add(1, Ordering::SeqCst);
                    Json(match n {
                        0 => DeviceTokenResponse::SlowDown { interval_s: 1 },
                        1 => DeviceTokenResponse::Pending,
                        _ => DeviceTokenResponse::Complete {
                            tokens: pair(0, 1_000), // already "about to expire"
                        },
                    })
                }),
            )
            .route(
                "/v1/auth/refresh",
                post(
                    |State(api): State<Arc<FakeApi>>, Json(r): Json<RefreshRequest>| async move {
                        let token = r.refresh_token;
                        api.refresh_tokens.lock().unwrap().push(token.clone());
                        // Slow enough that concurrent callers overlap.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        if api.reject_refresh.load(Ordering::SeqCst) {
                            return Err(StatusCode::UNAUTHORIZED);
                        }
                        let status = match api.refresh_status.load(Ordering::SeqCst) {
                            0 => None,
                            s => Some(StatusCode::from_u16(s).unwrap()),
                        };
                        let commit = api.commit_then_fail.load(Ordering::SeqCst);
                        if let Some(st) = status.filter(|_| !commit) {
                            return Err(st);
                        }
                        if api.detect_reuse.load(Ordering::SeqCst)
                            && !api.used_refresh.lock().unwrap().insert(token)
                        {
                            api.reuse_detected.fetch_add(1, Ordering::SeqCst);
                            return Err(StatusCode::UNAUTHORIZED);
                        }
                        let n = api.refreshes.fetch_add(1, Ordering::SeqCst) + 1;
                        if let Some(st) = status {
                            return Err(st); // committed, but the answer is lost
                        }
                        Ok(Json(pair(n, 900_000)))
                    },
                ),
            )
            .route(
                "/v1/me",
                get(|State(api): State<Arc<FakeApi>>, headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    api.me_bearers.lock().unwrap().push(auth.clone());
                    if !auth.starts_with("Bearer access-") {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    Ok(Json(serde_json::json!({
                        "user_id": "0192f0c0-0000-7000-8000-000000000001",
                        "steam_id": "76561198000000002",
                        "display_name": "Tester",
                        "avatar_url": null,
                        "roles": ["player"],
                        "csl_account": null
                    })))
                })
                .delete(|State(api): State<Arc<FakeApi>>| async move {
                    api.deleted.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/v1/me/export",
                get(|| async { Json(serde_json::json!({"clips": []})) }),
            )
            .route(
                "/v1/clips/{id}/thumbnail",
                post(
                    |State(api): State<Arc<FakeApi>>,
                     Json(req): Json<ThumbnailUploadRequest>| async move {
                        *api.thumb_request.lock().await = Some(req);
                        let object = if api.thumb_redirect.load(Ordering::SeqCst) {
                            "redirect.jpg"
                        } else {
                            "thumb.jpg"
                        };
                        Json(DownloadUrl {
                            url: format!("{}/r2/{object}?sig=x", api.base.get().unwrap()),
                            expires_at: now_ms() + 600_000,
                        })
                    },
                ),
            )
            .route(
                "/r2/thumb.jpg",
                axum::routing::put(
                    |State(api): State<Arc<FakeApi>>,
                     headers: HeaderMap,
                     body: axum::body::Bytes| async move {
                        // Presigned: no bearer token may be sent to storage.
                        assert!(headers.get("authorization").is_none());
                        let ct = headers
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        *api.thumb_put.lock().await = Some((ct, body.to_vec()));
                        StatusCode::OK
                    },
                ),
            )
            .route(
                "/r2/redirect.jpg",
                axum::routing::put(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [("location", "/r2/thumb.jpg?sig=x")],
                    )
                }),
            )
            .route(
                "/v1/clips/{id}/thumbnail/complete",
                post(|State(api): State<Arc<FakeApi>>| async move {
                    api.thumb_completed.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/v1/auth/logout",
                post(
                    |State(api): State<Arc<FakeApi>>, headers: HeaderMap| async move {
                        api.logouts.fetch_add(1, Ordering::SeqCst);
                        let bearer = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.strip_prefix("Bearer "))
                            .unwrap_or_default()
                            .to_owned();
                        api.logout_bearers.lock().unwrap().push(bearer);
                        StatusCode::NO_CONTENT
                    },
                ),
            )
            .route("/unused", delete(|| async { StatusCode::NO_CONTENT }))
            .with_state(api.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _ = api.base.set(format!("http://{addr}"));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn device_flow_then_single_flight_refresh_then_account_calls() {
        let api = Arc::new(FakeApi::default());
        let base = serve(api.clone()).await;
        let auth = Auth::new(
            http_client().unwrap(),
            &base,
            Box::new(MemoryStore::default()),
        );
        assert!(!auth.is_signed_in());
        assert_eq!(auth.access_token().await, Err(AuthError::NotSignedIn));

        let start = auth.start_device().await.unwrap();
        assert_eq!(start.user_code, "ABCD-EFGH");
        assert_eq!(auth.poll_device(&start).await, AuthEvent::Complete);
        assert!(auth.is_signed_in());
        assert_eq!(api.polls.load(Ordering::SeqCst), 3);

        // The access token from the device flow is about to expire: 8 concurrent callers
        // cause exactly one refresh and all get the rotated token.
        let calls = (0..8).map(|_| {
            let a = auth.clone();
            tokio::spawn(async move { a.access_token().await })
        });
        for c in calls {
            assert_eq!(c.await.unwrap().unwrap(), "access-1");
        }
        assert_eq!(api.refreshes.load(Ordering::SeqCst), 1);

        assert_eq!(auth.me().await.unwrap().display_name, "Tester");

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        let clip = ClipId::new();
        auth.upload_thumbnail(clip, jpeg.clone()).await.unwrap();
        assert_eq!(
            api.thumb_request.lock().await.clone(),
            Some(ThumbnailUploadRequest {
                content_type: "image/jpeg".into(),
                size_bytes: 7,
            })
        );
        assert_eq!(
            api.thumb_put.lock().await.clone(),
            Some(("image/jpeg".to_owned(), jpeg))
        );
        assert_eq!(api.thumb_completed.load(Ordering::SeqCst), 1);
        assert_eq!(auth.export().await.unwrap(), br#"{"clips":[]}"#);
        auth.delete_account().await.unwrap();
        assert_eq!(api.deleted.load(Ordering::SeqCst), 1);
        assert!(!auth.is_signed_in());
    }

    #[test]
    fn reauth_and_rate_limits_have_clear_messages() {
        let reauth = CommandError::from(AuthError::Api {
            status: 403,
            error: Some(ApiError {
                code: "reauth_required".into(),
                message: "x".into(),
            }),
        });
        assert_eq!(reauth.code, crate::contracts_ext::ErrorCode::ReauthRequired);
        let busy = CommandError::from(AuthError::Api {
            status: 429,
            error: None,
        });
        assert_eq!(busy.code, crate::contracts_ext::ErrorCode::Network);
        assert!(busy.message.contains("Try again"));
    }

    #[tokio::test]
    async fn revoked_session_is_dropped_locally_without_calling_the_api() {
        let api = Arc::new(FakeApi::default());
        let base = serve(api.clone()).await;
        let store = MemoryStore::default();
        store.save("revoked-family").unwrap();
        let auth = Auth::new(http_client().unwrap(), &base, Box::new(store));
        assert!(auth.is_signed_in());
        let mut rx = auth.subscribe();
        rx.borrow_and_update();

        assert!(crate::realtime::SessionSource::revoked(auth.as_ref(), 0).await);
        assert!(!auth.is_signed_in());
        assert!(rx.has_changed().unwrap());
        // No logout and no refresh with the revoked tokens; nothing left to resume from.
        assert_eq!(api.logouts.load(Ordering::SeqCst), 0);
        assert_eq!(api.refreshes.load(Ordering::SeqCst), 0);
        assert_eq!(auth.access_token().await, Err(AuthError::NotSignedIn));

        // A regular sign-out still tells the server.
        let store = MemoryStore::default();
        store.save("live-family").unwrap();
        let auth = Auth::new(http_client().unwrap(), &base, Box::new(store));
        auth.sign_out().await;
        assert!(!auth.is_signed_in());
        assert_eq!(api.logouts.load(Ordering::SeqCst), 1);
    }

    /// F-59: a sign-in that replaces a session (SEC-204 re-login) revokes the old refresh
    /// family on the server with the old tokens, never with the new ones, and a revocation of
    /// the replaced session does not sign the new one out.
    #[tokio::test]
    async fn relogin_revokes_the_replaced_session_on_the_server() {
        let api = Arc::new(FakeApi::default());
        let base = serve(api.clone()).await;
        let store = MemoryStore::default();
        store.save("old-family").unwrap();
        let auth = Auth::new(http_client().unwrap(), &base, Box::new(store));
        assert!(auth.is_signed_in());

        // Nothing replaced yet: nothing to revoke.
        auth.revoke_replaced().await;
        assert_eq!(api.logouts.load(Ordering::SeqCst), 0);

        // Re-login while the old session (refresh token only) is still stored.
        let start = auth.start_device().await.unwrap();
        assert_eq!(auth.poll_device(&start).await, AuthEvent::Complete);
        assert!(auth.is_signed_in());
        // The old access token is unknown, so the old refresh token is exchanged and the
        // logout carries the old family's access token.
        auth.revoke_replaced().await;
        assert_eq!(*api.refresh_tokens.lock().unwrap(), vec!["old-family"]);
        assert_eq!(*api.logout_bearers.lock().unwrap(), vec!["access-1"]);
        // Done once.
        auth.revoke_replaced().await;
        assert_eq!(api.logouts.load(Ordering::SeqCst), 1);

        // The new session is intact: its own refresh token is used next.
        assert_eq!(auth.access_token().await.unwrap(), "access-2");
        assert_eq!(
            *api.refresh_tokens.lock().unwrap(),
            vec!["old-family", "refresh-0"]
        );
        // The server closing the replaced session's socket does not sign out the new one.
        assert!(!crate::realtime::SessionSource::revoked(auth.as_ref(), 0).await);
        assert!(auth.is_signed_in());

        // Second re-login while the old access token is still valid: logout with it directly.
        let start = auth.start_device().await.unwrap();
        assert_eq!(auth.poll_device(&start).await, AuthEvent::Complete);
        auth.revoke_replaced().await;
        assert_eq!(
            *api.logout_bearers.lock().unwrap(),
            vec!["access-1", "access-2"]
        );
        assert_eq!(
            api.refresh_tokens.lock().unwrap().len(),
            2,
            "no extra refresh"
        );
        assert!(!crate::realtime::SessionSource::revoked(auth.as_ref(), 1).await);
        assert!(auth.is_signed_in());
        // A revocation of the current session still signs out.
        assert!(crate::realtime::SessionSource::revoked(auth.as_ref(), 2).await);
        assert!(!auth.is_signed_in());
    }

    #[tokio::test]
    async fn rejected_refresh_signs_out_and_clears_the_store() {
        let api = Arc::new(FakeApi::default());
        api.reject_refresh.store(true, Ordering::SeqCst);
        let base = serve(api).await;
        let store = MemoryStore::default();
        store.save("stale").unwrap();
        let auth = Auth::new(http_client().unwrap(), &base, Box::new(store));
        assert!(
            auth.is_signed_in(),
            "a stored session restores optimistically"
        );
        let rx = auth.subscribe();
        assert_eq!(auth.access_token().await, Err(AuthError::SessionExpired));
        assert!(!auth.is_signed_in());
        assert!(rx.has_changed().unwrap());
        assert_eq!(auth.access_token().await, Err(AuthError::NotSignedIn));
    }

    #[tokio::test]
    async fn sec_211_thumbnail_put_does_not_follow_redirects() {
        let api = Arc::new(FakeApi::default());
        api.thumb_redirect.store(true, Ordering::SeqCst);
        let base = serve(api.clone()).await;
        let store = MemoryStore::default();
        store.save("family").unwrap();
        let auth = Auth::new(http_client().unwrap(), &base, Box::new(store));
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        let err = auth
            .upload_thumbnail(ClipId::new(), jpeg)
            .await
            .unwrap_err();
        assert!(matches!(err, AuthError::Api { status: 307, .. }), "{err:?}");
        assert!(api.thumb_put.lock().await.is_none());
        assert_eq!(api.thumb_completed.load(Ordering::SeqCst), 0);
    }
    /// Captures this thread's log output (all levels) while the guard lives.
    fn capture_logs() -> (
        Arc<std::sync::Mutex<Vec<u8>>>,
        tracing::subscriber::DefaultGuard,
    ) {
        #[derive(Clone)]
        struct Buf(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = Buf(Arc::clone(&buf));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        (buf, tracing::subscriber::set_default(subscriber))
    }

    fn signed_in_with(store: crate::token_store::FlakyStore, base: &str) -> Arc<Auth> {
        Auth::new(http_client().unwrap(), base, Box::new(store))
    }

    /// D17-09 / T2.49: a failed credential-store write after a rotation keeps the NEW pair in
    /// memory. The next request uses the new access token, the next refresh the new refresh
    /// token (never the spent one, which the server would treat as reuse). The failure is
    /// reported once, the spent stored token is removed, the write is retried later, and no
    /// token value reaches the logs.
    #[tokio::test]
    async fn store_failure_after_rotation_keeps_the_new_tokens() {
        let (logs, _guard) = capture_logs();
        let api = Arc::new(FakeApi::default());
        api.detect_reuse.store(true, Ordering::SeqCst);
        let base = serve(api.clone()).await;
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        store.set_failing(true);
        let auth = signed_in_with(store.clone(), &base);
        let mut unsaved = auth.subscribe_unsaved();
        assert!(!*unsaved.borrow_and_update());

        // Rotation 1: R0 -> R1; the store write fails.
        assert_eq!(auth.access_token().await.unwrap(), "access-1");
        assert!(unsaved.has_changed().unwrap());
        assert!(*unsaved.borrow_and_update());
        assert_eq!(store.stored(), None, "the spent stored token is removed");
        assert!(auth.is_signed_in());

        // The next request carries the new access token.
        auth.me().await.unwrap();
        assert_eq!(*api.me_bearers.lock().unwrap(), vec!["Bearer access-1"]);

        // The next refresh presents R1, not the spent R0.
        auth.invalidate_access().await;
        assert_eq!(auth.access_token().await.unwrap(), "access-2");
        assert_eq!(
            *api.refresh_tokens.lock().unwrap(),
            vec!["family-0", "refresh-1"]
        );
        assert_eq!(api.reuse_detected.load(Ordering::SeqCst), 0);
        assert!(auth.is_signed_in());
        // Still failing: not reported again.
        assert!(!unsaved.has_changed().unwrap());

        // Retries are throttled: a token request right away does not touch the store.
        let attempts = store.attempts();
        assert_eq!(auth.access_token().await.unwrap(), "access-2");
        assert_eq!(store.attempts(), attempts);

        // The store works again: the next token request after PERSIST_RETRY saves R2.
        store.set_failing(false);
        auth.session.lock().await.saved_at = Some(Instant::now() - PERSIST_RETRY);
        assert_eq!(auth.access_token().await.unwrap(), "access-2");
        assert_eq!(store.stored().as_deref(), Some("refresh-2"));
        assert!(unsaved.has_changed().unwrap());
        assert!(!*unsaved.borrow_and_update());
        assert_eq!(
            api.refresh_tokens.lock().unwrap().len(),
            2,
            "no extra refresh"
        );

        let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
        assert!(
            logs.contains("could not save the sign-in to the credential store"),
            "{logs}"
        );
        assert!(
            logs.contains("access denied"),
            "the store error is logged: {logs}"
        );
        for secret in ["family-0", "refresh-1", "refresh-2", "access-1", "access-2"] {
            assert!(
                !logs.contains(secret),
                "{secret} leaked into the logs: {logs}"
            );
        }
    }

    /// The device-code sign-in is single use too: a store failure still completes it.
    #[tokio::test]
    async fn device_sign_in_completes_when_the_store_fails() {
        let api = Arc::new(FakeApi::default());
        let base = serve(api.clone()).await;
        let store = crate::token_store::FlakyStore::default();
        store.set_failing(true);
        let auth = signed_in_with(store.clone(), &base);
        let unsaved = auth.subscribe_unsaved();
        let start = auth.start_device().await.unwrap();
        assert_eq!(auth.poll_device(&start).await, AuthEvent::Complete);
        assert!(auth.is_signed_in());
        assert!(*unsaved.borrow());
        assert_eq!(auth.access_token().await.unwrap(), "access-1");
        assert_eq!(*api.refresh_tokens.lock().unwrap(), vec!["refresh-0"]);

        // Signing out clears the warning state.
        auth.sign_out().await;
        assert!(!*unsaved.borrow());
    }

    /// 408 from the refresh endpoint is transient: no sign-out, no automatic retry with the
    /// same token, one request for all concurrent callers, and a still valid access token is
    /// used meanwhile. After the backoff the next token request refreshes again.
    #[tokio::test]
    async fn refresh_408_is_transient_and_not_retried_with_the_same_token() {
        let api = Arc::new(FakeApi::default());
        api.refresh_status.store(408, Ordering::SeqCst);
        let base = serve(api.clone()).await;
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        let auth = signed_in_with(store.clone(), &base);

        // Eight concurrent callers, one request, all get the same transient error.
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let a = auth.clone();
                tokio::spawn(async move { a.access_token().await })
            })
            .collect();
        for c in calls {
            let err = c.await.unwrap().unwrap_err();
            assert!(matches!(err, AuthError::Api { status: 408, .. }), "{err:?}");
            assert!(err.is_transient());
        }
        assert_eq!(*api.refresh_tokens.lock().unwrap(), vec!["family-0"]);
        assert!(auth.is_signed_in());
        assert_eq!(store.stored().as_deref(), Some("family-0"));

        // Within the backoff: no request at all.
        assert!(auth.access_token().await.unwrap_err().is_transient());
        assert_eq!(api.refresh_tokens.lock().unwrap().len(), 1);

        // The upload queue retries it later instead of asking for a new sign-in.
        let backend = uploader_error(AuthError::Api {
            status: 408,
            error: None,
        });
        assert!(backend.is_retryable() && !backend.is_auth(), "{backend:?}");
        assert!(uploader_error(AuthError::SessionExpired).is_auth());
        assert!(
            CommandError::from(AuthError::Api {
                status: 408,
                error: None
            })
            .code
                == ErrorCode::Network
        );

        // A still valid access token (inside the refresh margin) is handed out meanwhile.
        auth.session.lock().await.access = Some(("access-old".into(), now_ms() + 30_000));
        assert_eq!(auth.access_token().await.unwrap(), "access-old");
        assert_eq!(api.refresh_tokens.lock().unwrap().len(), 1);

        // After the backoff the next token request refreshes (the rotation had not
        // committed here, so the same token is still valid).
        api.refresh_status.store(0, Ordering::SeqCst);
        auth.session.lock().await.backoff = None;
        assert_eq!(auth.access_token().await.unwrap(), "access-1");
        assert_eq!(
            *api.refresh_tokens.lock().unwrap(),
            vec!["family-0", "family-0"]
        );
        assert_eq!(store.stored().as_deref(), Some("refresh-1"));
    }

    /// Documents today's limit (ADR-0017 will change it): when the rotation committed before
    /// the 408, the next refresh after the backoff presents the spent token and the server
    /// treats it as reuse. The client never sends it twice within one failure, though.
    #[tokio::test]
    async fn refresh_408_after_a_committed_rotation_is_reuse_on_the_next_refresh() {
        let api = Arc::new(FakeApi::default());
        api.detect_reuse.store(true, Ordering::SeqCst);
        api.refresh_status.store(408, Ordering::SeqCst);
        api.commit_then_fail.store(true, Ordering::SeqCst);
        let base = serve(api.clone()).await;
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        let auth = signed_in_with(store, &base);
        assert!(auth.access_token().await.unwrap_err().is_transient());
        assert!(auth.access_token().await.unwrap_err().is_transient());
        assert_eq!(api.reuse_detected.load(Ordering::SeqCst), 0);

        auth.session.lock().await.backoff = None;
        assert_eq!(auth.access_token().await, Err(AuthError::SessionExpired));
        assert_eq!(api.reuse_detected.load(Ordering::SeqCst), 1);
        assert!(!auth.is_signed_in());
    }

    /// Single flight also holds for failures (5xx, transport): callers queued behind a failed
    /// refresh get its error instead of sending their own refresh with the same token.
    #[tokio::test]
    async fn concurrent_callers_share_a_failed_refresh() {
        let api = Arc::new(FakeApi::default());
        api.refresh_status.store(503, Ordering::SeqCst);
        let base = serve(api.clone()).await;
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        let auth = signed_in_with(store, &base);
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let a = auth.clone();
                tokio::spawn(async move { a.session_token().await })
            })
            .collect();
        for c in calls {
            assert!(c.await.unwrap().unwrap_err().is_transient());
        }
        assert_eq!(api.refresh_tokens.lock().unwrap().len(), 1);

        // Transport failure (nothing listening): transient as well, shared the same way.
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let auth = signed_in_with(store, &dead);
        let err = auth.access_token().await.unwrap_err();
        assert!(matches!(err, AuthError::Transport(_)), "{err:?}");
        let again = auth.access_token().await.unwrap_err();
        assert_eq!(again, err, "served from the backoff");
        assert!(auth.is_signed_in());
    }
}
