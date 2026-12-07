//! Uniform API error type. Every non-2xx JSON response has the shape of
//! [`csl_contracts::api::ApiError`] (`{code, message}`), optionally with extra fields
//! (e.g. `existing_clip_id`/`existing` on a duplicate clip `409`, i.e.
//! [`csl_contracts::api::ClipConflict`]).

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use csl_contracts::api::ApiErrorCode;
use csl_storage::StorageError;
use serde_json::{Value, json};

#[derive(Debug)]
pub struct ApiErr {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Vec<(&'static str, Value)>,
    pub retry_after_s: Option<u64>,
}

pub type ApiResult<T> = Result<T, ApiErr>;

impl ApiErr {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            extra: Vec::new(),
            retry_after_s: None,
        }
    }
    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "validation_failed", message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    /// `403 reauth_required` ([`ApiErrorCode::ReauthRequired`], F-25): a sensitive staff action
    /// needs a session younger than `window_s`; the body carries `reauth_window_s`.
    pub fn reauth_required(window_s: u64) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ApiErrorCode::ReauthRequired.as_str(),
            "this action requires a recent sign-in; please sign in again",
        )
        .with_extra("reauth_window_s", json!(window_s))
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }
    /// `409 duplicate_clip` (body completed to a `ClipConflict` by the caller).
    pub fn duplicate_clip(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "duplicate_clip", message)
    }
    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
    }
    pub fn rate_limited(retry_after_s: u64) -> Self {
        let mut e = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many requests",
        );
        e.retry_after_s = Some(retry_after_s.max(1));
        e
    }
    /// 503 with `Retry-After` (SEC-308: realtime upgrade refused while shutting down).
    pub fn unavailable(message: impl Into<String>, retry_after_s: u64) -> Self {
        let mut e = Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message);
        e.retry_after_s = Some(retry_after_s.max(1));
        e
    }
    // Device-flow `slow_down` is a 200 `DeviceTokenResponse::SlowDown` since ADR-0011.
    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal server error",
        )
    }
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, "storage_error", message)
    }
    pub fn with_extra(mut self, key: &'static str, value: Value) -> Self {
        self.extra.push((key, value));
        self
    }
    /// Adds the typed `reason` refinement (T2.15, m-25; `csl_contracts::api::ApiReason`, the
    /// vocabulary clients such as the uploader classify on).
    pub fn with_reason(self, reason: csl_contracts::api::ApiReason) -> Self {
        self.with_extra("reason", Value::String(reason.as_str().to_owned()))
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let mut body = json!({ "code": self.code, "message": self.message });
        for (k, v) in self.extra {
            body[k] = v;
        }
        let mut resp = (self.status, Json(body)).into_response();
        if let Some(s) = self.retry_after_s
            && let Ok(v) = HeaderValue::from_str(&s.to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        resp
    }
}

impl From<sqlx::Error> for ApiErr {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!(error = %e, "database error");
        Self::internal()
    }
}

impl From<StorageError> for ApiErr {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound => Self::not_found("object not found"),
            StorageError::InvalidRequest(m) => Self::validation(m),
            other => {
                tracing::error!(error = %other, "object storage error");
                Self::bad_gateway("object storage error")
            }
        }
    }
}

/// True when the error is a Postgres unique violation (SQLSTATE 23505).
pub fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("23505"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::api::{ApiError, ApiErrorReason, ApiReason};

    /// m-25: every typed reason reaches the wire as the string clients decode back to it, next
    /// to the unchanged `{code, message}`.
    #[tokio::test]
    async fn with_reason_round_trips_through_the_contract_types() {
        for reason in ApiReason::ALL {
            let resp = ApiErr::conflict("x").with_reason(reason).into_response();
            let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
            let err: ApiError = serde_json::from_slice(&body).unwrap();
            assert_eq!((err.code.as_str(), err.message.as_str()), ("conflict", "x"));
            let r: ApiErrorReason = serde_json::from_slice(&body).unwrap();
            assert_eq!(r.reason, Some(reason));
        }
    }
}
