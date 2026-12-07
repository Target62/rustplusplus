//! Error types.

use std::time::Duration;

use csl_contracts::api::ApiError;
use serde::{Deserialize, Serialize};

/// The optional `reason` string of an API error body (API.md §1), typed but forward compatible:
/// reasons this build does not know are kept verbatim in [`ApiReason::Other`].
///
/// The vocabulary lives in [`csl_contracts::api::ApiReason`]; `parse` and `as_str` delegate to it
/// (the contracts enum folds unknown strings into `Unknown`, which would lose the text, so the
/// uploader keeps `Other(String)`). Serialises as the wire string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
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
    /// Any other (or future) reason, verbatim.
    Other(String),
}

impl ApiReason {
    /// Typed view of a wire string via the contracts vocabulary; anything it does not know is
    /// kept verbatim in [`ApiReason::Other`].
    pub fn parse(s: &str) -> Self {
        use csl_contracts::api::ApiReason as C;
        match C::from_reason(s) {
            C::NotMp4 => Self::NotMp4,
            C::QuotaExceeded => Self::QuotaExceeded,
            C::DailyUploadCap => Self::DailyUploadCap,
            C::UploadCapacity => Self::UploadCapacity,
            C::Quarantined => Self::Quarantined,
            // `Unknown`, or a variant added to the contracts after this build (the vocabulary
            // pin test fails then, so it gets a typed variant here).
            _ => Self::Other(s.to_owned()),
        }
    }

    /// The contracts enum value; `Other` maps to `Unknown`.
    pub fn to_contract(&self) -> csl_contracts::api::ApiReason {
        use csl_contracts::api::ApiReason as C;
        match self {
            Self::NotMp4 => C::NotMp4,
            Self::QuotaExceeded => C::QuotaExceeded,
            Self::DailyUploadCap => C::DailyUploadCap,
            Self::UploadCapacity => C::UploadCapacity,
            Self::Quarantined => C::Quarantined,
            Self::Other(_) => C::Unknown,
        }
    }

    /// The wire string (delegates to the contracts enum for known reasons).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Other(s) => s,
            known => known.to_contract().as_str(),
        }
    }
}

impl From<String> for ApiReason {
    fn from(s: String) -> Self {
        Self::parse(&s)
    }
}

impl From<ApiReason> for String {
    fn from(r: ApiReason) -> Self {
        r.as_str().to_owned()
    }
}

impl std::fmt::Display for ApiReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `limit_bytes` and `tier` the server attaches to `quota_exceeded` / `daily_upload_cap`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuotaDetail {
    pub limit_bytes: Option<u64>,
    pub tier: Option<String>,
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
        /// `limit_bytes` / `tier` of a `quota_exceeded` / `daily_upload_cap` body (boxed to keep
        /// the error small).
        quota: Option<Box<QuotaDetail>>,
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
            quota: None,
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

    /// `limit_bytes` the server reported for a quota / daily-cap refusal.
    pub fn limit_bytes(&self) -> Option<u64> {
        match self {
            Self::Api { quota, .. } => quota.as_ref().and_then(|q| q.limit_bytes),
            _ => None,
        }
    }

    /// `tier` the server reported for a quota / daily-cap refusal.
    pub fn tier(&self) -> Option<&str> {
        match self {
            Self::Api { quota, .. } => quota.as_ref().and_then(|q| q.tier.as_deref()),
            _ => None,
        }
    }

    /// 429 with reason `daily_upload_cap`: retrying before `Retry-After` cannot succeed.
    pub fn is_daily_cap(&self) -> bool {
        matches!(
            self,
            Self::Api {
                status: 429,
                reason: Some(ApiReason::DailyUploadCap),
                ..
            }
        )
    }

    /// Credentials were refused or unavailable: a new sign-in (not a retry) is needed.
    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Unauthorized | Self::Auth(_))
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

/// Whether a persisted `UploadStatus::Failed` error text is an authentication failure (the
/// `Display` of [`UploadError::Backend`] wrapping `Unauthorized` / `Auth`; the failure kind is
/// not otherwise persisted).
pub(crate) fn is_auth_failure_text(error: &str) -> bool {
    let auth_prefix = UploadError::Backend(BackendError::Auth(String::new())).to_string();
    error == UploadError::Backend(BackendError::Unauthorized).to_string()
        || error.starts_with(&auth_prefix)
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
    /// SEC-211: the backend returned a presigned URL the [`crate::UrlPolicy`] refuses. Permanent.
    #[error("refused storage URL: {0}")]
    UrlPolicy(#[from] crate::UrlPolicyError),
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

    /// The failure is an authentication problem ([`BackendError::is_auth`]).
    pub fn is_auth(&self) -> bool {
        matches!(self, Self::Backend(e) if e.is_auth())
    }

    /// Whether the user/queue may retry later.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Backend(e) => e.is_retryable(),
            Self::Transient(_) | Self::SessionGone => true,
            Self::State(_)
            | Self::Io(_)
            | Self::Fatal(_)
            | Self::UrlPolicy(_)
            | Self::Cancelled => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::api::ApiReason as C;

    /// Vocabulary pin (F-55): every contracts reason maps to a typed uploader variant, and the
    /// only intentional `Other` is the contracts' own `Unknown`. The exhaustive match (no
    /// wildcard) stops compiling when the contracts gain a reason, forcing a decision here.
    fn typed(c: C) -> Option<ApiReason> {
        match c {
            C::QuotaExceeded => Some(ApiReason::QuotaExceeded),
            C::DailyUploadCap => Some(ApiReason::DailyUploadCap),
            C::UploadCapacity => Some(ApiReason::UploadCapacity),
            C::NotMp4 => Some(ApiReason::NotMp4),
            C::Quarantined => Some(ApiReason::Quarantined),
            C::Unknown => None, // intentional: kept verbatim as `Other`
        }
    }

    #[test]
    fn every_contracts_reason_has_a_typed_uploader_variant() {
        for c in C::ALL {
            let want = typed(c).expect("ALL never contains Unknown");
            let parsed = ApiReason::parse(c.as_str());
            assert_eq!(parsed, want, "{c}");
            assert_eq!(parsed.as_str(), c.as_str());
            assert_eq!(parsed.to_contract(), c);
            // Wire round trip through serde.
            let json = serde_json::to_string(&parsed).unwrap();
            assert_eq!(json, format!("\"{}\"", c.as_str()));
            assert_eq!(serde_json::from_str::<ApiReason>(&json).unwrap(), parsed);
        }
        assert!(typed(C::Unknown).is_none());
    }

    #[test]
    fn auth_failure_text_is_recognised() {
        for e in [
            BackendError::Unauthorized,
            BackendError::Auth("no token".into()),
        ] {
            assert!(e.is_auth());
            let text = UploadError::Backend(e).to_string();
            assert!(is_auth_failure_text(&text), "{text}");
        }
        for e in [
            BackendError::Transport("x".into()),
            BackendError::api(429, None),
        ] {
            assert!(!is_auth_failure_text(&UploadError::Backend(e).to_string()));
        }
        assert!(!is_auth_failure_text("file is empty"));
    }

    #[test]
    fn unknown_reasons_stay_verbatim() {
        for s in ["future_thing", "unknown", "", "QUOTA_EXCEEDED"] {
            let r = ApiReason::parse(s);
            assert_eq!(r, ApiReason::Other(s.to_owned()));
            assert_eq!(r.as_str(), s);
            assert_eq!(r.to_contract(), C::Unknown);
        }
    }
}
