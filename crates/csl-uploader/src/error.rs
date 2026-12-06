//! Error types.

use csl_contracts::api::ApiError;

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
    #[error("backend returned {status}: {}", .error.as_ref().map(|e| format!("{}: {}", e.code, e.message)).unwrap_or_default())]
    Api {
        status: u16,
        error: Option<ApiError>,
    },
    /// 2xx response whose body could not be decoded.
    #[error("invalid backend response: {0}")]
    Decode(String),
}

impl BackendError {
    /// Whether retrying the same call later may succeed.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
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
    /// Whether the user/queue may retry later.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Backend(e) => e.is_retryable(),
            Self::Transient(_) | Self::SessionGone => true,
            Self::State(_) | Self::Io(_) | Self::Fatal(_) | Self::Cancelled => false,
        }
    }
}
