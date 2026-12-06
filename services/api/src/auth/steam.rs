//! Steam OpenID 2.0 relying-party logic.
//!
//! Login = `checkid_setup` redirect to Steam, then the browser returns to our callback with a
//! signed assertion. We never trust the assertion by itself: it is verified **server-side**
//! by POSTing every `openid.*` parameter back to Steam with `openid.mode=check_authentication`
//! and requiring `is_valid:true`. Additionally we check (before and independent of Steam):
//! `openid.ns`, `openid.mode`, `openid.op_endpoint`, `openid.return_to` (exact match with the
//! URL we generated for this login attempt), the signed-field list, `claimed_id`/`identity`
//! shape (`^https://steamcommunity.com/openid/id/(\d{17})$`), the response nonce age and that
//! the nonce was never seen before (replay protection).

use crate::state::{AppState, now_ms};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub const OPENID_NS: &str = "http://specs.openid.net/auth/2.0";
const IDENTIFIER_SELECT: &str = "http://specs.openid.net/auth/2.0/identifier_select";
/// Maximum accepted age/skew of `openid.response_nonce`.
const NONCE_MAX_SKEW_S: i64 = 600;

static CLAIMED_ID: LazyLock<Regex> = LazyLock::new(|| {
    // INVARIANT: constant, valid pattern.
    Regex::new(r"^https://steamcommunity\.com/openid/id/(\d{17})$").expect("claimed id regex")
});

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("invalid assertion: {0}")]
    Invalid(&'static str),
    #[error("replayed nonce")]
    Replay,
    #[error("steam rejected the assertion")]
    Rejected,
    #[error("could not reach steam: {0}")]
    Upstream(String),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

pub fn parse_claimed_id(claimed: &str) -> Option<u64> {
    let caps = CLAIMED_ID.captures(claimed)?;
    let id: u64 = caps.get(1)?.as_str().parse().ok()?;
    // Must fit a signed bigint column (all real SteamID64s do).
    (id <= i64::MAX as u64).then_some(id)
}

/// The URL Steam sends the user back to; binds the assertion to one login attempt.
pub fn return_to_url(public_base_url: &str, user_code: &str, state: &str) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("user_code", user_code)
        .append_pair("state", state)
        .finish();
    format!("{public_base_url}/auth/steam/callback?{q}")
}

/// `checkid_setup` redirect target.
pub fn build_checkid_url(endpoint: &str, public_base_url: &str, return_to: &str) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("openid.ns", OPENID_NS)
        .append_pair("openid.mode", "checkid_setup")
        .append_pair("openid.return_to", return_to)
        .append_pair("openid.realm", &format!("{public_base_url}/"))
        .append_pair("openid.identity", IDENTIFIER_SELECT)
        .append_pair("openid.claimed_id", IDENTIFIER_SELECT)
        .finish();
    format!("{endpoint}?{q}")
}

/// Verify an OpenID positive assertion and return the authenticated SteamID64.
pub async fn verify_assertion(
    state: &AppState,
    params: &HashMap<String, String>,
    expected_return_to: &str,
) -> Result<u64, VerifyError> {
    let get = |k: &str| params.get(k).map(String::as_str);

    if get("openid.ns") != Some(OPENID_NS) {
        return Err(VerifyError::Invalid("openid.ns"));
    }
    if get("openid.mode") != Some("id_res") {
        return Err(VerifyError::Invalid("openid.mode"));
    }
    if get("openid.op_endpoint") != Some(state.cfg.steam_openid_endpoint.as_str()) {
        return Err(VerifyError::Invalid("openid.op_endpoint"));
    }
    if get("openid.return_to") != Some(expected_return_to) {
        return Err(VerifyError::Invalid("openid.return_to"));
    }
    let claimed = get("openid.claimed_id").ok_or(VerifyError::Invalid("openid.claimed_id"))?;
    let steam_id = parse_claimed_id(claimed).ok_or(VerifyError::Invalid("openid.claimed_id"))?;
    if get("openid.identity") != Some(claimed) {
        return Err(VerifyError::Invalid("openid.identity"));
    }
    let signed = get("openid.signed").ok_or(VerifyError::Invalid("openid.signed"))?;
    let signed: Vec<&str> = signed.split(',').collect();
    for required in [
        "op_endpoint",
        "claimed_id",
        "identity",
        "return_to",
        "response_nonce",
        "assoc_handle",
    ] {
        if !signed.contains(&required) {
            return Err(VerifyError::Invalid("openid.signed"));
        }
    }
    if get("openid.sig").is_none() || get("openid.assoc_handle").is_none() {
        return Err(VerifyError::Invalid("openid.sig"));
    }
    let nonce = get("openid.response_nonce").ok_or(VerifyError::Invalid("response_nonce"))?;
    let nonce_time = parse_nonce_time(nonce).ok_or(VerifyError::Invalid("response_nonce"))?;
    if (now_ms() / 1000 - nonce_time).abs() > NONCE_MAX_SKEW_S {
        return Err(VerifyError::Invalid("response_nonce expired"));
    }

    // Cheap pre-check (no insert yet): a nonce we already accepted is a replay.
    let seen: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM steam_nonces WHERE nonce = $1)")
            .bind(nonce)
            .fetch_one(&state.db)
            .await?;
    if seen {
        return Err(VerifyError::Replay);
    }

    // Server-side verification with Steam.
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in params {
            if k.starts_with("openid.") && k != "openid.mode" {
                form.append_pair(k, v);
            }
        }
        form.append_pair("openid.mode", "check_authentication");
        form.finish()
    };
    let resp = state
        .http
        .post(&state.cfg.steam_openid_endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| VerifyError::Upstream(e.without_url().to_string()))?;
    if !resp.status().is_success() {
        return Err(VerifyError::Upstream(format!("status {}", resp.status())));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| VerifyError::Upstream(e.without_url().to_string()))?;
    let valid = text
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("is_valid:true"));
    if !valid {
        return Err(VerifyError::Rejected);
    }
    // Replay protection: a nonce may be accepted exactly once. Recorded only after Steam
    // confirmed the assertion (SEC-024), so rejected assertions do not fill the table; the
    // unique insert still settles concurrent submissions of the same assertion.
    let inserted = sqlx::query(
        "INSERT INTO steam_nonces (nonce, seen_at) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(nonce)
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(VerifyError::Replay);
    }
    Ok(steam_id)
}

/// Parse the timestamp prefix of an OpenID nonce (`YYYY-MM-DDThh:mm:ssZ<unique>`) to Unix seconds.
pub fn parse_nonce_time(nonce: &str) -> Option<i64> {
    let b = nonce.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| nonce.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Steam Web API profile (display name, avatar). `None` when no key is configured or the
/// lookup fails (login must not depend on the Web API being up).
pub async fn fetch_profile(state: &AppState, steam_id: u64) -> Option<(String, Option<String>)> {
    let key = state.cfg.steam_api_key.as_deref()?;
    let url = format!(
        "{}/ISteamUser/GetPlayerSummaries/v0002/",
        state.cfg.steam_api_base_url
    );
    let resp = state
        .http
        .get(url)
        .query(&[("key", key), ("steamids", &steam_id.to_string())])
        .send()
        .await
        // the request URL contains the API key: never log it
        .map_err(|e| tracing::warn!(error = %e.without_url(), "steam profile lookup failed"))
        .ok()?;
    if !resp.status().is_success() {
        tracing::warn!(status = %resp.status(), "steam profile lookup failed");
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    let p = v.pointer("/response/players/0")?;
    let name = p.get("personaname")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let name: String = name.chars().take(64).collect();
    let avatar = p
        .get("avatarfull")
        .and_then(|a| a.as_str())
        .filter(|a| a.starts_with("https://"))
        .map(str::to_owned);
    Some((name, avatar))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claimed_id_validation() {
        assert_eq!(
            parse_claimed_id("https://steamcommunity.com/openid/id/76561198000000001"),
            Some(76561198000000001)
        );
        for bad in [
            "http://steamcommunity.com/openid/id/76561198000000001",
            "https://steamcommunity.com/openid/id/7656119800000000",
            "https://steamcommunity.com/openid/id/765611980000000011",
            "https://steamcommunity.com/openid/id/76561198000000001/",
            "https://steamcommunity.com.evil.com/openid/id/76561198000000001",
            "https://evil.com/?https://steamcommunity.com/openid/id/76561198000000001",
            "https://steamcommunity.com/openid/id/7656119800000000a",
            "",
        ] {
            assert_eq!(parse_claimed_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn nonce_time_parsing() {
        assert_eq!(parse_nonce_time("1970-01-01T00:00:00Zabc"), Some(0));
        assert_eq!(
            parse_nonce_time("2023-11-14T22:13:20Zxyz"),
            Some(1_700_000_000)
        );
        assert_eq!(
            parse_nonce_time("2024-02-29T12:00:00Z"),
            Some(1_709_208_000)
        );
        assert_eq!(parse_nonce_time("garbage"), None);
        assert_eq!(parse_nonce_time("2023-13-14T22:13:20Z"), None);
    }

    #[test]
    fn checkid_url_has_required_params() {
        let u = build_checkid_url(
            "https://steamcommunity.com/openid/login",
            "https://api.example.com",
            "https://api.example.com/auth/steam/callback?user_code=A&state=B",
        );
        let parsed = url::Url::parse(&u).unwrap();
        let q: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["openid.mode"], "checkid_setup");
        assert_eq!(q["openid.realm"], "https://api.example.com/");
        assert_eq!(q["openid.ns"], OPENID_NS);
        assert!(q["openid.return_to"].starts_with(&q["openid.realm"]));
    }
}
