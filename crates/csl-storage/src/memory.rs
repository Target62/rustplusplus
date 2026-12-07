//! **TEST-ONLY** in-memory [`ObjectStore`] (cargo feature `test-util`).
//!
//! Lets dependants unit-test upload flows without an S3 emulator. It mimics R2's multipart rules
//! (part-size equality, 5 MiB minimum unless relaxed) and issues pseudo "presigned" URLs of the
//! form `{base_url}/{key}?uploadId=..&partNumber=..&expires=<unix secs>` that a test HTTP server
//! can accept and forward to [`InMemoryStore::put_part_url`]. Part URLs also carry the signed
//! length (`&length=N`, SEC-006) which `put_part_url` enforces like R2 enforces the signed
//! `content-length`. It must never be used in
//! production code paths.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::keys::validate_object_key;
use crate::plan::{MAX_PART_SIZE, MAX_PARTS, MIN_PART_SIZE, clamp_get_ttl, clamp_part_ttl};
use crate::r2::{response_overrides, validate_content_type};
use crate::{ObjectHead, ObjectStore, PartEtag, PartInfo, StorageError};

#[derive(Debug)]
struct Upload {
    key: String,
    content_type: String,
    parts: BTreeMap<u32, Vec<u8>>,
}

#[derive(Debug, Default)]
struct State {
    uploads: HashMap<String, Upload>,
    objects: HashMap<String, (Vec<u8>, String, SystemTime)>,
}

/// In-memory object store for tests. See the module docs.
#[derive(Debug)]
pub struct InMemoryStore {
    state: Mutex<State>,
    base_url: String,
    min_part_size: u64,
    next_id: AtomicU64,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        Self::new("memory://test")
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn signature_mismatch() -> StorageError {
    StorageError::Backend {
        status: Some(403),
        message: "SignatureDoesNotMatch".into(),
    }
}

/// Mirrors R2 rejecting a body whose length differs from the signed `content-length`.
fn check_signed_length(signed: Option<u64>, actual: usize) -> Result<(), StorageError> {
    match signed {
        Some(n) if u64::try_from(actual).ok() == Some(n) => Ok(()),
        _ => Err(signature_mismatch()),
    }
}

fn etag_of(data: &[u8]) -> String {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    format!("\"{:016x}{:08x}\"", h.finish(), data.len())
}

/// Parsed presigned URL (see module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub key: String,
    pub upload_id: Option<String>,
    pub part_number: Option<u32>,
    pub expires: u64,
    /// Signed body length (part and single-object PUT URLs).
    pub length: Option<u64>,
    /// Signed content type (single-object PUT URLs).
    pub content_type: Option<String>,
}

impl InMemoryStore {
    /// `base_url` is the prefix of generated URLs, e.g. `http://127.0.0.1:4010/blob`.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            state: Mutex::default(),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            min_part_size: MIN_PART_SIZE,
            next_id: AtomicU64::new(1),
        }
    }

    /// Relax the 5 MiB minimum part size so tests can use tiny parts. R2 itself does not allow it.
    #[must_use]
    pub fn with_min_part_size(mut self, bytes: u64) -> Self {
        self.min_part_size = bytes;
        self
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // INVARIANT: no code path panics while holding the lock, so poisoning cannot occur.
        self.state.lock().expect("in-memory store lock poisoned")
    }

    /// Parse a URL produced by `presign_*`, rejecting expired ones.
    pub fn parse_url(&self, url: &str) -> Result<ParsedUrl, StorageError> {
        let rest = url
            .strip_prefix(&self.base_url)
            .and_then(|r| r.strip_prefix('/'))
            .ok_or_else(|| StorageError::InvalidRequest("foreign url".into()))?;
        let (key, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut parsed = ParsedUrl {
            key: key.to_owned(),
            upload_id: None,
            part_number: None,
            expires: 0,
            length: None,
            content_type: None,
        };
        for pair in query.split('&') {
            match pair.split_once('=') {
                Some(("uploadId", v)) => parsed.upload_id = Some(v.to_owned()),
                Some(("partNumber", v)) => parsed.part_number = v.parse().ok(),
                Some(("expires", v)) => parsed.expires = v.parse().unwrap_or(0),
                Some(("length", v)) => parsed.length = v.parse().ok(),
                Some(("ct", v)) => parsed.content_type = Some(v.replace("%2F", "/")),
                _ => {}
            }
        }
        if parsed.expires < unix_now() {
            return Err(StorageError::Backend {
                status: Some(403),
                message: "Request has expired".into(),
            });
        }
        Ok(parsed)
    }

    /// Simulate the PUT of a part to a presigned URL; returns the part's ETag (with quotes).
    pub fn put_part_url(&self, url: &str, body: &[u8]) -> Result<String, StorageError> {
        let p = self.parse_url(url)?;
        let (Some(upload_id), Some(part)) = (p.upload_id, p.part_number) else {
            return Err(StorageError::InvalidRequest("not a part url".into()));
        };
        check_signed_length(p.length, body.len())?;
        self.put_part(&p.key, &upload_id, part, body)
    }

    /// Simulate the PUT of a whole object to a URL from `presign_put` (signed type + length).
    pub fn put_object_url(
        &self,
        url: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<(), StorageError> {
        let p = self.parse_url(url)?;
        if p.upload_id.is_some() || p.content_type.is_none() {
            return Err(StorageError::InvalidRequest("not an object put url".into()));
        }
        check_signed_length(p.length, body.len())?;
        if p.content_type.as_deref() != Some(content_type) {
            return Err(signature_mismatch());
        }
        self.put_object(&p.key, body.to_vec(), content_type);
        Ok(())
    }

    /// Store a part directly.
    pub fn put_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: &[u8],
    ) -> Result<String, StorageError> {
        let mut st = self.state();
        let up = st
            .uploads
            .get_mut(upload_id)
            .filter(|u| u.key == key)
            .ok_or(StorageError::NotFound)?;
        up.parts.insert(part_number, body.to_vec());
        Ok(etag_of(body))
    }

    /// Bytes of a completed object (test assertions).
    pub fn object_bytes(&self, key: &str) -> Option<Vec<u8>> {
        self.state().objects.get(key).map(|(b, _, _)| b.clone())
    }

    /// Bytes served for a presigned GET URL.
    pub fn get_url(&self, url: &str) -> Result<Vec<u8>, StorageError> {
        let p = self.parse_url(url)?;
        self.object_bytes(&p.key).ok_or(StorageError::NotFound)
    }

    /// Number of open (uncompleted, unaborted) multipart uploads.
    pub fn open_uploads(&self) -> usize {
        self.state().uploads.len()
    }

    /// Mirror of `R2Store::copy_object`.
    pub fn copy_object(&self, src_key: &str, dst_key: &str) -> Result<(), StorageError> {
        validate_object_key(src_key)?;
        validate_object_key(dst_key)?;
        let mut st = self.state();
        let obj = st
            .objects
            .get(src_key)
            .cloned()
            .ok_or(StorageError::NotFound)?;
        st.objects.insert(dst_key.to_owned(), obj);
        Ok(())
    }

    /// Override an object's `last_modified` (test setup for stale-object cases).
    pub fn set_last_modified(&self, key: &str, at: SystemTime) {
        if let Some(o) = self.state().objects.get_mut(key) {
            o.2 = at;
        }
    }

    /// Insert an object directly (test setup).
    pub fn put_object(&self, key: &str, bytes: Vec<u8>, content_type: &str) {
        self.state().objects.insert(
            key.to_owned(),
            (bytes, content_type.to_owned(), SystemTime::now()),
        );
    }
}

impl ObjectStore for InMemoryStore {
    async fn create_multipart(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError> {
        validate_object_key(key)?;
        let id = format!(
            "mem-upload-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed)
        );
        self.state().uploads.insert(
            id.clone(),
            Upload {
                key: key.to_owned(),
                content_type: content_type.to_owned(),
                parts: BTreeMap::new(),
            },
        );
        Ok(id)
    }

    fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        content_length: u64,
        ttl: Duration,
    ) -> Result<String, StorageError> {
        validate_object_key(key)?;
        if part_number == 0 || part_number > MAX_PARTS {
            return Err(StorageError::InvalidRequest("bad part number".into()));
        }
        if content_length == 0 || content_length > MAX_PART_SIZE {
            return Err(StorageError::InvalidRequest("bad part length".into()));
        }
        let expires = unix_now() + clamp_part_ttl(ttl).as_secs();
        Ok(format!(
            "{}/{key}?uploadId={upload_id}&partNumber={part_number}&length={content_length}&expires={expires}",
            self.base_url
        ))
    }

    async fn list_parts(&self, key: &str, upload_id: &str) -> Result<Vec<PartEtag>, StorageError> {
        Ok(self
            .list_parts_detailed(key, upload_id)
            .await?
            .into_iter()
            .map(|p| PartEtag {
                part_number: p.part_number,
                etag: p.etag,
            })
            .collect())
    }

    async fn list_parts_detailed(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<Vec<PartInfo>, StorageError> {
        let st = self.state();
        let up = st
            .uploads
            .get(upload_id)
            .filter(|u| u.key == key)
            .ok_or(StorageError::NotFound)?;
        Ok(up
            .parts
            .iter()
            .map(|(n, b)| PartInfo {
                part_number: *n,
                etag: etag_of(b),
                size_bytes: b.len() as u64,
            })
            .collect())
    }

    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[PartEtag],
    ) -> Result<(), StorageError> {
        let mut st = self.state();
        let up = st
            .uploads
            .get(upload_id)
            .filter(|u| u.key == key)
            .ok_or(StorageError::NotFound)?;
        let mut sorted: Vec<&PartEtag> = parts.iter().collect();
        sorted.sort_by_key(|p| p.part_number);
        if sorted.is_empty() {
            return Err(StorageError::InvalidRequest("no parts".into()));
        }
        let mut data = Vec::new();
        let mut first_size: Option<usize> = None;
        for (i, p) in sorted.iter().enumerate() {
            if u32::try_from(i + 1).ok() != Some(p.part_number) {
                return Err(StorageError::InvalidRequest(
                    "InvalidPartOrder: parts must be consecutive from 1".into(),
                ));
            }
            let stored = up.parts.get(&p.part_number).ok_or_else(|| {
                StorageError::InvalidRequest(format!("InvalidPart: part {} missing", p.part_number))
            })?;
            if etag_of(stored) != p.etag {
                return Err(StorageError::InvalidRequest(format!(
                    "InvalidPart: etag mismatch for part {}",
                    p.part_number
                )));
            }
            let is_last = i + 1 == sorted.len();
            if !is_last {
                let size = stored.len();
                if (size as u64) < self.min_part_size {
                    return Err(StorageError::InvalidRequest("EntityTooSmall".into()));
                }
                match first_size {
                    None => first_size = Some(size),
                    Some(f) if f != size => {
                        return Err(StorageError::InvalidRequest(
                            "InvalidPart: all parts except the last must be equal in size".into(),
                        ));
                    }
                    Some(_) => {}
                }
            } else if let Some(f) = first_size
                && stored.len() > f
            {
                return Err(StorageError::InvalidRequest(
                    "InvalidPart: last part larger than the others".into(),
                ));
            }
            data.extend_from_slice(stored);
        }
        let content_type = up.content_type.clone();
        st.uploads.remove(upload_id);
        st.objects
            .insert(key.to_owned(), (data, content_type, SystemTime::now()));
        Ok(())
    }

    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError> {
        let mut st = self.state();
        match st.uploads.get(upload_id) {
            Some(u) if u.key == key => {
                st.uploads.remove(upload_id);
                Ok(())
            }
            _ => Err(StorageError::NotFound),
        }
    }

    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String, StorageError> {
        validate_object_key(key)?;
        let expires = unix_now() + clamp_get_ttl(ttl).as_secs();
        let mut url = format!("{}/{key}?expires={expires}", self.base_url);
        for (k, v) in response_overrides(key) {
            url.push_str(&format!("&{k}={}", v.replace('/', "%2F")));
        }
        Ok(url)
    }

    fn presign_put(
        &self,
        key: &str,
        content_type: &str,
        content_length: u64,
        ttl: Duration,
    ) -> Result<String, StorageError> {
        validate_object_key(key)?;
        validate_content_type(content_type)?;
        if content_length == 0 || content_length > MAX_PART_SIZE {
            return Err(StorageError::InvalidRequest("bad object length".into()));
        }
        let expires = unix_now() + clamp_part_ttl(ttl).as_secs();
        Ok(format!(
            "{}/{key}?ct={}&length={content_length}&expires={expires}",
            self.base_url,
            content_type.replace('/', "%2F")
        ))
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError> {
        Ok(self.state().objects.get(key).map(|(b, ct, at)| ObjectHead {
            size_bytes: b.len() as u64,
            etag: Some(etag_of(b)),
            content_type: Some(ct.clone()),
            last_modified: Some(*at),
        }))
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.state().objects.remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn multipart_round_trip() {
        let store = InMemoryStore::default().with_min_part_size(4);
        let id = store.create_multipart("a/b", "video/mp4").await.unwrap();
        let u1 = store
            .presign_upload_part("a/b", &id, 1, 8, Duration::from_secs(60))
            .unwrap();
        let u2 = store
            .presign_upload_part("a/b", &id, 2, 4, Duration::from_secs(60))
            .unwrap();
        // SEC-006: a body longer than the signed length is rejected.
        assert!(store.put_part_url(&u2, b"tail+").is_err());
        let e2 = store.put_part_url(&u2, b"tail").unwrap();
        let sizes: Vec<u64> = store
            .list_parts_detailed("a/b", &id)
            .await
            .unwrap()
            .iter()
            .map(|p| p.size_bytes)
            .collect();
        assert_eq!(sizes, [4]);
        assert_eq!(store.list_parts("a/b", &id).await.unwrap().len(), 1);
        let e1 = store.put_part_url(&u1, b"headhead").unwrap();
        // equal-size rule: part 1 is 8 bytes and part 2 is 4 -> fine (last is smaller)
        store
            .complete_multipart(
                "a/b",
                &id,
                &[
                    PartEtag {
                        part_number: 2,
                        etag: e2,
                    },
                    PartEtag {
                        part_number: 1,
                        etag: e1,
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(store.object_bytes("a/b").unwrap(), b"headheadtail");
        let head = store.head("a/b").await.unwrap().unwrap();
        assert_eq!(head.size_bytes, 12);
        assert_eq!(store.open_uploads(), 0);
        let get = store.presign_get("a/b", Duration::from_secs(60)).unwrap();
        assert_eq!(store.get_url(&get).unwrap(), b"headheadtail");
        store.delete("a/b").await.unwrap();
        assert!(store.head("a/b").await.unwrap().is_none());

        let put = store
            .presign_put("t/x.jpg", "image/jpeg", 3, Duration::from_secs(60))
            .unwrap();
        assert!(store.put_object_url(&put, b"abcd", "image/jpeg").is_err());
        assert!(store.put_object_url(&put, b"abc", "image/png").is_err());
        store.put_object_url(&put, b"abc", "image/jpeg").unwrap();
        let head = store.head("t/x.jpg").await.unwrap().unwrap();
        assert_eq!(
            (head.size_bytes, head.content_type.as_deref()),
            (3, Some("image/jpeg"))
        );
    }

    #[tokio::test]
    async fn rejects_unequal_parts_and_bad_etag() {
        let store = InMemoryStore::default().with_min_part_size(1);
        let id = store.create_multipart("k", "x").await.unwrap();
        let e1 = store.put_part("k", &id, 1, b"aa").unwrap();
        let e2 = store.put_part("k", &id, 2, b"bbb").unwrap();
        let e3 = store.put_part("k", &id, 3, b"c").unwrap();
        let p = |n, e: &str| PartEtag {
            part_number: n,
            etag: e.to_owned(),
        };
        assert!(
            store
                .complete_multipart("k", &id, &[p(1, &e1), p(2, &e2), p(3, &e3)])
                .await
                .is_err()
        );
        assert!(
            store
                .complete_multipart("k", &id, &[p(1, "\"nope\"")])
                .await
                .is_err()
        );
        store.abort_multipart("k", &id).await.unwrap();
        assert!(matches!(
            store.abort_multipart("k", &id).await,
            Err(StorageError::NotFound)
        ));
    }
}
