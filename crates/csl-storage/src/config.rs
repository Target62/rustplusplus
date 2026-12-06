//! R2 connection configuration. Secrets are wrapped so they never reach `Debug` output or logs.

use std::fmt;

use crate::StorageError;

/// A secret string. `Debug`/`Display` print `[redacted]`; use [`Secret::expose`] explicitly.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    /// The raw secret. Call sites should be few and never log the result.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Environment variable names read by [`R2Config::from_env`].
pub mod env {
    /// `https://<account_id>.r2.cloudflarestorage.com` (or any S3-compatible endpoint).
    pub const ENDPOINT: &str = "CSL_R2_ENDPOINT";
    pub const BUCKET: &str = "CSL_R2_BUCKET";
    /// Defaults to `auto` (the only region R2 accepts).
    pub const REGION: &str = "CSL_R2_REGION";
    pub const ACCESS_KEY_ID: &str = "CSL_R2_ACCESS_KEY_ID";
    pub const SECRET_ACCESS_KEY: &str = "CSL_R2_SECRET_ACCESS_KEY";
    /// `true`/`false`; defaults to `true` (path-style works on R2 and on emulators).
    pub const PATH_STYLE: &str = "CSL_R2_PATH_STYLE";
}

/// Configuration for [`crate::R2Store`]. Built by the caller (backend) from its environment.
#[derive(Clone)]
pub struct R2Config {
    /// `https://<account_id>.r2.cloudflarestorage.com`.
    pub endpoint: String,
    pub bucket: String,
    /// `"auto"` for R2.
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: Secret,
    /// Path-style addressing (`endpoint/bucket/key`). Needed for emulators; fine for R2.
    pub path_style: bool,
}

impl fmt::Debug for R2Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("R2Config")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &self.secret_access_key)
            .field("path_style", &self.path_style)
            .finish()
    }
}

impl R2Config {
    /// Read the configuration from the process environment (see [`env`]).
    pub fn from_env() -> Result<Self, StorageError> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Same as [`Self::from_env`] with an injectable lookup (for tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, StorageError> {
        let required = |name: &str| {
            get(name)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| StorageError::InvalidRequest(format!("missing env var {name}")))
        };
        let path_style = match get(env::PATH_STYLE).as_deref().map(str::trim) {
            None | Some("") => true,
            Some(v) if v.eq_ignore_ascii_case("true") || v == "1" => true,
            Some(v) if v.eq_ignore_ascii_case("false") || v == "0" => false,
            Some(other) => {
                return Err(StorageError::InvalidRequest(format!(
                    "{} must be true or false, got {other:?}",
                    env::PATH_STYLE
                )));
            }
        };
        Ok(Self {
            endpoint: required(env::ENDPOINT)?,
            bucket: required(env::BUCKET)?,
            region: get(env::REGION)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "auto".to_owned()),
            access_key_id: required(env::ACCESS_KEY_ID)?,
            secret_access_key: Secret::new(required(env::SECRET_ACCESS_KEY)?),
            path_style,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(map: HashMap<&'static str, &'static str>) -> impl Fn(&str) -> Option<String> {
        move |k| map.get(k).map(|v| (*v).to_owned())
    }

    #[test]
    fn debug_never_contains_secret() {
        let cfg = R2Config::from_lookup(lookup(HashMap::from([
            (env::ENDPOINT, "https://abc.r2.cloudflarestorage.com"),
            (env::BUCKET, "csl"),
            (env::ACCESS_KEY_ID, "AKID"),
            (env::SECRET_ACCESS_KEY, "super-secret-value"),
        ])))
        .unwrap();
        let dbg = format!(
            "{cfg:?} {:?} {}",
            cfg.secret_access_key, cfg.secret_access_key
        );
        assert!(!dbg.contains("super-secret-value"), "{dbg}");
        assert_eq!(cfg.region, "auto");
        assert!(cfg.path_style);
    }

    #[test]
    fn missing_vars_are_reported() {
        let err = R2Config::from_lookup(lookup(HashMap::new())).unwrap_err();
        assert!(err.to_string().contains(env::ENDPOINT));
    }

    #[test]
    fn path_style_parsing() {
        let base = HashMap::from([
            (env::ENDPOINT, "https://x"),
            (env::BUCKET, "b"),
            (env::ACCESS_KEY_ID, "a"),
            (env::SECRET_ACCESS_KEY, "s"),
        ]);
        let mut m = base.clone();
        m.insert(env::PATH_STYLE, "false");
        assert!(!R2Config::from_lookup(lookup(m)).unwrap().path_style);
        let mut m = base;
        m.insert(env::PATH_STYLE, "maybe");
        assert!(R2Config::from_lookup(lookup(m)).is_err());
    }
}
