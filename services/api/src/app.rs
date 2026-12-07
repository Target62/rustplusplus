//! Router assembly and middleware stack.

use crate::error::ApiErr;
use crate::state::{AppState, now_ms};
use crate::{account, admin, auth, clips, monitoring, realtime, telemetry, uploads};
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use csl_contracts::api::ServerTime;
use serde_json::json;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

async fn ready(axum::extract::State(state): axum::extract::State<AppState>) -> Response {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        // ADR-0018 (RE-10): in `postgres` mode readiness also follows the listener's heartbeat
        // echo, but only a fault local to this instance (the status is never installed in
        // `single` mode, where this stays today's check).
        Ok(_) => match state.cluster() {
            Some(c) if !c.ready().await => (
                StatusCode::SERVICE_UNAVAILABLE,
                [(axum::http::header::RETRY_AFTER, "5")],
                Json(json!({ "code": "unavailable", "message": "cluster bus unavailable" })),
            )
                .into_response(),
            _ => Json(json!({ "status": "ok" })).into_response(),
        },
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(axum::http::header::RETRY_AFTER, "5")],
            Json(json!({ "code": "unavailable", "message": "database unavailable" })),
        )
            .into_response(),
    }
}

async fn time() -> Json<ServerTime> {
    Json(ServerTime {
        server_time_ms: now_ms(),
    })
}

async fn not_found() -> ApiErr {
    ApiErr::not_found("no such route")
}

async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({ "code": "method_not_allowed", "message": "method not allowed" })),
    )
        .into_response()
}

/// `Strict-Transport-Security` value sent when `CSL_TLS_TERMINATED_UPSTREAM` is set.
pub const HSTS: &str = "max-age=31536000; includeSubDomains";

/// How a route authenticates, for the ADR-0016 route sweep (`tests/t246_monitoring.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAccess {
    /// No credential is read (health, device flow, Steam browser pages, token-in-body refresh).
    Open,
    /// A server-to-server secret, never a user bearer (`/v1/telemetry/batch`).
    ServerSecret,
    /// `AuthUser` / `RequireEditor` / `RequireAdmin`: refuses a monitoring credential with 403.
    Bearer,
    /// The realtime upgrade: authenticates through `authenticate_token`, so 403 as well.
    Realtime,
    /// `RequireMonitor`: accepts a monitoring credential (and an admin access token).
    Monitor,
}

/// One `(method, path)` of [`router`].
#[derive(Debug, Clone, Copy)]
pub struct RouteSpec {
    pub method: &'static str,
    pub path: &'static str,
    pub access: RouteAccess,
}

const fn r(method: &'static str, path: &'static str, access: RouteAccess) -> RouteSpec {
    RouteSpec {
        method,
        path,
        access,
    }
}

use RouteAccess::{Bearer, Monitor, Open, Realtime, ServerSecret};

/// Every `(method, path)` registered in [`router`] and how it authenticates. A route added to
/// `router` without an entry here fails `tests/t246_monitoring.rs` (it compares this table with
/// the router source), so no route can silently accept a monitoring credential (ADR-0016).
pub const ROUTES: &[RouteSpec] = &[
    r("GET", "/health", Open),
    r("GET", "/health/ready", Open),
    r("GET", "/v1/time", Open),
    r("POST", "/v1/auth/device", Open),
    r("POST", "/v1/auth/device/token", Open),
    r("POST", "/v1/auth/refresh", Open),
    r("POST", "/v1/auth/logout", Bearer),
    r("GET", "/v1/me", Bearer),
    r("DELETE", "/v1/me", Bearer),
    r("GET", "/v1/me/export", Bearer),
    r("GET", "/auth/steam/start", Open),
    r("POST", "/auth/steam/start", Open),
    r("GET", "/auth/steam/deny", Open),
    r("POST", "/auth/steam/deny", Open),
    r("GET", "/auth/steam/callback", Open),
    r("POST", "/v1/clips", Bearer),
    r("GET", "/v1/clips", Bearer),
    r("GET", "/v1/clips/{id}", Bearer),
    r("DELETE", "/v1/clips/{id}", Bearer),
    r("POST", "/v1/clips/{id}/upload", Bearer),
    r("POST", "/v1/clips/{id}/thumbnail", Bearer),
    r("POST", "/v1/clips/{id}/thumbnail/complete", Bearer),
    r("POST", "/v1/uploads/{id}/parts", Bearer),
    r("POST", "/v1/uploads/{id}/complete", Bearer),
    r("DELETE", "/v1/uploads/{id}", Bearer),
    r("GET", "/v1/realtime", Realtime),
    r("GET", "/v1/matches/live", Bearer),
    r("POST", "/v1/telemetry/batch", ServerSecret),
    r("GET", "/v1/admin/highlights", Bearer),
    r("GET", "/v1/admin/clips/{id}", Bearer),
    r("GET", "/v1/admin/clips/{id}/download", Bearer),
    r("POST", "/v1/admin/clips/{id}/review", Bearer),
    r("POST", "/v1/admin/clips/{id}/assign", Bearer),
    r("GET", "/v1/admin/collections", Bearer),
    r("POST", "/v1/admin/collections", Bearer),
    r("GET", "/v1/admin/collections/{id}", Bearer),
    r("PATCH", "/v1/admin/collections/{id}", Bearer),
    r("DELETE", "/v1/admin/collections/{id}", Bearer),
    r("POST", "/v1/admin/collections/{id}/items", Bearer),
    r("PUT", "/v1/admin/collections/{id}/items", Bearer),
    r(
        "DELETE",
        "/v1/admin/collections/{id}/items/{clip_id}",
        Bearer,
    ),
    r("GET", "/v1/admin/storage", Bearer),
    r("GET", "/v1/admin/stats/telemetry", Bearer),
    r("GET", "/v1/admin/servers", Bearer),
    r("POST", "/v1/admin/servers", Bearer),
    r("POST", "/v1/admin/servers/{id}/rotate", Bearer),
    r("DELETE", "/v1/admin/servers/{id}", Bearer),
    r("GET", "/v1/admin/users", Bearer),
    r("GET", "/v1/admin/users/{id}/roles", Bearer),
    r("POST", "/v1/admin/users/{id}/roles", Bearer),
    r("GET", "/v1/admin/monitoring-credentials", Bearer),
    r("POST", "/v1/admin/monitoring-credentials", Bearer),
    r("DELETE", "/v1/admin/monitoring-credentials/{id}", Bearer),
    r("GET", "/v1/monitor/storage", Monitor),
    r("GET", "/v1/monitor/telemetry", Monitor),
    r("GET", "/v1/admin/tournaments", Bearer),
    r("GET", "/v1/admin/matches", Bearer),
];

/// RFC 6749 §5.1 / ADR-0017 D17-11: responses that carry (or may carry) a credential must not
/// be cached. Wraps a route so every response, errors included, has these headers.
fn no_store<S: Clone + Send + Sync + 'static>(
    route: axum::routing::MethodRouter<S, std::convert::Infallible>,
) -> axum::routing::MethodRouter<S, std::convert::Infallible> {
    route
        .layer::<_, std::convert::Infallible>(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer::<_, std::convert::Infallible>(SetResponseHeaderLayer::overriding(
            header::PRAGMA,
            HeaderValue::from_static("no-cache"),
        ))
}

pub fn router(state: AppState) -> Router {
    let cfg = &state.cfg;
    let mut app = Router::new()
        .route("/health", get(health))
        .route("/health/ready", get(ready))
        .route("/v1/time", get(time))
        // auth
        .route(
            "/v1/auth/device",
            no_store(post(auth::routes::device_start)),
        )
        .route(
            "/v1/auth/device/token",
            no_store(post(auth::routes::device_token)),
        )
        .route("/v1/auth/refresh", no_store(post(auth::routes::refresh)))
        .route("/v1/auth/logout", post(auth::routes::logout))
        .route("/v1/me", get(auth::routes::me).delete(account::delete))
        .route("/v1/me/export", get(account::export))
        // SEC-001/SEC-012: GET only renders the confirmation page; confirm/deny are CSRF-checked
        // POSTs.
        .route(
            "/auth/steam/start",
            get(auth::routes::steam_start).post(auth::routes::steam_confirm),
        )
        .route(
            "/auth/steam/deny",
            get(auth::routes::steam_start).post(auth::routes::steam_deny),
        )
        .route("/auth/steam/callback", get(auth::routes::steam_callback))
        // clips & uploads
        .route("/v1/clips", post(clips::register).get(clips::list))
        .route("/v1/clips/{id}", get(clips::get).delete(clips::delete))
        .route("/v1/clips/{id}/upload", post(uploads::create))
        .route("/v1/clips/{id}/thumbnail", post(clips::thumbnail_upload))
        .route(
            "/v1/clips/{id}/thumbnail/complete",
            post(clips::thumbnail_complete),
        )
        .route("/v1/uploads/{id}/parts", post(uploads::presign))
        .route("/v1/uploads/{id}/complete", post(uploads::complete))
        .route("/v1/uploads/{id}", delete(uploads::abort))
        // realtime & telemetry
        .route("/v1/realtime", get(realtime::ws_handler))
        .route("/v1/matches/live", get(realtime::matches_live))
        .route("/v1/telemetry/batch", post(telemetry::ingest))
        // admin
        .route("/v1/admin/highlights", get(admin::queue))
        .route("/v1/admin/clips/{id}", get(admin::clip_get))
        .route("/v1/admin/clips/{id}/download", get(admin::download))
        .route("/v1/admin/clips/{id}/review", post(admin::review))
        .route("/v1/admin/clips/{id}/assign", post(admin::assign))
        .route(
            "/v1/admin/collections",
            get(admin::collections_list).post(admin::collection_create),
        )
        .route(
            "/v1/admin/collections/{id}",
            get(admin::collection_get)
                .patch(admin::collection_update)
                .delete(admin::collection_delete),
        )
        .route(
            "/v1/admin/collections/{id}/items",
            post(admin::collection_add_item).put(admin::collection_reorder),
        )
        .route(
            "/v1/admin/collections/{id}/items/{clip_id}",
            delete(admin::collection_remove_item),
        )
        .route("/v1/admin/storage", get(admin::storage))
        .route("/v1/admin/stats/telemetry", get(admin::telemetry_stats))
        .route(
            "/v1/admin/servers",
            no_store(get(admin::servers_list).post(admin::servers_register)),
        )
        .route(
            "/v1/admin/servers/{id}/rotate",
            no_store(post(admin::servers_rotate)),
        )
        .route("/v1/admin/servers/{id}", delete(admin::servers_deactivate))
        .route("/v1/admin/users", get(admin::users_list))
        .route(
            "/v1/admin/users/{id}/roles",
            get(admin::user_roles_get).post(admin::user_roles_set),
        )
        .route(
            "/v1/admin/monitoring-credentials",
            no_store(get(monitoring::list).post(monitoring::create)),
        )
        .route(
            "/v1/admin/monitoring-credentials/{id}",
            delete(monitoring::revoke),
        )
        // ADR-0016: the only routes a monitoring credential can read (aggregate health only)
        .route("/v1/monitor/storage", get(monitoring::storage))
        .route("/v1/monitor/telemetry", get(monitoring::telemetry))
        .route("/v1/admin/tournaments", get(admin::tournaments))
        .route("/v1/admin/matches", get(admin::matches))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(DefaultBodyLimit::max(cfg.json_body_limit));

    // Admin SPA (`CSL_ADMIN_DIR`) under /admin; outside the API body-limit/CORS layers.
    if let Some(dir) = &cfg.admin_dir {
        app = app.merge(crate::spa::router(dir));
    }

    let origins: Vec<HeaderValue> = cfg
        .admin_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    if !origins.is_empty() {
        app = app.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(origins))
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PUT,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
                .max_age(std::time::Duration::from_secs(600)),
        );
    }

    // F-25 / SEC-030: HSTS only when TLS terminates at a proxy/edge in front of us (the API
    // itself speaks plain HTTP); never on a plain-HTTP deployment.
    if cfg.tls_terminated_upstream {
        app = app.layer(SetResponseHeaderLayer::if_not_present(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static(HSTS),
        ));
    }

    app.layer(SetResponseHeaderLayer::if_not_present(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ))
    .layer(SetResponseHeaderLayer::if_not_present(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    ))
    .layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        cfg.request_timeout,
    ))
    .layer(
        // Log method + path only: query strings can carry `access_token` (WebSocket) and
        // OpenID assertions, headers carry bearer tokens.
        TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
            tracing::info_span!("http", method = %req.method(), path = %req.uri().path())
        }),
    )
    .with_state(state)
}
