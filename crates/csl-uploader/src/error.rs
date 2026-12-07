//! Error types.

use std::time::Duration;

use csl_contracts::api::ApiError;

/// The optional `reason` string of an API error body (API.md §1), typed but forward compatible:
/// reasons this build does not know are kept verbatim in [`ApiReason::Other`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiReason {
    /// 400 `validation_failed` on upload complete: the object is not an MP4. Permanent.
    NotMp4,
    /// 413: the account's stored-bytes quota is used up.
    QuotaExceeded,
    /// 429: the per-24 h upload cap is reached.
    DailyUploadCap,
    /// 429: the server's global in-flight upload cap is full; retry later (`Retry-After`).
    UploadCapacity,
    /// 409: the clip was quarantined (sha256 mismatch, F-27). Permanent.
    Quarantined,
    /// Any other (or future) reason.
    Other(String),
}

impl ApiReason {
    pub fn parse(s: &str) -> Self {
        match s {
            "not_mp4" => Self::NotMp4,
            "quota_exceeded" => Self::QuotaExceeded,
            "daily_upload_cap" => Self::DailyUploadCap,
            "upload_capacity" => Self::UploadCapacity,
            "quarantined" => Self::Quarantined,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The wire string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::NotMp4 => "not_mp4",
            Self::QuotaExceeded => "quota_exceeded",
            Self::DailyUploadCap => "daily_upload_cap",
            Self::UploadCapacity => "upload_capacity",
            Self::Quarantined => "quarantined",
            Self::Other(s) => s,
        }
    }
}

impl std::fmt::Display for ApiReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Failure of a call to the CSL Capture backend.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// Network-level failure (DNS, connect, reset, timeout). Retryable.
    #[error("transport error: {0}")]
    Transport(String),
    /// 401 even after the token provider was asked to refresh. Needs a new sign-in.
    #[error("unauthorized")]
    Unauthorized,
    /// The token provider could not supply a token.
    #[error("auth error: {0}")]
    Auth(String),
    /// Non-2xx response.
    #[error("backend returned {status}: {}{}",
        .error.as_ref().map(|e| format!("{}: {}", e.code, e.message)).unwrap_or_default(),
        .reason.as_ref().map(|r| format!(" (reason: {r})")).unwrap_or_default())]
    Api {
        status: u16,
        error: Option<ApiError>,
        /// The body's optional `reason` (not part of `csl_contracts::ApiError`).
        reason: Option<ApiReason>,
        /// `Retry-After` of a 429/503 response, when present and parseable.
        retry_after: Option<Duration>,
    },
    /// 2xx response whose body could not be decoded.
    #[error("invalid backend response: {0}")]
    Decode(String),
}

impl BackendError {
    /// An API error without reason / `Retry-After`.
    pub fn api(status: u16, error: Option<ApiError>) -> Self {
        Self::Api {
            status,
            error,
            reason: None,
            retry_after: None,
        }
    }

    /// Whether retrying the same call later may succeed.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Api {
                reason: Some(ApiReason::NotMp4 | ApiReason::Quarantined),
                ..
            } => false,
            Self::Api { status, .. } => matches!(status, 408 | 425 | 429 | 500..=599),
            Self::Unauthorized | Self::Auth(_) | Self::Decode(_) => false,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// The API error body's `reason`, if any.
    pub fn reason(&self) -> Option<&ApiReason> {
        match self {
            Self::Api { reason, .. } => reason.as_ref(),
            _ => None,
        }
    }

    /// `Retry-After` of the response, if any.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Api { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// 429 with reason `upload_capacity`: the server is full, waiting is expected and does not
    /// count against the attempt budget.
    pub fn is_capacity(&self) -> bool {
        matches!(
            self,
            Self::Api {
                status: 429,
                reason: Some(ApiReason::UploadCapacity),
                ..
            }
        )
    }
}

/// Failure of the state store.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("state store I/O error: {0}")]
    Io(String),
    #[error("state store encoding error: {0}")]
    Encoding(String),
}

/// Failure of an upload (item level).
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("backend: {0}")]
    Backend(#[from] BackendError),
    #[error("state store: {0}")]
    State(#[from] StateError),
    #[error("file error: {0}")]
    Io(String),
    /// Not retryable: the input or the server's answer is inconsistent.
    #[error("{0}")]
    Fatal(String),
    /// Retryable failure that exhausted its local retries.
    #[error("{0}")]
    Transient(String),
    /// The multipart upload no longer exists server-side; start over.
    #[error("multipart upload no longer exists")]
    SessionGone,
    /// The run was cancelled (pause, cancel or shutdown).
    #[error("cancelled")]
    Cancelled,
}

impl UploadError {
    /// The API `reason` that caused this failure, if it came from the backend.
    pub fn reason(&self) -> Option<&ApiReason> {
        match self {
            Self::Backend(e) => e.reason(),
            _ => None,
        }
    }

    /// Whether the user/queue may retry later.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Backend(e) => e.is_retryable(),
            Self::Transient(_) | Self::SessionGone => true,
            Self::State(_) | Self::Io(_) | Self::Fatal(_) | Self::Cancelled => false,
        }
    }
}
