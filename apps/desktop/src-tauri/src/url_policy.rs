//! SEC-211: URLs the backend hands to the app are checked before they are opened or used.
//!
//! * `verification_url` (device sign-in) is opened in the system browser: it must be `https`
//!   and on the API origin (the backend builds it from its public base URL). An `http` API
//!   base only exists in debug builds (`lib.rs::api_base_url`), and then the link may be `http`
//!   on that same origin.
//! * Presigned storage URLs (thumbnail `PUT`) receive data: `https` only, no user info, and a
//!   host from the allow-list (SEC-304(b)):
//!   * with the build-time `CSL_UPLOAD_HOSTS` set (comma-separated; `.example.com` allows
//!     sub-domains; docs/release/upload-hosts.md): the API host and exactly those hosts, e.g.
//!     our own `<account_id>.r2.cloudflarestorage.com` or a custom `CSL_R2_ENDPOINT` domain;
//!   * without it (beta builds only): the API host and Cloudflare R2's S3 endpoint of **any**
//!     account (`*.r2.cloudflarestorage.com`, the backend default). A release build logs a
//!     warning at start-up ([`log_upload_hosts`]).
//!
//!   A debug build pointed at an `http` loopback API may also use `http` loopback storage
//!   (local backend and tests).
//! * Presigned multipart part URLs (clip uploads) are checked inside `csl-uploader` against
//!   [`uploader_policy`], built from the same `CSL_UPLOAD_HOSTS` (whether it drops the R2
//!   wildcard for a non-empty list is decided in `csl_uploader::UrlPolicy::for_api`). There,
//!   `http` loopback storage needs the dev-only `dev-loopback` cargo feature, which a release
//!   build refuses to compile.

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

/// The entries of a `CSL_UPLOAD_HOSTS` value, lower-cased. Blank entries, and a bare `.` (which
/// would allow every host name ending in a dot), are dropped.
fn upload_hosts(list: &str) -> impl Iterator<Item = String> + '_ {
    list.split(',')
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.trim_start_matches('.').is_empty())
}

/// SEC-304(b): is the storage host pinned to an explicit list (`CSL_UPLOAD_HOSTS` set)?
fn hosts_pinned(list: &str) -> bool {
    upload_hosts(list).next().is_some()
}

/// Host allow-list for presigned storage URLs, given the `CSL_UPLOAD_HOSTS` value `list`.
fn host_allowed(host: &str, api_host: Option<&str>, list: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if api_host.is_some_and(|a| a.eq_ignore_ascii_case(&host)) {
        return true;
    }
    if !hosts_pinned(list) {
        // Beta builds without a list: the R2 endpoint of any Cloudflare account (warned about
        // at start-up of a release build, `log_upload_hosts`).
        return host.ends_with(R2_SUFFIX) && host.len() > R2_SUFFIX.len();
    }
    // A list is compiled in: exactly its hosts; the R2 wildcard is gone.
    upload_hosts(list).any(|entry| match entry.strip_prefix('.') {
        Some(suffix) => host.ends_with(&format!(".{suffix}")),
        None => host == entry,
    })
}

/// SEC-304(b): the start-up warning of a build whose storage hosts are not pinned (`None`: no
/// warning). Debug builds stay quiet; they normally talk to a local backend.
fn unpinned_warning(list: &str, release: bool) -> Option<&'static str> {
    (release && !hosts_pinned(list)).then_some(
        "CSL_UPLOAD_HOSTS was empty at build time: uploads may go to the R2 endpoint of any \
         Cloudflare account (*.r2.cloudflarestorage.com). Set it for release builds \
         (docs/release/upload-hosts.md).",
    )
}

/// At start-up: log which storage hosts uploads may go to; a release build without
/// `CSL_UPLOAD_HOSTS` warns (SEC-304(b)).
pub fn log_upload_hosts() {
    match unpinned_warning(UPLOAD_HOSTS, !cfg!(debug_assertions)) {
        Some(warning) => tracing::warn!("{warning}"),
        None if hosts_pinned(UPLOAD_HOSTS) => {
            tracing::info!(
                hosts = UPLOAD_HOSTS,
                "uploads limited to the API host and these hosts"
            );
        }
        None => tracing::debug!("CSL_UPLOAD_HOSTS not set (debug build): any R2 endpoint"),
    }
}

/// A presigned storage URL the app may send data to.
pub fn check_upload_url(api_base: &str, url: &str) -> Result<Url, String> {
    check_upload_url_with(api_base, url, UPLOAD_HOSTS)
}

/// [`check_upload_url`] for the `CSL_UPLOAD_HOSTS` value `list` (tests cover both cases).
fn check_upload_url_with(api_base: &str, url: &str, list: &str) -> Result<Url, String> {
    let base = parse(api_base)?;
    let u = parse(url)?;
    let dev_loopback =
        u.scheme() == "http" && base.scheme() == "http" && is_loopback(&base) && is_loopback(&u);
    if u.scheme() != "https" && !dev_loopback {
        return Err("storage URL is not https".into());
    }
    if !dev_loopback && !host_allowed(u.host_str().unwrap_or_default(), base.host_str(), list) {
        return Err("storage URL host is not allowed".into());
    }
    Ok(u)
}

/// SEC-211: the policy `csl-uploader` checks every presigned part URL against before it sends
/// a byte. Built from the same inputs as [`check_upload_url`]: `https`, no user info, the API
/// host and `CSL_UPLOAD_HOSTS` (SEC-304(b): with a list, `csl_uploader::UrlPolicy::for_api`
/// is to drop the `*.r2.cloudflarestorage.com` wildcard as this module does).
///
/// `http` loopback storage (a local backend) is accepted only with the dev-only `dev-loopback`
/// feature, which cannot be built in release mode (guard in `lib.rs`), and only while the API
/// itself is an `http` loopback origin (`CSL_API_URL`, debug builds).
pub fn uploader_policy(api_base: &str) -> csl_uploader::UrlPolicy {
    uploader_policy_with(api_base, UPLOAD_HOSTS)
}

/// [`uploader_policy`] for the `CSL_UPLOAD_HOSTS` value `list`.
fn uploader_policy_with(api_base: &str, list: &str) -> csl_uploader::UrlPolicy {
    let policy = csl_uploader::UrlPolicy::for_api(api_base, csl_uploader::parse_host_list(list));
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
            check_upload_url_with(
                API,
                "https://acc123.r2.cloudflarestorage.com/csl-clips/t/x.jpg?X-Amz-Signature=1",
                ""
            )
            .is_ok()
        );
        assert!(check_upload_url_with(API, "https://api.csl.example/storage/x", "").is_ok());
        for bad in [
            "http://acc123.r2.cloudflarestorage.com/x",
            "https://r2.cloudflarestorage.com/x",
            "https://evil.example/x",
            "https://acc123.r2.cloudflarestorage.com.evil.example/x",
            "https://u:p@acc123.r2.cloudflarestorage.com/x",
            "file:///tmp/x",
            "http://127.0.0.1:9000/x",
        ] {
            assert!(check_upload_url_with(API, bad, "").is_err(), "{bad}");
        }
        // Local backend (debug builds and tests): http loopback storage only.
        let dev = "http://127.0.0.1:8080";
        assert!(check_upload_url_with(dev, "http://127.0.0.1:9000/r2/x", "").is_ok());
        assert!(check_upload_url_with(dev, "http://192.168.1.5/r2/x", "").is_err());
    }

    #[test]
    fn sec_211_uploader_policy_uses_the_same_allow_list() {
        // Without a list (the R2 wildcard case); the listed case is `sec_304_*`.
        let policy = uploader_policy_with(API, "");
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
                check_upload_url_with(API, url, "").is_ok(),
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

    /// SEC-304(b): with `CSL_UPLOAD_HOSTS` set, thumbnails go only to the API host and the
    /// listed hosts. Another Cloudflare account's R2 endpoint is refused.
    #[test]
    fn sec_304_listed_hosts_replace_the_r2_wildcard() {
        let ours = "acc123.r2.cloudflarestorage.com, .media.csl.example";
        assert!(hosts_pinned(ours));
        for ok in [
            "https://acc123.r2.cloudflarestorage.com/csl-clips/t/x.jpg?X-Amz-Signature=1",
            "https://ACC123.r2.cloudflarestorage.com/x",
            "https://eu.media.csl.example/x",
            "https://api.csl.example/storage/x",
        ] {
            assert!(check_upload_url_with(API, ok, ours).is_ok(), "{ok}");
        }
        for bad in [
            // Any other account's bucket endpoint: the wildcard is gone.
            "https://attacker.r2.cloudflarestorage.com/x",
            "https://acc1234.r2.cloudflarestorage.com/x",
            "https://x.acc123.r2.cloudflarestorage.com/x",
            "https://media.csl.example.evil.example/x",
            "https://media.csl.example/x",
            "https://evil.example/x",
            "http://acc123.r2.cloudflarestorage.com/x",
            "https://u:p@acc123.r2.cloudflarestorage.com/x",
        ] {
            assert!(check_upload_url_with(API, bad, ours).is_err(), "{bad}");
        }
        // A list of blanks or a bare `.` pins nothing (and allows nothing extra).
        for empty in ["", " , ", ".", " . ,"] {
            assert!(!hosts_pinned(empty), "{empty:?}");
            assert!(check_upload_url_with(API, "https://evil.example./x", empty).is_err());
        }
        // A release build with a list does not warn.
        assert_eq!(unpinned_warning(ours, true), None);
    }

    /// SEC-304(b): without `CSL_UPLOAD_HOSTS`, today's allow-list stays (API host and any
    /// `*.r2.cloudflarestorage.com`), and a release build warns at start-up.
    #[test]
    fn sec_304_without_a_list_r2_stays_allowed_and_release_builds_warn() {
        for list in ["", " , "] {
            for ok in [
                "https://acc123.r2.cloudflarestorage.com/x",
                "https://other-account.r2.cloudflarestorage.com/x",
                "https://api.csl.example/storage/x",
            ] {
                assert!(check_upload_url_with(API, ok, list).is_ok(), "{ok}");
            }
            for bad in [
                "https://r2.cloudflarestorage.com/x",
                "https://media.csl.example/x",
                "https://evil.example/x",
            ] {
                assert!(check_upload_url_with(API, bad, list).is_err(), "{bad}");
            }
            let warning = unpinned_warning(list, true).expect("release builds warn");
            assert!(warning.contains("CSL_UPLOAD_HOSTS"), "{warning}");
            assert!(warning.contains("any"), "{warning}");
            assert_eq!(
                unpinned_warning(list, false),
                None,
                "debug builds stay quiet"
            );
        }
        // This test binary is built without the variable (CI does not set it for tests).
        if UPLOAD_HOSTS.trim().is_empty() {
            assert!(check_upload_url(API, "https://other.r2.cloudflarestorage.com/x").is_ok());
        }
    }

    /// SEC-304(b): the part-URL policy is built from the same list as the thumbnail check.
    /// Needs Agent 06's `UrlPolicy::for_api` change (a non-empty list drops the R2 wildcard);
    /// until it lands, csl-uploader still accepts any R2 account for parts.
    #[test]
    #[ignore = "needs csl-uploader UrlPolicy::for_api to drop the R2 wildcard for a list (Agent 06)"]
    fn sec_304_uploader_policy_with_a_list_matches_the_thumbnail_check() {
        let ours = "acc123.r2.cloudflarestorage.com, .media.csl.example";
        let policy = uploader_policy_with(API, ours);
        for url in [
            "https://acc123.r2.cloudflarestorage.com/csl-clips/u/c.mp4?partNumber=1",
            "https://eu.media.csl.example/x",
            "https://api.csl.example/storage/x",
            "https://attacker.r2.cloudflarestorage.com/x",
            "https://media.csl.example.evil.example/x",
            "https://evil.example/x",
        ] {
            assert_eq!(
                policy.check(url).is_ok(),
                check_upload_url_with(API, url, ours).is_ok(),
                "{url}"
            );
        }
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
