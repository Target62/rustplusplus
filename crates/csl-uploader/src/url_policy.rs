//! SEC-211: presigned storage URLs the backend hands out are checked before any data is sent.
//!
//! A part `PUT` URL must be `https`, carry no user info and point at an allowed host:
//! the API host, Cloudflare R2's S3 endpoint (`<account>.r2.cloudflarestorage.com`, the backend
//! default) or a host from the configured extra list (the desktop passes its build-time
//! `CSL_UPLOAD_HOSTS`; `.example.com` allows sub-domains) for a custom `CSL_R2_ENDPOINT`.
//! Anything else fails closed with a typed [`UrlPolicyError`] (surfaced as
//! `UploadError::UrlPolicy`, never retried).
//!
//! The default policy ([`UrlPolicy::default`]) allows R2 only. `http` is never accepted, except
//! for loopback hosts after the explicit, feature-gated [`UrlPolicy::allow_loopback_http`]
//! (cargo feature `dev-loopback`, for local backends and the moto/in-memory tests); that method
//! does not exist in builds without the feature, so there is no production bypass.
//!
//! Redirects are never followed: [`crate::Uploader::start`] builds its part-upload client with
//! `redirect::Policy::none()` (and so does [`crate::ReqwestBackend::new`]); a 3xx answer is a
//! permanent part failure. A client supplied to `Uploader::start_with_client` must do the same.

use reqwest::Url;

/// Default R2 S3 endpoint suffix (`https://<account_id>.r2.cloudflarestorage.com`).
const R2_SUFFIX: &str = ".r2.cloudflarestorage.com";

/// Why a storage URL was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlPolicyError {
    #[error("storage URL is not a valid URL")]
    Invalid,
    #[error("storage URL carries credentials")]
    Credentials,
    #[error("storage URL is not https")]
    NotHttps,
    #[error("storage URL host {0:?} is not allowed")]
    HostNotAllowed(String),
}

/// Which hosts presigned storage URLs may point at. Cheap to clone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlPolicy {
    api_host: Option<String>,
    extra_hosts: Vec<String>,
    #[cfg(any(test, feature = "dev-loopback"))]
    loopback_http: bool,
}

/// Split a comma-separated host list such as `CSL_UPLOAD_HOSTS` (blank entries dropped).
pub fn parse_host_list(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_owned)
        .collect()
}

impl UrlPolicy {
    /// Policy for an API at `api_base` plus `extra_hosts` (exact host names, or `.suffix` for
    /// every sub-domain). An unparseable `api_base` simply contributes no host (fail closed).
    pub fn for_api<I, S>(api_base: &str, extra_hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            api_host: Url::parse(api_base)
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase)),
            extra_hosts: extra_hosts
                .into_iter()
                .map(|h| h.as_ref().trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            #[cfg(any(test, feature = "dev-loopback"))]
            loopback_http: false,
        }
    }

    /// DEV/TEST ONLY (cargo feature `dev-loopback`): also accept `http` URLs whose host is
    /// loopback (`localhost`, `127.0.0.0/8`, `::1`), e.g. a local backend or moto.
    #[cfg(any(test, feature = "dev-loopback"))]
    #[must_use]
    pub fn allow_loopback_http(mut self) -> Self {
        self.loopback_http = true;
        self
    }

    /// Check a presigned storage URL; `Ok` means data may be sent to it.
    pub fn check(&self, url: &str) -> Result<(), UrlPolicyError> {
        let u = Url::parse(url).map_err(|_| UrlPolicyError::Invalid)?;
        if !u.username().is_empty() || u.password().is_some() {
            return Err(UrlPolicyError::Credentials);
        }
        let host = u.host_str().ok_or(UrlPolicyError::Invalid)?;
        if u.scheme() != "https" {
            #[cfg(any(test, feature = "dev-loopback"))]
            if self.loopback_http && u.scheme() == "http" && is_loopback(host) {
                return Ok(());
            }
            return Err(UrlPolicyError::NotHttps);
        }
        if self.host_allowed(host) {
            Ok(())
        } else {
            Err(UrlPolicyError::HostNotAllowed(host.to_owned()))
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        if self.api_host.as_deref() == Some(host.as_str()) {
            return true;
        }
        if host.ends_with(R2_SUFFIX) && host.len() > R2_SUFFIX.len() {
            return true;
        }
        self.extra_hosts
            .iter()
            .any(|entry| match entry.strip_prefix('.') {
                Some(suffix) => host.ends_with(&format!(".{suffix}")),
                None => host == *entry,
            })
    }
}

#[cfg(any(test, feature = "dev-loopback"))]
fn is_loopback(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> UrlPolicy {
        UrlPolicy::for_api(
            "https://api.csl.example",
            [".files.example", "Bucket.example"],
        )
    }

    #[test]
    fn allows_api_r2_and_configured_hosts_over_https() {
        let p = policy();
        for ok in [
            "https://acc123.r2.cloudflarestorage.com/csl-clips/x?X-Amz-Signature=1",
            "https://ACC123.R2.cloudflarestorage.com:443/x",
            "https://api.csl.example/storage/x",
            "https://a.files.example/x",
            "https://bucket.example/x",
        ] {
            assert_eq!(p.check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn fails_closed_with_typed_errors() {
        let p = policy();
        assert_eq!(
            p.check("http://acc123.r2.cloudflarestorage.com/x"),
            Err(UrlPolicyError::NotHttps)
        );
        assert_eq!(
            p.check("https://u:p@acc123.r2.cloudflarestorage.com/x"),
            Err(UrlPolicyError::Credentials)
        );
        assert_eq!(p.check("not a url"), Err(UrlPolicyError::Invalid));
        assert_eq!(p.check("file:///tmp/x"), Err(UrlPolicyError::Invalid)); // no host
        for bad in [
            "https://r2.cloudflarestorage.com/x",
            "https://evil.example/x",
            "https://acc123.r2.cloudflarestorage.com.evil.example/x",
            "https://api.csl.example.evil.example/x",
            "https://files.example/x", // `.files.example` is sub-domains only
            "https://evilbucket.example/x",
            "https://127.0.0.1/x",
        ] {
            assert!(
                matches!(p.check(bad), Err(UrlPolicyError::HostNotAllowed(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn default_policy_allows_r2_only() {
        let p = UrlPolicy::default();
        assert!(p.check("https://a.r2.cloudflarestorage.com/x").is_ok());
        assert!(p.check("https://api.csl.example/x").is_err());
        // An unparseable API base adds nothing.
        assert!(
            UrlPolicy::for_api("::", Vec::<String>::new())
                .check("https://api.csl.example/x")
                .is_err()
        );
    }

    #[test]
    fn loopback_http_needs_the_explicit_dev_allowance() {
        let url = "http://127.0.0.1:9000/bucket/x";
        assert_eq!(policy().check(url), Err(UrlPolicyError::NotHttps));
        let dev = policy().allow_loopback_http();
        assert_eq!(dev.check(url), Ok(()));
        assert_eq!(dev.check("http://localhost:5191/x"), Ok(()));
        assert_eq!(dev.check("http://[::1]:5191/x"), Ok(()));
        // Not a general http bypass.
        assert_eq!(
            dev.check("http://192.168.1.5/x"),
            Err(UrlPolicyError::NotHttps)
        );
        assert_eq!(
            dev.check("http://acc.r2.cloudflarestorage.com/x"),
            Err(UrlPolicyError::NotHttps)
        );
    }

    #[test]
    fn host_list_parsing() {
        assert_eq!(
            parse_host_list(" a.example, .b.example ,,"),
            vec!["a.example", ".b.example"]
        );
        assert!(parse_host_list("").is_empty());
    }
}
