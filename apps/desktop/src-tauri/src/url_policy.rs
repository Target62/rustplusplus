//! SEC-211: URLs the backend hands to the app are checked before they are opened or used.
//!
//! * `verification_url` (device sign-in) is opened in the system browser: it must be `https`
//!   and on the API origin (the backend builds it from its public base URL). An `http` API
//!   base only exists in debug builds (`lib.rs::api_base_url`), and then the link may be `http`
//!   on that same origin.
//! * Presigned storage URLs (thumbnail `PUT`) receive data: `https` only, no user info, and a
//!   host from the allow-list: the API host, Cloudflare R2's S3 endpoint
//!   (`<account>.r2.cloudflarestorage.com`, the backend default), and the hosts in the
//!   build-time `CSL_UPLOAD_HOSTS` (comma-separated; `.example.com` allows sub-domains) for a
//!   custom `CSL_R2_ENDPOINT`. A debug build pointed at an `http` loopback API may also use
//!   `http` loopback storage (local backend and tests).
//! * Presigned multipart part URLs (clip uploads) are checked inside `csl-uploader` against
//!   [`uploader_policy`]: the same allow-list. There, `http` loopback storage needs the dev-only
//!   `dev-loopback` cargo feature, which a release build refuses to compile.

use reqwest::Url;

/// Default R2 S3 endpoint suffix (`services/api` config: `https://<account_id>.r2.cloudflarestorage.com`).
const R2_SUFFIX: &str = ".r2.cloudflarestorage.com";

fn parse(url: &str) -> Result<Url, String> {
    let u = Url::parse(url).map_err(|_| "not a valid URL".to_owned())?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err("URL carries credentials".into());
    }
    if u.host_str().is_none() {
        return Err("URL has no host".into());
    }
    Ok(u)
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
}

fn is_loopback(u: &Url) -> bool {
    let Some(host) = u.host_str() else {
        return false;
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The device sign-in link, checked against the API origin.
pub fn check_verification_url(api_base: &str, url: &str) -> Result<Url, String> {
    let base = parse(api_base)?;
    let u = parse(url)?;
    if u.scheme() != "https" && !(u.scheme() == "http" && base.scheme() == "http") {
        return Err("sign-in link is not https".into());
    }
    if !same_origin(&base, &u) {
        return Err("sign-in link is not on the CSL Capture cloud origin".into());
    }
    Ok(u)
}

/// Build-time `CSL_UPLOAD_HOSTS` (comma-separated; `.example.com` allows sub-domains).
const UPLOAD_HOSTS: &str = match option_env!("CSL_UPLOAD_HOSTS") {
    Some(hosts) => hosts,
    None => "",
};

fn upload_hosts() -> impl Iterator<Item = &'static str> {
    UPLOAD_HOSTS
        .split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
}

fn host_allowed(host: &str, api_host: Option<&str>) -> bool {
    let host = host.to_ascii_lowercase();
    if api_host.is_some_and(|a| a.eq_ignore_ascii_case(&host)) {
        return true;
    }
    if host.ends_with(R2_SUFFIX) && host.len() > R2_SUFFIX.len() {
        return true;
    }
    upload_hosts().any(|entry| {
        let entry = entry.to_ascii_lowercase();
        match entry.strip_prefix('.') {
            Some(suffix) => host.ends_with(&format!(".{suffix}")),
            None => host == entry,
        }
    })
}

/// A presigned storage URL the app may send data to.
pub fn check_upload_url(api_base: &str, url: &str) -> Result<Url, String> {
    let base = parse(api_base)?;
    let u = parse(url)?;
    let dev_loopback =
        u.scheme() == "http" && base.scheme() == "http" && is_loopback(&base) && is_loopback(&u);
    if u.scheme() != "https" && !dev_loopback {
        return Err("storage URL is not https".into());
    }
    if !dev_loopback && !host_allowed(u.host_str().unwrap_or_default(), base.host_str()) {
        return Err("storage URL host is not allowed".into());
    }
    Ok(u)
}

/// SEC-211: the policy `csl-uploader` checks every presigned part URL against before it sends
/// a byte. Same allow-list as [`check_upload_url`]: `https`, no user info, and the API host,
/// `*.r2.cloudflarestorage.com` or a `CSL_UPLOAD_HOSTS` entry.
///
/// `http` loopback storage (a local backend) is accepted only with the dev-only `dev-loopback`
/// feature, which cannot be built in release mode (guard in `lib.rs`), and only while the API
/// itself is an `http` loopback origin (`CSL_API_URL`, debug builds).
pub fn uploader_policy(api_base: &str) -> csl_uploader::UrlPolicy {
    let policy =
        csl_uploader::UrlPolicy::for_api(api_base, csl_uploader::parse_host_list(UPLOAD_HOSTS));
    #[cfg(feature = "dev-loopback")]
    if parse(api_base).is_ok_and(|b| b.scheme() == "http" && is_loopback(&b)) {
        return policy.allow_loopback_http();
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = "https://api.csl.example";

    #[test]
    fn sec_211_verification_url_must_be_https_on_the_api_origin() {
        assert!(
            check_verification_url(API, "https://api.csl.example/auth/steam/start?user_code=A")
                .is_ok()
        );
        assert!(
            check_verification_url(API, "https://API.csl.example:443/auth/steam/start").is_ok()
        );
        for bad in [
            "http://api.csl.example/auth/steam/start",
            "https://evil.example/auth/steam/start",
            "https://api.csl.example.evil.example/x",
            "https://api.csl.example:8443/x",
            "https://user@api.csl.example/x",
            "file:///C:/Windows/System32/calc.exe",
            "ms-settings:privacy",
            "javascript:alert(1)",
            "not a url",
        ] {
            assert!(check_verification_url(API, bad).is_err(), "{bad}");
        }
        // Debug builds with a local http backend.
        let dev = "http://127.0.0.1:8080";
        assert!(check_verification_url(dev, "http://127.0.0.1:8080/auth/steam/start").is_ok());
        assert!(check_verification_url(dev, "http://127.0.0.1:9999/auth/steam/start").is_err());
    }

    #[test]
    fn sec_211_storage_urls_are_https_on_allowed_hosts() {
        assert!(
            check_upload_url(
                API,
                "https://acc123.r2.cloudflarestorage.com/csl-clips/t/x.jpg?X-Amz-Signature=1"
            )
            .is_ok()
        );
        assert!(check_upload_url(API, "https://api.csl.example/storage/x").is_ok());
        for bad in [
            "http://acc123.r2.cloudflarestorage.com/x",
            "https://r2.cloudflarestorage.com/x",
            "https://evil.example/x",
            "https://acc123.r2.cloudflarestorage.com.evil.example/x",
            "https://u:p@acc123.r2.cloudflarestorage.com/x",
            "file:///tmp/x",
            "http://127.0.0.1:9000/x",
        ] {
            assert!(check_upload_url(API, bad).is_err(), "{bad}");
        }
        // Local backend (debug builds and tests): http loopback storage only.
        let dev = "http://127.0.0.1:8080";
        assert!(check_upload_url(dev, "http://127.0.0.1:9000/r2/x").is_ok());
        assert!(check_upload_url(dev, "http://192.168.1.5/r2/x").is_err());
    }

    #[test]
    fn sec_211_uploader_policy_uses_the_same_allow_list() {
        let policy = uploader_policy(API);
        for url in [
            "https://acc123.r2.cloudflarestorage.com/csl-clips/u/c.mp4?partNumber=1&X-Amz-Signature=1",
            "https://api.csl.example/storage/x",
            "https://API.csl.example:443/storage/x",
            "http://acc123.r2.cloudflarestorage.com/x",
            "https://r2.cloudflarestorage.com/x",
            "https://evil.example/x",
            "https://acc123.r2.cloudflarestorage.com.evil.example/x",
            "https://api.csl.example.evil.example/x",
            "https://u:p@acc123.r2.cloudflarestorage.com/x",
            "file:///tmp/x",
            "http://127.0.0.1:9000/x",
            "not a url",
        ] {
            assert_eq!(
                policy.check(url).is_ok(),
                check_upload_url(API, url).is_ok(),
                "{url}"
            );
        }
        assert!(
            policy
                .check("https://acc123.r2.cloudflarestorage.com/x")
                .is_ok()
        );
        assert!(policy.check("https://evil.example/x").is_err());
    }

    /// Default and release builds: no http storage, whatever the API base is.
    #[cfg(not(feature = "dev-loopback"))]
    #[test]
    fn sec_211_uploader_policy_refuses_http_without_the_dev_feature() {
        use csl_uploader::UrlPolicyError;
        let local = uploader_policy("http://127.0.0.1:8080");
        assert_eq!(
            local.check("http://127.0.0.1:9000/r2/x"),
            Err(UrlPolicyError::NotHttps)
        );
        assert_eq!(
            local.check("http://localhost:9000/r2/x"),
            Err(UrlPolicyError::NotHttps)
        );
    }

    /// `cargo test --features dev-loopback` (debug builds only): http loopback storage, and
    /// only while the API itself is an http loopback origin.
    #[cfg(feature = "dev-loopback")]
    #[test]
    fn sec_211_dev_loopback_allows_http_loopback_only_for_a_local_api() {
        use csl_uploader::UrlPolicyError;
        let local = uploader_policy("http://127.0.0.1:8080");
        assert_eq!(local.check("http://127.0.0.1:9000/r2/x"), Ok(()));
        assert_eq!(local.check("http://localhost:9000/r2/x"), Ok(()));
        assert_eq!(
            local.check("http://192.168.1.5/r2/x"),
            Err(UrlPolicyError::NotHttps)
        );
        // A real API keeps the strict policy even in a dev build.
        assert_eq!(
            uploader_policy(API).check("http://127.0.0.1:9000/r2/x"),
            Err(UrlPolicyError::NotHttps)
        );
        assert_eq!(
            uploader_policy("http://192.168.1.5:8080").check("http://127.0.0.1:9000/r2/x"),
            Err(UrlPolicyError::NotHttps)
        );
    }
}
