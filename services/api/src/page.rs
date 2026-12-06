//! Cursor pagination helpers. Cursors are opaque base64url strings `"<key>|<uuid>"`.

use crate::error::{ApiErr, ApiResult};
use base64::Engine;
use uuid::Uuid;

pub const DEFAULT_LIMIT: u32 = csl_contracts::api::DEFAULT_PAGE_LIMIT;
pub const MAX_LIMIT: u32 = csl_contracts::api::MAX_PAGE_LIMIT;

pub fn limit(requested: Option<u32>) -> i64 {
    i64::from(requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))
}

pub fn encode(key: &str, id: Uuid) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{key}|{id}"))
}

pub fn decode(cursor: &str) -> ApiResult<(String, Uuid)> {
    let bad = || ApiErr::validation("invalid cursor");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| bad())?;
    let s = String::from_utf8(raw).map_err(|_| bad())?;
    let (k, id) = s.rsplit_once('|').ok_or_else(bad)?;
    Ok((k.to_owned(), Uuid::parse_str(id).map_err(|_| bad())?))
}

/// Decode a cursor whose key is an `i64`.
pub fn decode_i64(cursor: Option<&str>) -> ApiResult<(Option<i64>, Option<Uuid>)> {
    match cursor {
        None => Ok((None, None)),
        Some(c) => {
            let (k, id) = decode(c)?;
            let k = k
                .parse::<i64>()
                .map_err(|_| ApiErr::validation("invalid cursor"))?;
            Ok((Some(k), Some(id)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trip() {
        let id = Uuid::now_v7();
        let c = encode("1234", id);
        assert_eq!(decode(&c).unwrap(), ("1234".to_owned(), id));
        assert!(decode("!!").is_err());
        assert!(decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("nobar")).is_err());
        assert_eq!(decode_i64(None).unwrap(), (None, None));
        assert_eq!(limit(Some(0)), 1);
        assert_eq!(limit(Some(9999)), 200);
        assert_eq!(limit(None), 50);
    }
}
