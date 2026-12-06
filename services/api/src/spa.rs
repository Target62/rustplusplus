//! Static admin SPA under `/admin` (served from `CSL_ADMIN_DIR`, i.e. `apps/admin/dist`).
//!
//! * `/admin/assets/<hash>.<ext>`: served from `<dir>/assets`, `Cache-Control: public,
//!   max-age=31536000, immutable`; a missing asset is a real **404** (never `index.html`).
//! * Any other path without a file extension (`/admin`, `/admin/`, `/admin/clips/<id>`):
//!   `index.html` (SPA deep links), `Cache-Control: no-cache`. Existing top-level files
//!   (`favicon.svg`, ...) are served as files; a missing path *with* an extension is a 404.
//! * Security headers on every `/admin` response: a strict `Content-Security-Policy` (the
//!   AGENT-09 policy as a header, which adds `frame-ancestors 'none'` that a `<meta>` CSP cannot
//!   carry), `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`. (`X-Frame-Options:
//!   DENY` is applied to all responses by [`crate::app::router`].)
//!
//! Same-origin deployment: the SPA talks to `/v1/...` on the same origin, so `connect-src 'self'`
//! suffices and no CORS entry is needed.

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower_http::services::ServeDir;

/// `Content-Security-Policy` of the admin SPA (AGENT-09 report + `frame-ancestors`).
/// `media-src https:` because the presigned download host is deployment specific.
pub const ADMIN_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
style-src-attr 'unsafe-inline'; img-src 'self' data: https:; font-src 'self'; \
connect-src 'self'; media-src 'self' https: blob:; base-uri 'none'; form-action 'none'; \
object-src 'none'; frame-ancestors 'none'";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Router serving the SPA at `/admin` from `dist` (which must contain `index.html`).
pub fn router<S>(dist: &Path) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let index = Arc::new(dist.join("index.html"));
    let assets = ServeDir::new(dist.join("assets")).append_index_html_on_directories(false);
    let shell = ServeDir::new(dist)
        .append_index_html_on_directories(false)
        .fallback(Router::new().fallback(spa_fallback).with_state(index));
    Router::new()
        .nest_service("/admin/assets", assets)
        .nest_service("/admin", shell)
        .layer(middleware::from_fn(headers))
}

/// Deep links -> `index.html`; unknown files (anything with an extension) -> 404.
async fn spa_fallback(State(index): State<Arc<PathBuf>>, method: Method, uri: Uri) -> Response {
    let last = uri.path().rsplit('/').next().unwrap_or_default();
    if !matches!(method, Method::GET | Method::HEAD) || last.contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(index.as_path()).await {
        Ok(bytes) => {
            let mut r = Response::new(Body::from(if method == Method::HEAD {
                Vec::new()
            } else {
                bytes
            }));
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            r
        }
        Err(e) => {
            tracing::error!(error = %e, path = %index.display(), "admin index.html unreadable");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn headers(req: Request, next: Next) -> Response {
    let hashed = req.uri().path().starts_with("/admin/assets/");
    let mut res = next.run(req).await;
    let ok = res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED;
    let h = res.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(match (ok, hashed) {
            (true, true) => IMMUTABLE,
            (true, false) => "no-cache",
            (false, _) => "no-store",
        }),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(ADMIN_CSP),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}
