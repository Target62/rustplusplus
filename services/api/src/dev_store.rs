//! DEV / TEST ONLY in-memory `ObjectStore`.
//!
//! Compiled only with the `dev-memory-store` cargo feature (never in release builds of the
//! service) and `#[path]`-included by the integration tests. It records only part *lengths*
//! (no payload bytes) so tests can "upload" multi-GiB clips cheaply. It is a test double, not
//! a storage implementation: production uses `csl_storage::R2Store`.
//!
//! For the F-25 content sniff it keeps only the *first bytes* of part 1 (and so of the
//! assembled object). [`MemStore::put_part`] simulates an MP4 payload by recording
//! [`SYNTHETIC_MP4_HEAD`]; [`MemStore::put_part_bytes`] records any other head.

use csl_storage::{ObjectHead, ObjectStore, PartEtag, PartInfo, StorageError};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

/// TEST ONLY: the start of an MP4 as `csl-capture`'s muxer writes it (`ftyp` isom/iso2/avc1/
/// mp41), followed by an 8-byte `free` box. Simulated head of every [`MemStore::put_part`] part 1.
pub const SYNTHETIC_MP4_HEAD: &[u8] =
    b"\x00\x00\x00\x20ftypisom\x00\x00\x02\x00isomiso2avc1mp41\x00\x00\x00\x08free";

/// TEST ONLY: SHA-256 of `head` followed by zeros up to `size` bytes, computed chunk-wise.
fn synthetic_digest(head: &[u8], size: u64) -> csl_api::store::ObjectDigest {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    let n = usize::try_from(size).unwrap_or(usize::MAX).min(head.len());
    h.update(&head[..n]);
    let zeros = [0u8; 64 * 1024];
    let mut left = size - u64::try_from(n).unwrap_or(0);
    while left > 0 {
        let k = usize::try_from(left.min(zeros.len() as u64)).unwrap_or(zeros.len());
        h.update(&zeros[..k]);
        left -= k as u64;
    }
    csl_api::store::ObjectDigest {
        sha256: h.finalize().into(),
        bytes: size,
    }
}

/// TEST ONLY: the hex SHA-256 of what [`MemStore::put_part`] simulates for a `size`-byte clip
/// ([`SYNTHETIC_MP4_HEAD`] followed by zeros), i.e. the honest `sha256` to declare for it.
pub fn synthetic_sha256(size: u64) -> String {
    synthetic_digest(SYNTHETIC_MP4_HEAD, size).sha256_hex()
}

struct Upload {
    key: String,
    content_type: String,
    /// part number -> (length, etag)
    parts: BTreeMap<u32, (u64, String)>,
    /// First bytes of part 1, if it was put.
    head: Option<Vec<u8>>,
}

#[derive(Default)]
struct Inner {
    uploads: HashMap<String, Upload>,
    objects: HashMap<String, ObjectHead>,
    /// First bytes of objects (only what tests recorded).
    heads: HashMap<String, Vec<u8>>,
    /// Digest overrides ([`MemStore::set_object_digest`]).
    digests: HashMap<String, [u8; 32]>,
    counter: u64,
    calls: Vec<String>,
}

#[derive(Default)]
pub struct MemStore {
    inner: Mutex<Inner>,
    /// Added to the size of the object produced by the next completions (fault injection).
    pub size_skew: AtomicI64,
    /// Make `complete_multipart` fail with a backend error.
    pub fail_complete: AtomicBool,
    /// Make `hash_object` fail with a transport error (F-27 retry tests).
    pub fail_hash: AtomicBool,
    /// Make `hash_object` panic (maintenance supervision tests, m-4).
    pub panic_hash: AtomicBool,
    /// Delay of each `delete` in milliseconds (a slow provider; m-8 tests).
    pub delete_delay_ms: std::sync::atomic::AtomicU64,
    /// Delay of `create_multipart` in milliseconds (a slow provider; M-1 tests).
    pub create_delay_ms: std::sync::atomic::AtomicU64,
    /// Make `create_multipart` fail with a backend error (after the delay).
    pub fail_create: AtomicBool,
    /// Provider upload ids whose `abort_multipart` fails with a backend error (reaper tests).
    pub fail_abort_ids: Mutex<std::collections::HashSet<String>>,
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Simulate the client PUTting a part of an MP4 to its presigned URL; returns the ETag.
    /// Part 1 starts with [`SYNTHETIC_MP4_HEAD`].
    pub fn put_part(&self, upload_id: &str, part_number: u32, len: u64) -> String {
        self.put_part_bytes(upload_id, part_number, len, SYNTHETIC_MP4_HEAD)
    }

    /// As [`Self::put_part`], with the part starting with `head` (only part 1's head is kept).
    pub fn put_part_bytes(
        &self,
        upload_id: &str,
        part_number: u32,
        len: u64,
        head: &[u8],
    ) -> String {
        let mut g = self.lock();
        let etag = format!("\"etag-{upload_id}-{part_number}-{len}\"");
        if let Some(u) = g.uploads.get_mut(upload_id) {
            u.parts.insert(part_number, (len, etag.clone()));
            if part_number == 1 {
                let n = usize::try_from(len).unwrap_or(usize::MAX).min(head.len());
                u.head = Some(head[..n].to_vec());
            }
        }
        etag
    }

    /// Replace the recorded first bytes of an existing object.
    pub fn set_object_head(&self, key: &str, head: &[u8]) {
        self.lock().heads.insert(key.to_owned(), head.to_vec());
    }

    fn read_head(&self, key: &str, len: u32) -> Option<Vec<u8>> {
        let mut g = self.lock();
        g.calls.push(format!("read_prefix:{key}:{len}"));
        let size = g.objects.get(key)?.size_bytes;
        let n = usize::try_from(size.min(u64::from(len))).unwrap_or(usize::MAX);
        // Bytes nobody recorded read as zeros.
        let mut out = g.heads.get(key).cloned().unwrap_or_default();
        out.resize(n, 0);
        Some(out)
    }

    /// F-27: the object's "content" is its recorded first bytes followed by zeros up to its
    /// size (what [`Self::put_part`] simulates), unless [`Self::set_object_digest`] replaced
    /// the digest. Hashed chunk-wise like the real streaming implementation.
    fn digest_of(
        &self,
        key: &str,
        max_bytes: u64,
        on_chunk: &mut (dyn FnMut(&[u8]) + Send),
    ) -> Result<Option<csl_api::store::ObjectDigest>, StorageError> {
        assert!(
            !self.panic_hash.load(Ordering::Relaxed),
            "injected hash_object panic"
        );
        let (size, head, forced) = {
            let mut g = self.lock();
            g.calls.push(format!("hash:{key}"));
            if self.fail_hash.load(Ordering::Relaxed) {
                return Err(StorageError::Transport("injected hash failure".into()));
            }
            let Some(obj) = g.objects.get(key) else {
                return Ok(None);
            };
            (
                obj.size_bytes,
                g.heads.get(key).cloned().unwrap_or_default(),
                g.digests.get(key).copied(),
            )
        };
        let limit = size.min(max_bytes.saturating_add(1));
        // SEC-305: the tap sees the same bytes as the hash (recorded head, then zeros), but
        // never the sentinel byte past `max_bytes`, like `streaming_sha256_with`.
        let tap = limit.min(max_bytes);
        let n = usize::try_from(tap).unwrap_or(usize::MAX).min(head.len());
        on_chunk(&head[..n]);
        let zeros = [0u8; 64 * 1024];
        let mut left = tap - u64::try_from(n).unwrap_or(0);
        while left > 0 {
            let k = usize::try_from(left.min(zeros.len() as u64)).unwrap_or(zeros.len());
            on_chunk(&zeros[..k]);
            left -= k as u64;
        }
        if let Some(sha256) = forced {
            return Ok(Some(csl_api::store::ObjectDigest {
                sha256,
                bytes: size,
            }));
        }
        Ok(Some(synthetic_digest(&head, limit)))
    }

    /// Pretend the stored bytes of `key` hash to `sha256` (e.g. a client that lied).
    pub fn set_object_digest(&self, key: &str, sha256: [u8; 32]) {
        self.lock().digests.insert(key.to_owned(), sha256);
    }

    pub fn object_size(&self, key: &str) -> Option<u64> {
        self.lock().objects.get(key).map(|h| h.size_bytes)
    }

    pub fn has_upload(&self, upload_id: &str) -> bool {
        self.lock().uploads.contains_key(upload_id)
    }

    /// Simulate an MP4 object (head [`SYNTHETIC_MP4_HEAD`]).
    pub fn put_object(&self, key: &str, size: u64) {
        self.put_object_typed(key, size, "video/mp4");
        self.set_object_head(key, SYNTHETIC_MP4_HEAD);
    }

    /// Simulate a single-object PUT (e.g. a thumbnail) with the given content type.
    pub fn put_object_typed(&self, key: &str, size: u64, content_type: &str) {
        let mut g = self.lock();
        g.heads.remove(key);
        g.objects.insert(
            key.to_owned(),
            ObjectHead {
                size_bytes: size,
                etag: None,
                content_type: Some(content_type.into()),
                last_modified: Some(std::time::SystemTime::now()),
            },
        );
    }

    /// Override an object's `last_modified` (`None` = provider sent no header).
    pub fn set_last_modified(&self, key: &str, at: Option<std::time::SystemTime>) {
        if let Some(o) = self.lock().objects.get_mut(key) {
            o.last_modified = at;
        }
    }

    /// Keys of all stored objects (account-deletion assertions).
    pub fn object_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.lock().objects.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Recorded operations, e.g. `"create:key"`, `"presign_part:key:3"`.
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    /// Forget a provider-side upload (simulates expiry).
    pub fn expire_upload(&self, upload_id: &str) {
        self.lock().uploads.remove(upload_id);
    }
}

impl ObjectStore for MemStore {
    async fn create_multipart(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError> {
        let delay = self.create_delay_ms.load(Ordering::Relaxed);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if self.fail_create.load(Ordering::Relaxed) {
            return Err(StorageError::Backend {
                status: Some(503),
                message: "injected create failure".into(),
            });
        }
        let mut g = self.lock();
        g.counter += 1;
        let id = format!("mp-{}", g.counter);
        g.calls.push(format!("create:{key}"));
        g.uploads.insert(
            id.clone(),
            Upload {
                key: key.to_owned(),
                content_type: content_type.to_owned(),
                parts: BTreeMap::new(),
                head: None,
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
        let mut g = self.lock();
        // Recorded as `presign_part:{key}:{part}:len={signed length}:{ttl_s}` (SEC-006).
        g.calls.push(format!(
            "presign_part:{key}:{part_number}:len={content_length}:{}",
            ttl.as_secs()
        ));
        if !g.uploads.contains_key(upload_id) {
            return Err(StorageError::NotFound);
        }
        Ok(format!(
            "https://mem-store.invalid/{key}?uploadId={upload_id}&partNumber={part_number}&length={content_length}&ttl={}",
            ttl.as_secs()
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
        let mut g = self.lock();
        g.calls.push(format!("list_parts:{key}"));
        let u = g.uploads.get(upload_id).ok_or(StorageError::NotFound)?;
        Ok(u.parts
            .iter()
            .map(|(n, (len, e))| PartInfo {
                part_number: *n,
                etag: e.clone(),
                size_bytes: *len,
            })
            .collect())
    }

    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[PartEtag],
    ) -> Result<(), StorageError> {
        if self.fail_complete.load(Ordering::Relaxed) {
            return Err(StorageError::Backend {
                status: Some(500),
                message: "injected failure".into(),
            });
        }
        let mut g = self.lock();
        g.calls.push(format!("complete:{key}"));
        let u = g.uploads.get(upload_id).ok_or(StorageError::NotFound)?;
        let mut total: u64 = 0;
        for p in parts {
            match u.parts.get(&p.part_number) {
                Some((len, etag)) if *etag == p.etag => total += len,
                _ => {
                    return Err(StorageError::InvalidRequest(format!(
                        "part {} missing or etag mismatch",
                        p.part_number
                    )));
                }
            }
        }
        let skew = self.size_skew.load(Ordering::Relaxed);
        let size = u64::try_from(i64::try_from(total).unwrap_or(i64::MAX) + skew).unwrap_or(0);
        let ct = u.content_type.clone();
        let k = u.key.clone();
        let head = u.head.clone();
        g.uploads.remove(upload_id);
        g.digests.remove(&k);
        match head {
            Some(h) => g.heads.insert(k.clone(), h),
            None => g.heads.remove(&k),
        };
        g.objects.insert(
            k,
            ObjectHead {
                size_bytes: size,
                etag: Some("\"final\"".into()),
                content_type: Some(ct),
                last_modified: Some(std::time::SystemTime::now()),
            },
        );
        Ok(())
    }

    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError> {
        let fail = self
            .fail_abort_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(upload_id);
        let mut g = self.lock();
        g.calls.push(format!("abort:{key}"));
        if fail {
            return Err(StorageError::Backend {
                status: Some(403),
                message: "injected abort failure".into(),
            });
        }
        g.uploads
            .remove(upload_id)
            .map(|_| ())
            .ok_or(StorageError::NotFound)
    }

    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String, StorageError> {
        let mut g = self.lock();
        g.calls.push(format!("presign_get:{key}:{}", ttl.as_secs()));
        Ok(format!(
            "https://mem-store.invalid/{key}?get&ttl={}",
            ttl.as_secs()
        ))
    }

    fn presign_put(
        &self,
        key: &str,
        content_type: &str,
        content_length: u64,
        ttl: Duration,
    ) -> Result<String, StorageError> {
        let mut g = self.lock();
        g.calls.push(format!(
            "presign_put:{key}:{content_type}:{content_length}:{}",
            ttl.as_secs()
        ));
        Ok(format!(
            "https://mem-store.invalid/{key}?put&length={content_length}&ttl={}",
            ttl.as_secs()
        ))
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError> {
        Ok(self.lock().objects.get(key).cloned())
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        let delay = self.delete_delay_ms.load(Ordering::Relaxed);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let mut g = self.lock();
        g.calls.push(format!("delete:{key}"));
        g.objects.remove(key);
        g.heads.remove(key);
        g.digests.remove(key);
        Ok(())
    }
}

csl_api::impl_dyn_store!(MemStore, {
    fn read_prefix<'a>(
        &'a self,
        key: &'a str,
        len: u32,
    ) -> csl_api::__private::futures_util::future::BoxFuture<
        'a,
        csl_api::store::StoreResult<Option<Vec<u8>>>,
    > {
        Box::pin(std::future::ready(Ok(self.read_head(key, len))))
    }
    fn hash_object_with<'a>(
        &'a self,
        key: &'a str,
        max_bytes: u64,
        on_chunk: &'a mut (dyn FnMut(&[u8]) + Send),
    ) -> csl_api::__private::futures_util::future::BoxFuture<
        'a,
        csl_api::store::StoreResult<Option<csl_api::store::ObjectDigest>>,
    > {
        Box::pin(async move {
            // Yield once so concurrent verifications interleave like real I/O.
            tokio::task::yield_now().await;
            self.digest_of(key, max_bytes, on_chunk)
        })
    }
});
