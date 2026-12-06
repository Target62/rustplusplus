//! Browser-side helpers for the Steam sign-in pages (SEC-001, SEC-005, SEC-012): cookies,
//! CSRF tokens, the session policy for staff, and HTML rendering.
//!
//! Login binding: the confirmation `POST` sets `__Host-csl_login` (random, `Secure`,
//! `HttpOnly`, `SameSite=Lax`, `Path=/`) and stores its SHA-256 with the device request; the
//! Steam callback only approves the request when the same browser presents that cookie. A Steam
//! login URL forwarded to someone else therefore cannot approve the requester's device.
//!
//! CSRF: the confirmation page sets `__Host-csl_csrf` (random, `SameSite=Strict`) and embeds
//! `HMAC-SHA256(k, "csl-csrf|v1|" + user_code + "|" + cookie)` in its forms, with
//! `k = SHA-256("csl-csrf-key|v1" || CSL_SECRET_KEY)`. `POST`s must carry both and, when the
//! browser sends them, an `Origin` equal to the public base URL and no cross-site
//! `Sec-Fetch-Site`.

use crate::state::html_escape;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, COOKIE, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use subtle::ConstantTimeEq;

/// Browser binding of a Steam login (SEC-001).
pub const LOGIN_COOKIE: &str = "__Host-csl_login";
/// Double-submit CSRF cookie for the confirm/deny forms (SEC-012).
pub const CSRF_COOKIE: &str = "__Host-csl_csrf";
/// Lifetime of both cookies (device codes live 10 min; Steam login takes a few more).
const COOKIE_MAX_AGE_S: u32 = 900;

// ------------------------------------------------------------------ policy (SEC-005)

/// Session and device-flow policy. Values come from the environment (read once):
///
/// | variable | default | meaning |
/// |---|---|---|
/// | `CSL_STAFF_REFRESH_IDLE_S` | 43 200 (12 h) | refresh-token lifetime for editor/admin sessions (idle timeout) |
/// | `CSL_STAFF_SESSION_MAX_S` | 604 800 (7 d) | absolute lifetime of an editor/admin session |
/// | `CSL_STAFF_REAUTH_WINDOW_S` | 600 (10 min) | role changes need a session started this recently |
/// | `CSL_MAX_PENDING_DEVICE_REQUESTS` | 10 000 | global cap of unexpired pending device requests |
///
/// Per-IP limits derive from `Config::rl_auth_ip_per_min` (default 60): device-flow starts
/// `max(/6, min(budget, 10))` (10/min), unknown-code lookups on the sign-in pages `/3` (20/min).
#[derive(Debug, Clone)]
pub struct AuthPolicy {
    pub staff_refresh_idle_s: u64,
    pub staff_session_max_s: u64,
    pub staff_reauth_window_s: u64,
    pub max_pending_device_requests: i64,
}

impl AuthPolicy {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let num = |k: &str, d: u64| {
            get(k)
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(d)
        };
        Self {
            staff_refresh_idle_s: num("CSL_STAFF_REFRESH_IDLE_S", 12 * 3600),
            staff_session_max_s: num("CSL_STAFF_SESSION_MAX_S", 7 * 24 * 3600),
            staff_reauth_window_s: num("CSL_STAFF_REAUTH_WINDOW_S", 600),
            max_pending_device_requests: i64::try_from(num(
                "CSL_MAX_PENDING_DEVICE_REQUESTS",
                10_000,
            ))
            .unwrap_or(10_000),
        }
    }
}

pub static POLICY: LazyLock<AuthPolicy> =
    LazyLock::new(|| AuthPolicy::from_lookup(|k| std::env::var(k).ok()));

// ------------------------------------------------------------------ cookies & CSRF

/// Value of cookie `name` from the request's `Cookie` header(s).
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty() && v.len() <= 128)
}

/// `Set-Cookie` value for a `__Host-` cookie. `max_age = 0` deletes it.
pub fn set_cookie(name: &str, value: &str, same_site: &str, max_age: u32) -> HeaderValue {
    let v = format!(
        "{name}={value}; Path=/; Secure; HttpOnly; SameSite={same_site}; Max-Age={max_age}"
    );
    // INVARIANT: names are constants and values are base64url tokens (visible ASCII).
    HeaderValue::from_str(&v).unwrap_or_else(|_| HeaderValue::from_static("invalid=; Max-Age=0"))
}

pub fn login_cookie(value: &str) -> HeaderValue {
    set_cookie(LOGIN_COOKIE, value, "Lax", COOKIE_MAX_AGE_S)
}
pub fn clear_login_cookie() -> HeaderValue {
    set_cookie(LOGIN_COOKIE, "", "Lax", 0)
}
pub fn csrf_cookie(value: &str) -> HeaderValue {
    set_cookie(CSRF_COOKIE, value, "Strict", COOKIE_MAX_AGE_S)
}

fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    // RFC 2104 with a 64-byte block; the key is 32 bytes, so it is zero-padded.
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (i, k) in key.iter().enumerate() {
        ipad[i] ^= k;
        opad[i] ^= k;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}

fn csrf_key(secret_key: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"csl-csrf-key|v1")
        .chain_update(secret_key)
        .finalize()
        .into()
}

/// CSRF token for the forms of `user_code`, bound to the browser's CSRF cookie.
pub fn csrf_token(secret_key: &[u8; 32], user_code: &str, cookie: &str) -> String {
    let msg = format!("csl-csrf|v1|{user_code}|{cookie}");
    hex::encode(hmac_sha256(&csrf_key(secret_key), msg.as_bytes()))
}

pub fn csrf_valid(secret_key: &[u8; 32], user_code: &str, cookie: &str, token: &str) -> bool {
    let expected = csrf_token(secret_key, user_code, cookie);
    bool::from(expected.as_bytes().ct_eq(token.as_bytes()))
}

/// Same-origin check for the state-changing form posts: browsers send `Origin` on `POST`
/// (and `Sec-Fetch-Site`); when present they must match. The CSRF token is the primary check.
pub fn same_origin(headers: &HeaderMap, public_base_url: &str) -> bool {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && !matches!(site, "same-origin" | "none")
    {
        return false;
    }
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(o) => origin_of(public_base_url).is_some_and(|base| base.eq_ignore_ascii_case(o)),
    }
}

fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    Some(u.origin().ascii_serialization())
}

// ------------------------------------------------------------------ HTML

pub fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{t}</title><style>\
         body{{font-family:system-ui,sans-serif;background:#0f1115;color:#e8eaed;display:flex;\
         align-items:center;justify-content:center;min-height:100vh;margin:0}}\
         main{{max-width:30rem;padding:2rem;background:#171a21;border-radius:12px;text-align:center}}\
         .code{{font-size:2.2rem;letter-spacing:.2em;font-weight:700;margin:1rem 0}}\
         dl{{text-align:left;font-size:.9rem;margin:1rem 0;display:grid;grid-template-columns:auto 1fr;gap:.3rem .8rem}}\
         dt{{opacity:.7}}dd{{margin:0;word-break:break-word}}\
         .warn{{background:#3a2a12;border:1px solid #a46a12;border-radius:8px;padding:.6rem;text-align:left}}\
         form{{display:inline}}\
         button{{font:inherit;cursor:pointer;border:0;display:inline-block;margin:.5rem;padding:.7rem 1.4rem;\
         border-radius:8px;background:#2a6df4;color:#fff}}\
         button.sec{{background:#2b2f3a}}</style></head><body><main>{b}</main></body></html>",
        t = html_escape(title),
        b = body
    );
    let mut resp = (status, axum::response::Html(html)).into_response();
    let h = resp.headers_mut();
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // No `form-action`: Chrome applies it to the redirect after the confirm POST (to Steam).
    h.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

pub fn error_page(status: StatusCode, msg: &str) -> Response {
    page(
        status,
        "CSL Capture sign-in",
        &format!("<h1>Sign-in failed</h1><p>{}</p>", html_escape(msg)),
    )
}

/// Device-request facts shown on the confirmation page (SEC-005 a).
pub struct RequestInfo<'a> {
    pub code: &'a str,
    pub created_at: i64,
    pub now: i64,
    pub requester_ip: Option<&'a str>,
    pub requester_user_agent: Option<&'a str>,
    /// The requester's network differs from this browser's (IPv4 /32, IPv6 /64).
    pub different_network: bool,
    pub csrf: &'a str,
}

fn ago(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    match s {
        0..=59 => "less than a minute ago".to_owned(),
        60..=119 => "1 minute ago".to_owned(),
        _ => format!("{} minutes ago", s / 60),
    }
}

/// Short, printable description of the requesting client.
pub fn describe_client(ua: Option<&str>) -> String {
    let Some(ua) = ua.map(str::trim).filter(|u| !u.is_empty()) else {
        return "unknown".to_owned();
    };
    let app = if ua.contains("csl-capture") || ua.contains("CSL Capture") {
        "CSL Capture desktop app"
    } else if ua.contains("Mozilla/") {
        "a web browser (CSL Capture admin)"
    } else {
        "another program"
    };
    let ua: String = ua.chars().filter(|c| !c.is_control()).take(120).collect();
    format!("{app} — {ua}")
}

pub fn confirmation_body(info: &RequestInfo<'_>) -> String {
    let code = html_escape(info.code);
    let csrf = html_escape(info.csrf);
    let ip = html_escape(info.requester_ip.unwrap_or("unknown"));
    let client = html_escape(&describe_client(info.requester_user_agent));
    let when = ago(info.now - info.created_at);
    let warning = if info.different_network {
        "<p class=\"warn\"><strong>This sign-in was requested from a different network than \
         this browser.</strong> If you did not just click “Sign in” in CSL Capture on your \
         own computer, cancel: someone may be trying to get access to your account.</p>"
    } else {
        "<p class=\"warn\">Only continue if <strong>you</strong> just clicked “Sign in” in CSL \
         Capture. Never continue for a link someone sent you.</p>"
    };
    format!(
        "<h1>Sign in to CSL Capture</h1>\
         <p>Make sure this code matches the one shown in the CSL Capture app:</p>\
         <div class=\"code\">{code}</div>\
         <dl><dt>Requested</dt><dd>{when}</dd>\
         <dt>From IP</dt><dd>{ip}</dd>\
         <dt>Client</dt><dd>{client}</dd></dl>\
         {warning}\
         <form method=\"post\" action=\"/auth/steam/start\">\
         <input type=\"hidden\" name=\"user_code\" value=\"{code}\">\
         <input type=\"hidden\" name=\"confirm\" value=\"1\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\
         <button type=\"submit\">Continue with Steam</button></form>\
         <form method=\"post\" action=\"/auth/steam/deny\">\
         <input type=\"hidden\" name=\"user_code\" value=\"{code}\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\
         <button type=\"submit\" class=\"sec\">Cancel</button></form>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_style_vector() {
        // RFC 4231 test case 2 uses a short key; check our 32-byte-key path against a
        // reference computed independently (python: hmac.new(b'\x0b'*32, b'Hi There', sha256)).
        let mac = hmac_sha256(&[0x0b; 32], b"Hi There");
        assert_eq!(
            hex::encode(mac),
            "198a607eb44bfbc69903a0f1cf2bbdc5ba0aa3f3d9ae3c1c7a3b1696a0b68cf7"
        );
    }

    #[test]
    fn csrf_tokens_bind_code_and_cookie() {
        let k = [3u8; 32];
        let t = csrf_token(&k, "ABCD-EFGH", "cookie1");
        assert!(csrf_valid(&k, "ABCD-EFGH", "cookie1", &t));
        assert!(!csrf_valid(&k, "ABCD-EFGJ", "cookie1", &t));
        assert!(!csrf_valid(&k, "ABCD-EFGH", "cookie2", &t));
        assert!(!csrf_valid(&[4u8; 32], "ABCD-EFGH", "cookie1", &t));
        assert!(!csrf_valid(&k, "ABCD-EFGH", "cookie1", ""));
    }

    #[test]
    fn cookie_parsing_and_attributes() {
        let mut h = HeaderMap::new();
        h.insert(
            COOKIE,
            HeaderValue::from_static("a=1; __Host-csl_login=xyz ; b=2"),
        );
        assert_eq!(cookie(&h, LOGIN_COOKIE).as_deref(), Some("xyz"));
        assert_eq!(cookie(&h, CSRF_COOKIE), None);
        let c = login_cookie("tok");
        let s = c.to_str().unwrap();
        for attr in [
            "__Host-csl_login=tok",
            "Path=/",
            "Secure",
            "HttpOnly",
            "SameSite=Lax",
        ] {
            assert!(s.contains(attr), "{s}");
        }
        assert!(!s.contains("Domain"), "__Host- cookies must not set Domain");
        assert!(clear_login_cookie().to_str().unwrap().contains("Max-Age=0"));
    }

    #[test]
    fn origin_checks() {
        let base = "https://api.example.com";
        let mut h = HeaderMap::new();
        assert!(same_origin(&h, base));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://api.example.com"),
        );
        assert!(same_origin(&h, base));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!same_origin(&h, base));
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!same_origin(&h, base));
    }

    #[test]
    fn confirmation_page_escapes_and_warns() {
        let body = confirmation_body(&RequestInfo {
            code: "ABCD-EFGH",
            created_at: 0,
            now: 125_000,
            requester_ip: Some("203.0.113.5"),
            requester_user_agent: Some("<script>alert(1)</script>"),
            different_network: true,
            csrf: "tok",
        });
        assert!(!body.contains("<script>"));
        assert!(body.contains("2 minutes ago"));
        assert!(body.contains("different network"));
        assert!(body.contains("method=\"post\""));
    }
}
