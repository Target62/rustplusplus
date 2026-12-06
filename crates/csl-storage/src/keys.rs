//! Object key scheme and validation.
//!
//! Clips live at `clips/{user_id}/{clip_id}.mp4`. Reviewed/approved material is copied or moved
//! by the backend to the `approved/` prefix, which the lifecycle rules never expire
//! (see `infra/terraform/r2`).

use csl_contracts::ids::{ClipId, UserId};

use crate::StorageError;

/// Prefix of freshly uploaded (unreviewed) clips; lifecycle expiry applies here.
pub const CLIPS_PREFIX: &str = "clips/";
/// Prefix of approved clips; never expired automatically.
pub const APPROVED_PREFIX: &str = "approved/";
/// Prefix of clip thumbnails (small JPEGs uploaded by the owner, <= 512 KiB).
pub const THUMBS_PREFIX: &str = "thumbs/";
/// Maximum S3 key length in bytes.
pub const MAX_KEY_BYTES: usize = 1024;

/// `clips/{user_id}/{clip_id}.mp4`
pub fn clip_object_key(user: &UserId, clip: &ClipId) -> String {
    format!("{CLIPS_PREFIX}{user}/{clip}.mp4")
}

/// `approved/{user_id}/{clip_id}.mp4`
pub fn approved_object_key(user: &UserId, clip: &ClipId) -> String {
    format!("{APPROVED_PREFIX}{user}/{clip}.mp4")
}

/// `thumbs/{user_id}/{clip_id}.jpg`
pub fn thumbnail_object_key(user: &UserId, clip: &ClipId) -> String {
    format!("{THUMBS_PREFIX}{user}/{clip}.jpg")
}

/// Inverse of [`clip_object_key`]; `None` if `key` does not follow the scheme.
pub fn parse_clip_key(key: &str) -> Option<(UserId, ClipId)> {
    let rest = key.strip_prefix(CLIPS_PREFIX)?;
    let (user, file) = rest.split_once('/')?;
    let clip = file.strip_suffix(".mp4")?;
    let user: UserId = user.parse().ok()?;
    let clip: ClipId = clip.parse().ok()?;
    // Reject non-canonical spellings (uppercase, braces, urn:) so keys stay unique per clip.
    (clip_object_key(&user, &clip) == key).then_some((user, clip))
}

/// Validate any object key handed to the store: no traversal, no control characters, bounded.
pub fn validate_object_key(key: &str) -> Result<(), StorageError> {
    let bad = |why: &str| {
        Err(StorageError::InvalidRequest(format!(
            "invalid object key: {why}"
        )))
    };
    if key.is_empty() {
        return bad("empty");
    }
    if key.len() > MAX_KEY_BYTES {
        return bad("longer than 1024 bytes");
    }
    if key.starts_with('/') || key.ends_with('/') {
        return bad("leading or trailing slash");
    }
    if key.chars().any(|c| c.is_control() || c == '\\') {
        return bad("control or backslash character");
    }
    if key
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return bad("empty, '.' or '..' path segment");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_key_round_trip() {
        let (u, c) = (UserId::new(), ClipId::new());
        let key = clip_object_key(&u, &c);
        assert!(key.starts_with("clips/") && key.ends_with(".mp4"));
        validate_object_key(&key).unwrap();
        assert_eq!(parse_clip_key(&key), Some((u, c)));
        assert!(approved_object_key(&u, &c).starts_with("approved/"));
    }

    #[test]
    fn parse_rejects_garbage() {
        assert_eq!(parse_clip_key("clips/x/y.mp4"), None);
        assert_eq!(parse_clip_key("other/a/b.mp4"), None);
        let (u, c) = (UserId::new(), ClipId::new());
        assert_eq!(parse_clip_key(&format!("clips/{u}/{c}.mov")), None);
        assert_eq!(
            parse_clip_key(&format!("clips/{}/{c}.mp4", u.to_string().to_uppercase())),
            None
        );
    }

    #[test]
    fn validation() {
        for bad in ["", "/a", "a/", "a//b", "a/../b", "./a", "a\\b", "a\nb"] {
            assert!(validate_object_key(bad).is_err(), "{bad:?}");
        }
        assert!(validate_object_key(&"a".repeat(1025)).is_err());
        assert!(validate_object_key("clips/u/c.mp4").is_ok());
    }
}
