//! Backend API used by the uploader (API.md §1 "clips & uploads") and its `reqwest` client.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use csl_contracts::api::{
    ApiError, ApiErrorCode, ClipConflict, CompleteUploadRequest, CompletedPart,
    CreateUploadRequest, CreateUploadResponse, PresignPartsRequest, PresignPartsResponse,
    PresignedPart, RegisterClipRequest,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::ids::{ClipId, UploadId};
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{ApiReason, BackendError, QuotaDetail};

/// Result of `POST /v1/clips`.
#[derive(Debug, Clone, PartialEq)]
pub enum RegisterOutcome {
    /// Registered (or already registered with the same id: the call is idempotent).
    Registered,
    /// 409: a clip with the same content (`sha256` + size) already exists server-side, so
    /// nothing needs uploading. `existing` is that clip's id when the backend reported it.
    Duplicate { existing: Option<ClipId> },
}

/// The upload-related backend endpoints. Implemented over HTTP by [`ReqwestBackend`]; tests and
/// the desktop core may supply other implementations.
#[async_trait]
pub trait BackendClient: Send + Sync {
    /// `POST /v1/clips`.
    /// The body is the dedicated [`RegisterClipRequest`] (ADR-0011 C-5): no owner, no local path.
    async fn register_clip(
        &self,
        request: &RegisterClipRequest,
    ) -> Result<RegisterOutcome, BackendError>;
    /// `POST /v1/clips/{id}/upload` — start or resume.
    async fn create_upload(
        &self,
        clip_id: ClipId,
        request: &CreateUploadRequest,
    ) -> Result<CreateUploadResponse, BackendError>;
    /// `POST /v1/uploads/{id}/parts`.
    async fn presign_parts(
        &self,
        upload_id: UploadId,
        part_numbers: &[u32],
    ) -> Result<Vec<PresignedPart>, BackendError>;
    /// `POST /v1/uploads/{id}/complete`.
    async fn complete_upload(
        &self,
        upload_id: UploadId,
        parts: &[CompletedPart],
    ) -> Result<ClipMetadata, BackendError>;
    /// `DELETE /v1/uploads/{id}`.
    async fn abort_upload(&self, upload_id: UploadId) -> Result<(), BackendError>;
}

/// Supplies bearer tokens. Auth (sign-in, refresh, credential vault) lives in the desktop core;
/// the uploader only asks for the current access token.
#[async_trait]
pub trait TokenProvider: Send + Sync {
    /// A currently valid access token (refresh it first if it is about to expire).
    async fn access_token(&self) -> Result<String, BackendError>;
    /// Called after a 401: the provider should discard/refresh its cached token so that the next
    /// [`Self::access_token`] returns a fresh one. Default: nothing.
    async fn invalidate(&self) {}
}

/// Closures returning a future are token providers: `|| async { Ok(token) }`.
#[async_trait]
impl<F, Fut> TokenProvider for F
where
    F: Fn() -> Fut + Send + Sync,
    Fut: Future<Output = Result<String, BackendError>> + Send,
{
    async fn access_token(&self) -> Result<String, BackendError> {
        (self)().await
    }
}

/// [`BackendClient`] over HTTPS with bearer auth.
pub struct ReqwestBackend {
    http: reqwest::Client,
    base_url: String,
    tokens: Arc<dyn TokenProvider>,
}

impl std::fmt::Debug for ReqwestBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReqwestBackend")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl ReqwestBackend {
    /// `base_url` is the API origin without `/v1`, e.g. `https://api.example.com`.
    pub fn new(
        base_url: impl Into<String>,
        tokens: Arc<dyn TokenProvider>,
    ) -> Result<Self, BackendError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-uploader/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| BackendError::Transport(e.without_url().to_string()))?;
        Ok(Self::with_client(http, base_url, tokens))
    }

    pub fn with_client(
        http: reqwest::Client,
        base_url: impl Into<String>,
        tokens: Arc<dyn TokenProvider>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            tokens,
        }
    }

    /// Send a request; on 401 ask the provider to refresh and retry once.
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Response, BackendError> {
        let url = format!("{}{}", self.base_url, path);
        for attempt in 0..2 {
            let token = self.tokens.access_token().await?;
            let mut req = self.http.request(method.clone(), &url).bearer_auth(token);
            if let Some(b) = &body {
                req = req
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(b.clone());
            }
            let resp = req
                .send()
                .await
                .map_err(|e| BackendError::Transport(e.without_url().to_string()))?;
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED {
                if attempt == 0 {
                    self.tokens.invalidate().await;
                    continue;
                }
                return Err(BackendError::Unauthorized);
            }
            let retry_after = if matches!(status.as_u16(), 429 | 503) {
                resp.headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_retry_after)
            } else {
                None
            };
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| BackendError::Transport(e.without_url().to_string()))?;
            return Ok(Response {
                status,
                bytes,
                retry_after,
            });
        }
        Err(BackendError::Unauthorized)
    }

    async fn call<R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> Result<R, BackendError> {
        let body = body
            .map(|b| serde_json::to_vec(b).map_err(|e| BackendError::Decode(e.to_string())))
            .transpose()?;
        let resp = self.send(method, path, body).await?;
        if !resp.status.is_success() {
            return Err(resp.into_error());
        }
        serde_json::from_slice(&resp.bytes).map_err(|e| BackendError::Decode(e.to_string()))
    }
}

/// A received response (status, body, parsed `Retry-After` for 429/503).
struct Response {
    status: StatusCode,
    bytes: bytes::Bytes,
    retry_after: Option<Duration>,
}

impl Response {
    fn into_error(self) -> BackendError {
        api_error(self.status, &self.bytes, self.retry_after)
    }
}

/// The optional `reason` (and, for quota refusals, `tier` / `limit_bytes`) of an error body
/// (`csl_contracts::ApiError` does not carry them). Parsed leniently from a JSON value so a
/// malformed extra field never hides the reason.
fn api_error(status: StatusCode, body: &[u8], retry_after: Option<Duration>) -> BackendError {
    let json = serde_json::from_slice::<serde_json::Value>(body).ok();
    let reason = json
        .as_ref()
        .and_then(|v| v.get("reason"))
        .and_then(|v| v.as_str())
        .map(ApiReason::parse);
    let sized = matches!(
        reason,
        Some(ApiReason::QuotaExceeded | ApiReason::DailyUploadCap)
    );
    let limit_bytes = json
        .as_ref()
        .filter(|_| sized)
        .and_then(|v| v.get("limit_bytes"))
        .and_then(|v| v.as_u64());
    let tier = json
        .as_ref()
        .filter(|_| sized)
        .and_then(|v| v.get("tier"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    BackendError::Api {
        status: status.as_u16(),
        error: serde_json::from_slice::<ApiError>(body).ok(),
        reason,
        retry_after,
        quota: (limit_bytes.is_some() || tier.is_some())
            .then(|| Box::new(QuotaDetail { limit_bytes, tier })),
    }
}

/// `Retry-After`: delta-seconds or an HTTP-date (relative to now; a past date is zero).
pub(crate) fn parse_retry_after(v: &str) -> Option<Duration> {
    let v = v.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = httpdate::parse_http_date(v).ok()?;
    Some(
        at.duration_since(std::time::SystemTime::now())
            .unwrap_or(Duration::ZERO),
    )
}

/// Classify a `409` from `POST /v1/clips` (ADR-0011 C-5, API.md): code `duplicate_clip` with a
/// [`ClipConflict`] body means "this content is already on the server" (`Some(existing id)`;
/// the id is `None` only if the body is not a full `ClipConflict`). Any other `409` (`conflict`:
/// the clip id belongs to another account) is not a duplicate (`None`).
pub(crate) fn duplicate_from_conflict(body: &[u8]) -> Option<Option<ClipId>> {
    let err: ApiError = serde_json::from_slice(body).ok()?;
    if err.kind() != ApiErrorCode::DuplicateClip {
        return None;
    }
    Some(
        serde_json::from_slice::<ClipConflict>(body)
            .ok()
            .map(|c| c.existing_clip_id),
    )
}

#[async_trait]
impl BackendClient for ReqwestBackend {
    async fn register_clip(
        &self,
        request: &RegisterClipRequest,
    ) -> Result<RegisterOutcome, BackendError> {
        // `RegisterClipRequest` has no local path: it never leaves the machine (SECURITY.md).
        let body = serde_json::to_vec(request).map_err(|e| BackendError::Decode(e.to_string()))?;
        let resp = self.send(Method::POST, "/v1/clips", Some(body)).await?;
        let status = resp.status;
        if status.is_success() {
            return Ok(RegisterOutcome::Registered);
        }
        if status == StatusCode::CONFLICT
            && let Some(existing) = duplicate_from_conflict(&resp.bytes)
        {
            return Ok(RegisterOutcome::Duplicate { existing });
        }
        Err(resp.into_error())
    }

    async fn create_upload(
        &self,
        clip_id: ClipId,
        request: &CreateUploadRequest,
    ) -> Result<CreateUploadResponse, BackendError> {
        self.call(
            Method::POST,
            &format!("/v1/clips/{clip_id}/upload"),
            Some(request),
        )
        .await
    }

    async fn presign_parts(
        &self,
        upload_id: UploadId,
        part_numbers: &[u32],
    ) -> Result<Vec<PresignedPart>, BackendError> {
        let req = PresignPartsRequest {
            part_numbers: part_numbers.to_vec(),
        };
        let resp: PresignPartsResponse = self
            .call(
                Method::POST,
                &format!("/v1/uploads/{upload_id}/parts"),
                Some(&req),
            )
            .await?;
        Ok(resp.parts)
    }

    async fn complete_upload(
        &self,
        upload_id: UploadId,
        parts: &[CompletedPart],
    ) -> Result<ClipMetadata, BackendError> {
        let req = CompleteUploadRequest {
            parts: parts.to_vec(),
        };
        self.call(
            Method::POST,
            &format!("/v1/uploads/{upload_id}/complete"),
            Some(&req),
        )
        .await
    }

    async fn abort_upload(&self, upload_id: UploadId) -> Result<(), BackendError> {
        let resp = self
            .send(Method::DELETE, &format!("/v1/uploads/{upload_id}"), None)
            .await?;
        if resp.status.is_success() || resp.status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(resp.into_error())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_body_variants() {
        let id = ClipId::new();
        // ADR-0011 C-5: `ClipConflict` (code `duplicate_clip`) is a duplicate with its id.
        let full = format!(
            r#"{{"code":"duplicate_clip","message":"m","existing_clip_id":"{id}","extra":1}}"#
        );
        assert_eq!(duplicate_from_conflict(full.as_bytes()), Some(Some(id)));
        // `duplicate_clip` without the id is still a duplicate.
        let bare = br#"{"code":"duplicate_clip","message":"m"}"#;
        assert_eq!(duplicate_from_conflict(bare), Some(None));
        // A plain `conflict` (id owned by another account) is an error, not a duplicate.
        let other = format!(r#"{{"code":"conflict","message":"x","existing_clip_id":"{id}"}}"#);
        assert_eq!(duplicate_from_conflict(other.as_bytes()), None);
        assert_eq!(duplicate_from_conflict(b"garbage"), None);
    }

    #[test]
    fn retry_after_forms() {
        assert_eq!(parse_retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(parse_retry_after(" 60 "), Some(Duration::from_secs(60)));
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        let future =
            httpdate::fmt_http_date(std::time::SystemTime::now() + Duration::from_secs(90));
        let d = parse_retry_after(&future).unwrap();
        assert!(d > Duration::from_secs(80) && d <= Duration::from_secs(90));
        assert_eq!(parse_retry_after("soon"), None);
    }

    #[test]
    fn reason_is_parsed_and_typed() {
        let b = br#"{"code":"validation_failed","message":"m","reason":"not_mp4"}"#;
        let e = api_error(StatusCode::BAD_REQUEST, b, None);
        assert_eq!(e.reason(), Some(&ApiReason::NotMp4));
        assert!(!e.is_retryable());
        let e = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            br#"{"code":"rate_limited","message":"m","reason":"upload_capacity"}"#,
            Some(Duration::from_secs(60)),
        );
        assert!(e.is_capacity() && e.is_retryable());
        assert_eq!(e.retry_after(), Some(Duration::from_secs(60)));
        let e = api_error(
            StatusCode::CONFLICT,
            br#"{"code":"conflict","message":"m","reason":"quarantined"}"#,
            None,
        );
        assert_eq!(e.reason(), Some(&ApiReason::Quarantined));
        assert!(!e.is_retryable());
        let e = api_error(
            StatusCode::BAD_REQUEST,
            br#"{"code":"x","message":"m","reason":"future_thing"}"#,
            None,
        );
        assert_eq!(e.reason(), Some(&ApiReason::Other("future_thing".into())));
        assert_eq!(
            api_error(StatusCode::BAD_REQUEST, b"{}", None).reason(),
            None
        );
    }

    #[test]
    fn quota_details_are_typed_and_lenient() {
        let b = br#"{"code":"too_large","message":"m","reason":"quota_exceeded","tier":"player","limit_bytes":5368709120,"used_bytes":5}"#;
        let e = api_error(StatusCode::PAYLOAD_TOO_LARGE, b, None);
        assert_eq!(e.reason(), Some(&ApiReason::QuotaExceeded));
        assert_eq!(e.limit_bytes(), Some(5_368_709_120));
        assert_eq!(e.tier(), Some("player"));
        let b = br#"{"code":"rate_limited","message":"m","reason":"daily_upload_cap","tier":"unverified","limit_bytes":1000}"#;
        let e = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            b,
            Some(Duration::from_secs(3)),
        );
        assert_eq!(e.reason(), Some(&ApiReason::DailyUploadCap));
        assert_eq!(
            (e.limit_bytes(), e.tier()),
            (Some(1000), Some("unverified"))
        );
        // Malformed extras never hide the reason.
        let b = br#"{"code":"too_large","message":"m","reason":"quota_exceeded","tier":7,"limit_bytes":"x"}"#;
        let e = api_error(StatusCode::PAYLOAD_TOO_LARGE, b, None);
        assert_eq!(e.reason(), Some(&ApiReason::QuotaExceeded));
        assert_eq!((e.limit_bytes(), e.tier()), (None, None));
        // Other reasons do not carry them.
        let b = br#"{"code":"x","message":"m","reason":"not_mp4","limit_bytes":1}"#;
        assert_eq!(
            api_error(StatusCode::BAD_REQUEST, b, None).limit_bytes(),
            None
        );
    }

    #[test]
    fn retry_classification() {
        let api = |s| BackendError::api(s, None);
        assert!(api(503).is_retryable() && api(429).is_retryable());
        assert!(!api(400).is_retryable() && !api(403).is_retryable() && !api(409).is_retryable());
        assert!(BackendError::Transport("x".into()).is_retryable());
        assert!(!BackendError::Unauthorized.is_retryable());
    }
}
