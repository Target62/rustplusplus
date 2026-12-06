//! Object-safe facade over `csl_storage::ObjectStore`.
//!
//! `ObjectStore` uses `async fn` in traits (not object safe, futures not provably `Send` for a
//! generic implementor). The backend therefore talks to [`Store`], which returns boxed `Send`
//! futures. Implement it for a concrete store with [`impl_dyn_store!`]:
//!
//! ```ignore
//! csl_api::impl_dyn_store!(csl_storage::R2Store);
//! let store: csl_api::store::DynStore = std::sync::Arc::new(r2_store);
//! ```
//!
//! The macro expands to a concrete (non-generic) impl, which lets the compiler see that the
//! implementor's futures are `Send`.

use csl_storage::{ObjectHead, PartEtag, PartInfo, StorageError};
use futures_util::future::BoxFuture;
use std::sync::Arc;
use std::time::Duration;

pub type StoreResult<T> = Result<T, StorageError>;

pub trait Store: Send + Sync {
    fn create_multipart<'a>(
        &'a self,
        key: &'a str,
        content_type: &'a str,
    ) -> BoxFuture<'a, StoreResult<String>>;
    /// `content_length` is signed into the URL (SEC-006).
    fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        content_length: u64,
        ttl: Duration,
    ) -> StoreResult<String>;
    fn list_parts<'a>(
        &'a self,
        key: &'a str,
        upload_id: &'a str,
    ) -> BoxFuture<'a, StoreResult<Vec<PartEtag>>>;
    fn list_parts_detailed<'a>(
        &'a self,
        key: &'a str,
        upload_id: &'a str,
    ) -> BoxFuture<'a, StoreResult<Vec<PartInfo>>>;
    fn complete_multipart<'a>(
        &'a self,
        key: &'a str,
        upload_id: &'a str,
        parts: &'a [PartEtag],
    ) -> BoxFuture<'a, StoreResult<()>>;
    fn abort_multipart<'a>(
        &'a self,
        key: &'a str,
        upload_id: &'a str,
    ) -> BoxFuture<'a, StoreResult<()>>;
    fn presign_get(&self, key: &str, ttl: Duration) -> StoreResult<String>;
    /// Single-object PUT with signed content type and length (thumbnails).
    fn presign_put(
        &self,
        key: &str,
        content_type: &str,
        content_length: u64,
        ttl: Duration,
    ) -> StoreResult<String>;
    fn head<'a>(&'a self, key: &'a str) -> BoxFuture<'a, StoreResult<Option<ObjectHead>>>;
    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, StoreResult<()>>;

    /// The first `len` bytes of an object (fewer when it is shorter); `None` when it does not
    /// exist. Used for the F-25 content sniff ([`crate::integrity`]), so it must never transfer
    /// the whole object.
    ///
    /// Default: a ranged `GET` (`Range: bytes=0-{len-1}`) of a 60 s presigned URL from
    /// [`Store::presign_get`] (the `Range` header is not part of the SigV4 signature, so this
    /// works with R2 and any S3 API). The body is read chunk by chunk and the connection
    /// dropped after `len` bytes, even if a provider ignored the range.
    fn read_prefix<'a>(
        &'a self,
        key: &'a str,
        len: u32,
    ) -> BoxFuture<'a, StoreResult<Option<Vec<u8>>>> {
        Box::pin(async move {
            let url = self.presign_get(key, Duration::from_secs(60))?;
            ranged_get(&url, len).await
        })
    }

    /// F-27: stream the object once through SHA-256 (constant memory: one network chunk at a
    /// time, never the whole object). `None` when it does not exist. At most `max_bytes + 1`
    /// bytes are read: a longer object reports `bytes > max_bytes` (the caller compares with
    /// the declared size) without being read to the end.
    ///
    /// Default: a plain `GET` of a presigned URL from [`Store::presign_get`] (the signature
    /// is checked when the request starts, so a long transfer is not cut off by the URL's
    /// expiry). No overall timeout here: the caller bounds the whole call (see
    /// [`crate::verifier`]); a stalled connection fails after 60 s without data. A `403` on
    /// the `GET` is disambiguated with a `HEAD` (S3-compatible stores may answer 403 instead of
    /// 404 for a missing key).
    fn hash_object<'a>(
        &'a self,
        key: &'a str,
        max_bytes: u64,
    ) -> BoxFuture<'a, StoreResult<Option<ObjectDigest>>> {
        Box::pin(async move {
            let url = self.presign_get(key, Duration::from_secs(900))?;
            match streaming_sha256(&url, max_bytes).await {
                Err(
                    e @ StorageError::Backend {
                        status: Some(403), ..
                    },
                ) => match self.head(key).await? {
                    None => Ok(None),
                    Some(_) => Err(e),
                },
                other => other,
            }
        })
    }
}

/// SHA-256 of an object as streamed by [`Store::hash_object`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectDigest {
    pub sha256: [u8; 32],
    /// Bytes hashed (`max_bytes + 1` when the object was longer than allowed).
    pub bytes: u64,
}

impl ObjectDigest {
    pub fn sha256_hex(&self) -> String {
        hex::encode(self.sha256)
    }
}

/// HTTP client for [`Store::hash_object`]'s default implementation (no total timeout: objects
/// are multi-GB; inactivity is bounded by `read_timeout`).
static STREAM_HTTP: std::sync::LazyLock<Result<reqwest::Client, String>> =
    std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-api/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())
    });

/// `GET url`, hashing the body chunk by chunk; stops after `max_bytes + 1` bytes.
async fn streaming_sha256(url: &str, max_bytes: u64) -> StoreResult<Option<ObjectDigest>> {
    use sha2::Digest;
    let http = STREAM_HTTP
        .as_ref()
        .map_err(|e| StorageError::Transport(e.clone()))?;
    let mut resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| StorageError::Transport(e.without_url().to_string()))?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Ok(None),
        s => {
            return Err(StorageError::Backend {
                status: Some(s),
                message: "GET failed".into(),
            });
        }
    }
    let limit = max_bytes.saturating_add(1);
    let mut hasher = sha2::Sha256::new();
    let mut bytes: u64 = 0;
    while bytes < limit {
        let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| StorageError::Transport(e.without_url().to_string()))?
        else {
            break;
        };
        let room = usize::try_from(limit - bytes).unwrap_or(usize::MAX);
        let take = &chunk[..chunk.len().min(room)];
        hasher.update(take);
        bytes += u64::try_from(take.len()).unwrap_or(u64::MAX);
    }
    Ok(Some(ObjectDigest {
        sha256: hasher.finalize().into(),
        bytes,
    }))
}

/// HTTP client for [`Store::read_prefix`]'s default implementation.
static RANGE_HTTP: std::sync::LazyLock<Result<reqwest::Client, String>> =
    std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-api/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())
    });

/// `GET url` with `Range: bytes=0-{len-1}`; at most `len` bytes are buffered.
async fn ranged_get(url: &str, len: u32) -> StoreResult<Option<Vec<u8>>> {
    let http = RANGE_HTTP
        .as_ref()
        .map_err(|e| StorageError::Transport(e.clone()))?;
    let want = usize::try_from(len).unwrap_or(usize::MAX);
    let mut resp = http
        .get(url)
        .header(
            reqwest::header::RANGE,
            format!("bytes=0-{}", len.saturating_sub(1)),
        )
        .send()
        .await
        .map_err(|e| StorageError::Transport(e.without_url().to_string()))?;
    match resp.status().as_u16() {
        200 | 206 => {}
        404 => return Ok(None),
        // Range not satisfiable: the object is empty.
        416 => return Ok(Some(Vec::new())),
        s => {
            return Err(StorageError::Backend {
                status: Some(s),
                message: "ranged GET failed".into(),
            });
        }
    }
    let mut out = Vec::with_capacity(want.min(64 * 1024));
    while out.len() < want {
        match resp
            .chunk()
            .await
            .map_err(|e| StorageError::Transport(e.without_url().to_string()))?
        {
            Some(c) => out.extend_from_slice(&c[..c.len().min(want - out.len())]),
            None => break,
        }
    }
    Ok(Some(out))
}

pub type DynStore = Arc<dyn Store>;

/// Implement [`Store`] for a concrete `csl_storage::ObjectStore` type.
///
/// An optional trailing block overrides provided methods of [`Store`] (e.g. a test double's
/// `read_prefix`): `impl_dyn_store!(MyStore, { fn read_prefix<'a>(…) -> … { … } });`.
#[macro_export]
macro_rules! impl_dyn_store {
    ($ty:ty $(, { $($extra:tt)* })?) => {
        impl $crate::store::Store for $ty {
            $($($extra)*)?
            fn create_multipart<'a>(
                &'a self,
                key: &'a str,
                content_type: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<String>,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::create_multipart(
                        self,
                        key,
                        content_type,
                    ),
                )
            }
            fn presign_upload_part(
                &self,
                key: &str,
                upload_id: &str,
                part_number: u32,
                content_length: u64,
                ttl: ::std::time::Duration,
            ) -> $crate::store::StoreResult<String> {
                <$ty as $crate::__private::csl_storage::ObjectStore>::presign_upload_part(
                    self,
                    key,
                    upload_id,
                    part_number,
                    content_length,
                    ttl,
                )
            }
            fn list_parts_detailed<'a>(
                &'a self,
                key: &'a str,
                upload_id: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<
                    ::std::vec::Vec<$crate::__private::csl_storage::PartInfo>,
                >,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::list_parts_detailed(
                        self, key, upload_id,
                    ),
                )
            }
            fn presign_put(
                &self,
                key: &str,
                content_type: &str,
                content_length: u64,
                ttl: ::std::time::Duration,
            ) -> $crate::store::StoreResult<String> {
                <$ty as $crate::__private::csl_storage::ObjectStore>::presign_put(
                    self,
                    key,
                    content_type,
                    content_length,
                    ttl,
                )
            }
            fn list_parts<'a>(
                &'a self,
                key: &'a str,
                upload_id: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<
                    ::std::vec::Vec<$crate::__private::csl_storage::PartEtag>,
                >,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::list_parts(
                        self, key, upload_id,
                    ),
                )
            }
            fn complete_multipart<'a>(
                &'a self,
                key: &'a str,
                upload_id: &'a str,
                parts: &'a [$crate::__private::csl_storage::PartEtag],
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<()>,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::complete_multipart(
                        self, key, upload_id, parts,
                    ),
                )
            }
            fn abort_multipart<'a>(
                &'a self,
                key: &'a str,
                upload_id: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<()>,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::abort_multipart(
                        self, key, upload_id,
                    ),
                )
            }
            fn presign_get(
                &self,
                key: &str,
                ttl: ::std::time::Duration,
            ) -> $crate::store::StoreResult<String> {
                <$ty as $crate::__private::csl_storage::ObjectStore>::presign_get(self, key, ttl)
            }
            fn head<'a>(
                &'a self,
                key: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<
                    ::std::option::Option<$crate::__private::csl_storage::ObjectHead>,
                >,
            > {
                ::std::boxed::Box::pin(<$ty as $crate::__private::csl_storage::ObjectStore>::head(
                    self, key,
                ))
            }
            fn delete<'a>(
                &'a self,
                key: &'a str,
            ) -> $crate::__private::futures_util::future::BoxFuture<
                'a,
                $crate::store::StoreResult<()>,
            > {
                ::std::boxed::Box::pin(
                    <$ty as $crate::__private::csl_storage::ObjectStore>::delete(self, key),
                )
            }
        }
    };
}

impl_dyn_store!(csl_storage::R2Store);

/// Production object store: Cloudflare R2 (or any S3-compatible endpoint) from `CSL_R2_*`.
pub fn build_r2_store(cfg: &crate::config::R2Config) -> Result<DynStore, StorageError> {
    let store = csl_storage::R2Store::new(&cfg.storage_config())?;
    tracing::info!(bucket = %cfg.bucket, endpoint = %cfg.endpoint, "object storage: R2/S3");
    Ok(Arc::new(store))
}
