//! TEST ONLY: a fake Steam OpenID 2.0 provider + Steam Web API, so the full device-code sign-in
//! (browser confirmation, CSRF, `checkid_setup` redirect, assertion, server-side
//! `check_authentication`, profile lookup) runs offline against the real `csl-api` binary.
//!
//! The "browser" proves who it is to this provider with a `steamLoginSecure=<steamid>` cookie
//! (standing in for a Steam session). Assertions carry a MAC over the signed fields that only
//! this provider can produce; `check_authentication` re-verifies it and accepts every nonce once,
//! like Steam. Nothing here is compiled into any product crate.

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const OPENID_NS: &str = "http://specs.openid.net/auth/2.0";
const IDENTIFIER_SELECT: &str = "http://specs.openid.net/auth/2.0/identifier_select";
const SIGNED: &str = "signed,op_endpoint,claimed_id,identity,return_to,response_nonce,assoc_handle";
pub const API_KEY: &str = "qa-dummy-steam-key";

pub struct FakeSteam {
    pub addr: SocketAddr,
    pub state: Arc<OpState>,
}

pub struct OpState {
    key: [u8; 32],
    endpoint: Mutex<String>,
    used_nonces: Mutex<HashSet<String>>,
    pub logins: AtomicU32,
    pub check_calls: AtomicU32,
    pub check_valid: AtomicU32,
}

fn mac(key: &[u8; 32], fields: &[(&str, &str)]) -> String {
    let mut h = Sha256::new();
    h.update(key);
    for (k, v) in fields {
        h.update(k.as_bytes());
        h.update(b":");
        h.update(v.as_bytes());
        h.update(b"\n");
    }
    hex::encode(h.finalize())
}

fn signed_fields(get: impl Fn(&str) -> Option<String>) -> Option<Vec<(String, String)>> {
    let list = get("openid.signed")?;
    list.split(',')
        .map(|f| get(&format!("openid.{f}")).map(|v| (f.to_owned(), v)))
        .collect()
}

/// `YYYY-MM-DDThh:mm:ssZ<unique>` as Steam produces.
pub fn nonce_at(unix_s: i64) -> String {
    let days = unix_s.div_euclid(86_400);
    let secs = unix_s.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z{}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        uuid::Uuid::new_v4().simple()
    )
}

fn browser_steam_id(headers: &HeaderMap) -> Option<u64> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == "steamLoginSecure")
        .and_then(|(_, v)| v.parse().ok())
}

/// `GET /openid/login?openid.mode=checkid_setup...`: "the user signs in on Steam" and is sent
/// back to `return_to` with a positive assertion.
async fn checkid(
    State(op): State<Arc<OpState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| q.get(k).map(String::as_str);
    if get("openid.mode") != Some("checkid_setup")
        || get("openid.ns") != Some(OPENID_NS)
        || get("openid.identity") != Some(IDENTIFIER_SELECT)
        || get("openid.claimed_id") != Some(IDENTIFIER_SELECT)
    {
        return (StatusCode::BAD_REQUEST, "bad checkid_setup").into_response();
    }
    let (Some(return_to), Some(realm)) = (get("openid.return_to"), get("openid.realm")) else {
        return (StatusCode::BAD_REQUEST, "missing return_to/realm").into_response();
    };
    if !return_to.starts_with(realm) {
        return (StatusCode::BAD_REQUEST, "return_to outside realm").into_response();
    }
    let Some(steam_id) = browser_steam_id(&headers) else {
        return (StatusCode::UNAUTHORIZED, "not signed in to steam").into_response();
    };
    op.logins.fetch_add(1, Ordering::SeqCst);
    let claimed = format!("https://steamcommunity.com/openid/id/{steam_id}");
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
    .unwrap_or(0);
    let endpoint = op.endpoint.lock().expect("lock").clone();
    let nonce = nonce_at(now);
    let mut params: Vec<(String, String)> = vec![
        ("openid.ns".into(), OPENID_NS.into()),
        ("openid.mode".into(), "id_res".into()),
        ("openid.op_endpoint".into(), endpoint),
        ("openid.claimed_id".into(), claimed.clone()),
        ("openid.identity".into(), claimed),
        ("openid.return_to".into(), return_to.into()),
        ("openid.response_nonce".into(), nonce),
        ("openid.assoc_handle".into(), "1234567890".into()),
        ("openid.signed".into(), SIGNED.into()),
    ];
    let lookup = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let fields = signed_fields(lookup).expect("all signed fields present");
    let refs: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    params.push(("openid.sig".into(), mac(&op.key, &refs)));
    let Ok(mut url) = url::Url::parse(return_to) else {
        return (StatusCode::BAD_REQUEST, "bad return_to").into_response();
    };
    url.query_pairs_mut().extend_pairs(params.iter());
    (StatusCode::FOUND, [(header::LOCATION, url.to_string())]).into_response()
}

/// `POST /openid/login` with `openid.mode=check_authentication`.
async fn check_authentication(
    State(op): State<Arc<OpState>>,
    Form(form): Form<HashMap<String, String>>,
) -> String {
    op.check_calls.fetch_add(1, Ordering::SeqCst);
    let get = |k: &str| form.get(k).cloned();
    let valid = (|| {
        if get("openid.mode").as_deref() != Some("check_authentication") {
            return false;
        }
        let Some(fields) = signed_fields(get) else {
            return false;
        };
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        if form.get("openid.sig") != Some(&mac(&op.key, &refs)) {
            return false;
        }
        let Some(nonce) = form.get("openid.response_nonce") else {
            return false;
        };
        op.used_nonces.lock().expect("lock").insert(nonce.clone())
    })();
    if valid {
        op.check_valid.fetch_add(1, Ordering::SeqCst);
    }
    format!("ns:{OPENID_NS}\nis_valid:{valid}\n")
}

/// `GET /ISteamUser/GetPlayerSummaries/v0002/?key=&steamids=`
async fn profile(
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if q.get("key").map(String::as_str) != Some(API_KEY) {
        return Err(StatusCode::FORBIDDEN);
    }
    let id = q.get("steamids").cloned().unwrap_or_default();
    let tail = &id[id.len().saturating_sub(4)..];
    Ok(Json(serde_json::json!({ "response": { "players": [{
        "steamid": id,
        "personaname": format!("QA Player {tail}"),
        "avatarfull": "https://avatars.example.invalid/qa.jpg"
    }]}})))
}

impl FakeSteam {
    pub async fn spawn() -> anyhow::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let mut key = [0u8; 32];
        key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        let state = Arc::new(OpState {
            key,
            endpoint: Mutex::new(format!("http://{addr}/openid/login")),
            used_nonces: Mutex::new(HashSet::new()),
            logins: AtomicU32::new(0),
            check_calls: AtomicU32::new(0),
            check_valid: AtomicU32::new(0),
        });
        let app = Router::new()
            .route("/openid/login", get(checkid).post(check_authentication))
            .route("/ISteamUser/GetPlayerSummaries/v0002/", get(profile))
            .with_state(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { addr, state })
    }

    pub fn openid_endpoint(&self) -> String {
        format!("http://{}/openid/login", self.addr)
    }

    pub fn api_base(&self) -> String {
        format!("http://{}", self.addr)
    }
}
