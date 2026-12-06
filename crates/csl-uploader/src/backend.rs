//! Backend API used by the uploader (API.md §1 "clips & uploads") and its `reqwest` client.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use csl_contracts::api::{
    ApiError, CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    PresignPartsRequest, PresignPartsResponse, PresignedPart,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::ids::{ClipId, UploadId};
use reqwest::{Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::BackendError;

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
    async fn register_clip(&self, clip: &ClipMetadata) -> Result<RegisterOutcome, BackendError>;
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
    ) -> Result<(StatusCode, bytes::Bytes), BackendError> {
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
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| BackendError::Transport(e.without_url().to_string()))?;
            return Ok((status, bytes));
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
        let (status, bytes) = self.send(method, path, body).await?;
        if !status.is_success() {
            return Err(api_error(status, &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|e| BackendError::Decode(e.to_string()))
    }
}

fn api_error(status: StatusCode, body: &[u8]) -> BackendError {
    BackendError::Api {
        status: status.as_u16(),
        error: serde_json::from_slice::<ApiError>(body).ok(),
    }
}

/// Extract the id of the already existing clip from a 409 body. Accepts either the existing
/// `ClipMetadata` or an `ApiError` whose `message` carries the id (the exact shape is not pinned
/// down in API.md; see the report's contract change requests).
pub(crate) fn existing_clip_from_conflict(body: &[u8]) -> Option<ClipId> {
    if let Ok(meta) = serde_json::from_slice::<ClipMetadata>(body) {
        return Some(meta.id);
    }
    #[derive(serde::Deserialize)]
    struct Loose {
        #[serde(default)]
        existing_clip_id: Option<ClipId>,
        #[serde(default)]
        existing_id: Option<ClipId>,
        #[serde(default)]
        message: Option<String>,
    }
    let loose: Loose = serde_json::from_slice(body).ok()?;
    if let Some(id) = loose.existing_clip_id.or(loose.existing_id) {
        return Some(id);
    }
    loose
        .message?
        .split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find_map(|tok| {
            (tok.len() == 36)
                .then(|| tok.parse::<ClipId>().ok())
                .flatten()
        })
}

#[async_trait]
impl BackendClient for ReqwestBackend {
    async fn register_clip(&self, clip: &ClipMetadata) -> Result<RegisterOutcome, BackendError> {
        // The local path never leaves the machine (SECURITY.md).
        let mut wire = clip.clone();
        wire.local_path = None;
        let body = serde_json::to_vec(&wire).map_err(|e| BackendError::Decode(e.to_string()))?;
        let (status, bytes) = self.send(Method::POST, "/v1/clips", Some(body)).await?;
        if status.is_success() {
            return Ok(RegisterOutcome::Registered);
        }
        if status == StatusCode::CONFLICT {
            let existing = existing_clip_from_conflict(&bytes);
            let code_is_dup = serde_json::from_slice::<ApiError>(&bytes)
                .map(|e| e.code.contains("duplicate"))
                .unwrap_or(false);
            if existing.is_some() || code_is_dup {
                return Ok(RegisterOutcome::Duplicate { existing });
            }
        }
        Err(api_error(status, &bytes))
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
        let (status, bytes) = self
            .send(Method::DELETE, &format!("/v1/uploads/{upload_id}"), None)
            .await?;
        if status.is_success() || status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(api_error(status, &bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_body_variants() {
        let id = ClipId::new();
        let msg = format!(r#"{{"code":"duplicate_clip","message":"duplicate of clip {id}"}}"#);
        assert_eq!(existing_clip_from_conflict(msg.as_bytes()), Some(id));
        let field = format!(r#"{{"code":"conflict","message":"x","existing_clip_id":"{id}"}}"#);
        assert_eq!(existing_clip_from_conflict(field.as_bytes()), Some(id));
        assert_eq!(
            existing_clip_from_conflict(br#"{"code":"conflict","message":"nope"}"#),
            None
        );
        assert_eq!(existing_clip_from_conflict(b"garbage"), None);
    }

    #[test]
    fn retry_classification() {
        let api = |s| BackendError::Api {
            status: s,
            error: None,
        };
        assert!(api(503).is_retryable() && api(429).is_retryable());
        assert!(!api(400).is_retryable() && !api(403).is_retryable() && !api(409).is_retryable());
        assert!(BackendError::Transport("x".into()).is_retryable());
        assert!(!BackendError::Unauthorized.is_retryable());
    }
}
