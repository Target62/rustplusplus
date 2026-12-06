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
}

pub type DynStore = Arc<dyn Store>;

/// Implement [`Store`] for a concrete `csl_storage::ObjectStore` type.
#[macro_export]
macro_rules! impl_dyn_store {
    ($ty:ty) => {
        impl $crate::store::Store for $ty {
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
