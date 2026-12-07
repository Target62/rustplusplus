//! [`ObjectStore`] implementation for Cloudflare R2 (and any S3-compatible endpoint).
//!
//! Requests are built and signed by `rusty-s3` (sans-IO, query-string signing) and sent with
//! `reqwest` (rustls). Part uploads and downloads are never proxied: callers hand the presigned
//! URLs to clients.

use std::fmt;
use std::time::Duration;

use jiff::Timestamp;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderMap, LAST_MODIFIED};
use reqwest::{Client, Method, StatusCode};
use rusty_s3::actions::{
    AbortMultipartUpload, CompleteMultipartUpload, CompleteMultipartUploadResponse,
    CreateMultipartUpload, DeleteObject, GetObject, HeadObject, ListParts, PutObject, S3Action,
    UploadPart,
};
use rusty_s3::signing::sign;
use rusty_s3::{Bucket, Credentials, Method as S3Method, UrlStyle};
use tracing::debug;

use crate::config::R2Config;
use crate::keys::validate_object_key;
use crate::plan::{MAX_PART_SIZE, MAX_PARTS, clamp_get_ttl, clamp_part_ttl};
use crate::{ObjectHead, ObjectStore, PartEtag, PartInfo, StorageError};

/// Lifetime of the self-signed URLs used for server-to-R2 control requests.
const CONTROL_URL_TTL: Duration = Duration::from_secs(60);
const LIST_PAGE_SIZE: u16 = 1000;
/// Safety valve against a misbehaving server returning endless truncated pages.
const MAX_LIST_PAGES: u32 = 100;

/// Cloudflare R2 object store.
#[derive(Clone)]
pub struct R2Store {
    bucket: Bucket,
    credentials: Credentials,
    http: Client,
    list_page_size: u16,
}

impl fmt::Debug for R2Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("R2Store")
            .field("bucket", &self.bucket.name())
            .field("endpoint", &self.bucket.base_url().as_str())
            .finish_non_exhaustive()
    }
}

impl R2Store {
    /// Build a store from config with a default HTTP client (10 s connect, 60 s total timeout).
    pub fn new(config: &R2Config) -> Result<Self, StorageError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("csl-storage/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| StorageError::Transport(e.without_url().to_string()))?;
        Self::with_client(config, http)
    }

    /// Build a store with a caller-supplied HTTP client (proxies, custom timeouts).
    pub fn with_client(config: &R2Config, http: Client) -> Result<Self, StorageError> {
        let endpoint = config
            .endpoint
            .parse()
            .map_err(|e| StorageError::InvalidRequest(format!("invalid endpoint url: {e}")))?;
        let style = if config.path_style {
            UrlStyle::Path
        } else {
            UrlStyle::VirtualHost
        };
        let bucket = Bucket::new(
            endpoint,
            style,
            config.bucket.clone(),
            config.region.clone(),
        )
        .map_err(|e| StorageError::InvalidRequest(format!("invalid bucket config: {e:?}")))?;
        let credentials = Credentials::new(
            config.access_key_id.clone(),
            config.secret_access_key.expose().to_owned(),
        );
        Ok(Self {
            bucket,
            credentials,
            http,
            list_page_size: LIST_PAGE_SIZE,
        })
    }

    /// Override the `ListParts` page size (default 1000, the S3 maximum). Mainly for tests of
    /// pagination.
    #[must_use]
    pub fn with_list_page_size(mut self, parts_per_page: u16) -> Self {
        self.list_page_size = parts_per_page.clamp(1, LIST_PAGE_SIZE);
        self
    }

    /// Server-side copy within the bucket (`CopyObject`, objects up to 5 GiB). Used by the backend
    /// to move an approved clip from `clips/` to `approved/` (then [`ObjectStore::delete`] the
    /// source), which exempts it from the unreviewed-clip lifecycle expiry.
    pub async fn copy_object(&self, src_key: &str, dst_key: &str) -> Result<(), StorageError> {
        validate_object_key(src_key)?;
        validate_object_key(dst_key)?;
        let source = format!("/{}/{}", self.bucket.name(), encode_copy_source(src_key));
        let mut action = self.bucket.put_object(Some(&self.credentials), dst_key);
        action
            .headers_mut()
            .insert("x-amz-copy-source", source.clone());
        let url = action.sign(CONTROL_URL_TTL);
        let resp = self
            .send(
                Method::PUT,
                url,
                &[("x-amz-copy-source", source.as_str())],
                None,
            )
            .await?;
        if !resp.status.is_success() {
            return Err(map_error(resp.status.as_u16(), &resp.body));
        }
        // Like CompleteMultipartUpload, CopyObject can fail inside a 200 response.
        if xml_tag(&resp.body, "Code").is_some() {
            return Err(map_error(resp.status.as_u16(), &resp.body));
        }
        Ok(())
    }

    /// Build from the process environment (see [`crate::env`]).
    pub fn from_env() -> Result<Self, StorageError> {
        Self::new(&R2Config::from_env()?)
    }

    async fn send(
        &self,
        method: Method,
        url: url::Url,
        headers: &[(&str, &str)],
        body: Option<String>,
    ) -> Result<Response, StorageError> {
        let mut req = self.http.request(method, url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(body) = body {
            req = req.body(body);
        }
        // `without_url`: the request URL carries the presigned signature; keep it out of errors.
        let resp = req
            .send()
            .await
            .map_err(|e| StorageError::Transport(e.without_url().to_string()))?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .text()
            .await
            .map_err(|e| StorageError::Transport(e.without_url().to_string()))?;
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

/// Extract the text of the first `<tag>…</tag>` (S3 error bodies are flat and simple).
fn xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    Some(&xml[start..end])
}

/// Map an S3 error (HTTP status + XML body, or a 200 body containing `<Error>`) to a
/// [`StorageError`].
fn map_error(status: u16, body: &str) -> StorageError {
    let code = xml_tag(body, "Code").unwrap_or("");
    let message = xml_tag(body, "Message").unwrap_or("");
    match code {
        "NoSuchUpload" | "NoSuchKey" => StorageError::NotFound,
        "InvalidPart" | "InvalidPartOrder" | "EntityTooSmall" | "EntityTooLarge"
        | "InvalidArgument" | "MalformedXML" => {
            StorageError::InvalidRequest(format!("{code}: {message}"))
        }
        _ if status == 404 && code.is_empty() => StorageError::NotFound,
        _ => {
            let message = if code.is_empty() {
                // Never echo unbounded bodies into errors/logs.
                body.chars().take(200).collect::<String>()
            } else {
                format!("{code}: {message}")
            };
            StorageError::Backend {
                status: Some(status),
                message,
            }
        }
    }
}

pub(crate) fn validate_content_type(content_type: &str) -> Result<(), StorageError> {
    if content_type.is_empty()
        || content_type.len() > 255
        || content_type
            .chars()
            .any(|c| c.is_control() || !c.is_ascii())
    {
        return Err(StorageError::InvalidRequest("invalid content type".into()));
    }
    Ok(())
}

/// SEC-014: `response-*` overrides for presigned GETs, derived from the key's extension.
/// Clips download as attachments with a fixed media type; thumbnails render inline as JPEG;
/// anything else is an attachment.
pub(crate) fn response_overrides(key: &str) -> Vec<(&'static str, &'static str)> {
    if key.ends_with(".mp4") {
        vec![
            ("response-content-disposition", "attachment"),
            ("response-content-type", "video/mp4"),
        ]
    } else if key.ends_with(".jpg") {
        vec![("response-content-type", "image/jpeg")]
    } else {
        vec![("response-content-disposition", "attachment")]
    }
}

/// Percent-encode an object key for `x-amz-copy-source` (keep `/`, unreserved characters).
fn encode_copy_source(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// S3/R2 may answer `CompleteMultipartUpload` with `200 OK` and still report failure in the body
/// (an `<Error>` document instead of `<CompleteMultipartUploadResult>`).
fn check_complete_body(status: u16, body: &str) -> Result<(), StorageError> {
    match CompleteMultipartUploadResponse::parse(body) {
        Ok(_) => Ok(()),
        Err(parse_err) => {
            if xml_tag(body, "Code").is_some() {
                Err(map_error(status, body))
            } else {
                Err(StorageError::Backend {
                    status: Some(status),
                    message: format!("unparseable CompleteMultipartUpload response: {parse_err}"),
                })
            }
        }
    }
}

impl ObjectStore for R2Store {
    async fn create_multipart(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<String, StorageError> {
        validate_object_key(key)?;
        validate_content_type(content_type)?;
        // Signed by hand instead of `CreateMultipartUpload::sign`: rusty-s3 emits `?uploads=1`,
        // whereas AWS SDKs send the canonical `?uploads` (empty value). Some S3-compatible
        // servers (moto) only route the latter, so use the form every official SDK uses.
        let url = sign(
            &Timestamp::now(),
            S3Method::Post,
            self.bucket.object_url(key),
            self.credentials.key(),
            self.credentials.secret(),
            self.credentials.token(),
            self.bucket.region(),
            CONTROL_URL_TTL.as_secs(),
            std::iter::once(("uploads", "")),
            std::iter::once(("content-type", content_type)),
        );
        let resp = self
            .send(
                Method::POST,
                url,
                &[(CONTENT_TYPE.as_str(), content_type)],
                None,
            )
            .await?;
        if !resp.status.is_success() {
            return Err(map_error(resp.status.as_u16(), &resp.body));
        }
        let parsed = CreateMultipartUpload::parse_response(&resp.body).map_err(|e| {
            StorageError::Backend {
                status: Some(resp.status.as_u16()),
                message: format!("unparseable CreateMultipartUpload response: {e}"),
            }
        })?;
        debug!(key, "multipart upload created");
        Ok(parsed.upload_id().to_owned())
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
        if upload_id.is_empty() {
            return Err(StorageError::InvalidRequest("empty upload id".into()));
        }
        if part_number == 0 || part_number > MAX_PARTS {
            return Err(StorageError::InvalidRequest(format!(
                "part number must be 1..={MAX_PARTS}"
            )));
        }
        if content_length == 0 || content_length > MAX_PART_SIZE {
            return Err(StorageError::InvalidRequest(format!(
                "part length must be 1..={MAX_PART_SIZE}"
            )));
        }
        let mut action = UploadPart::new(
            &self.bucket,
            Some(&self.credentials),
            key,
            // INVARIANT: part_number <= 10_000 fits in u16.
            u16::try_from(part_number).unwrap_or(u16::MAX),
            upload_id,
        );
        // SEC-006: `content-length` becomes a SigV4 signed header
        // (`X-Amz-SignedHeaders=content-length;host`), binding the part size to the URL.
        action
            .headers_mut()
            .insert("content-length", content_length.to_string());
        Ok(action.sign(clamp_part_ttl(ttl)).to_string())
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
        validate_object_key(key)?;
        let mut out = Vec::new();
        let mut marker: Option<u16> = None;
        for _ in 0..MAX_LIST_PAGES {
            let mut action = ListParts::new(&self.bucket, Some(&self.credentials), key, upload_id);
            action.set_max_parts(self.list_page_size);
            if let Some(m) = marker {
                action.set_part_number_marker(m);
            }
            let url = action.sign(CONTROL_URL_TTL);
            let resp = self.send(Method::GET, url, &[], None).await?;
            if !resp.status.is_success() {
                return Err(map_error(resp.status.as_u16(), &resp.body));
            }
            let page =
                ListParts::parse_response(&resp.body).map_err(|e| StorageError::Backend {
                    status: Some(resp.status.as_u16()),
                    message: format!("unparseable ListParts response: {e}"),
                })?;
            out.extend(page.parts.iter().map(|p| PartInfo {
                part_number: u32::from(p.number),
                etag: p.etag.clone(),
                size_bytes: p.size,
            }));
            match page.next_part_number_marker {
                Some(next) => marker = Some(next),
                None => {
                    out.sort_by_key(|p| p.part_number);
                    return Ok(out);
                }
            }
        }
        Err(StorageError::Backend {
            status: None,
            message: "ListParts pagination did not terminate".into(),
        })
    }

    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[PartEtag],
    ) -> Result<(), StorageError> {
        validate_object_key(key)?;
        if parts.is_empty() {
            return Err(StorageError::InvalidRequest("no parts".into()));
        }
        let mut sorted: Vec<&PartEtag> = parts.iter().collect();
        sorted.sort_by_key(|p| p.part_number);
        // The S3 body is numbered by position, so part numbers must be exactly 1..=n.
        for (i, p) in sorted.iter().enumerate() {
            if u32::try_from(i + 1).ok() != Some(p.part_number) {
                return Err(StorageError::InvalidRequest(
                    "parts must be numbered consecutively from 1 without duplicates".into(),
                ));
            }
            if p.etag.is_empty() {
                return Err(StorageError::InvalidRequest("empty etag".into()));
            }
        }
        let action = CompleteMultipartUpload::new(
            &self.bucket,
            Some(&self.credentials),
            key,
            upload_id,
            sorted.iter().map(|p| p.etag.as_str()),
        );
        let url = action.sign(CONTROL_URL_TTL);
        let resp = self
            .send(
                Method::POST,
                url,
                &[(CONTENT_TYPE.as_str(), "application/xml")],
                Some(action.body()),
            )
            .await?;
        if !resp.status.is_success() {
            return Err(map_error(resp.status.as_u16(), &resp.body));
        }
        check_complete_body(resp.status.as_u16(), &resp.body)
    }

    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError> {
        validate_object_key(key)?;
        let action =
            AbortMultipartUpload::new(&self.bucket, Some(&self.credentials), key, upload_id);
        let url = action.sign(CONTROL_URL_TTL);
        let resp = self.send(Method::DELETE, url, &[], None).await?;
        if resp.status.is_success() {
            Ok(())
        } else {
            Err(map_error(resp.status.as_u16(), &resp.body))
        }
    }

    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String, StorageError> {
        validate_object_key(key)?;
        let mut action = GetObject::new(&self.bucket, Some(&self.credentials), key);
        // SEC-014: never let the bucket origin serve user bytes as something a browser renders.
        for (k, v) in response_overrides(key) {
            action.query_mut().insert(k, v);
        }
        Ok(action.sign(clamp_get_ttl(ttl)).to_string())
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
            return Err(StorageError::InvalidRequest(format!(
                "object length must be 1..={MAX_PART_SIZE}"
            )));
        }
        let mut action = PutObject::new(&self.bucket, Some(&self.credentials), key);
        let headers = action.headers_mut();
        headers.insert("content-length", content_length.to_string());
        headers.insert("content-type", content_type.to_owned());
        Ok(action.sign(clamp_part_ttl(ttl)).to_string())
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError> {
        validate_object_key(key)?;
        let action = HeadObject::new(&self.bucket, Some(&self.credentials), key);
        let url = action.sign(CONTROL_URL_TTL);
        let resp = self.send(Method::HEAD, url, &[], None).await?;
        if resp.status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status.is_success() {
            // HEAD responses have no body; status is all we have.
            return Err(StorageError::Backend {
                status: Some(resp.status.as_u16()),
                message: "HeadObject failed".into(),
            });
        }
        let size_bytes = resp
            .headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| StorageError::Backend {
                status: Some(resp.status.as_u16()),
                message: "HeadObject response without Content-Length".into(),
            })?;
        let text = |name| {
            resp.headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        Ok(Some(ObjectHead {
            size_bytes,
            etag: text(ETAG),
            content_type: text(CONTENT_TYPE),
            last_modified: text(LAST_MODIFIED).as_deref().and_then(parse_http_date),
        }))
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        validate_object_key(key)?;
        let action = DeleteObject::new(&self.bucket, Some(&self.credentials), key);
        let url = action.sign(CONTROL_URL_TTL);
        let resp = self.send(Method::DELETE, url, &[], None).await?;
        // S3 delete is idempotent (204 even if absent); treat 404 the same.
        if resp.status.is_success() || resp.status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(map_error(resp.status.as_u16(), &resp.body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Secret;

    fn cfg(path_style: bool) -> R2Config {
        R2Config {
            endpoint: "https://acct.r2.cloudflarestorage.com".into(),
            bucket: "csl-clips".into(),
            region: "auto".into(),
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: Secret::new("topsecret"),
            path_style,
        }
    }

    #[test]
    fn presigned_part_url_shape_and_ttl_clamp() {
        let store = R2Store::new(&cfg(true)).unwrap();
        let url = store
            .presign_upload_part(
                "clips/u/c.mp4",
                "UPLOAD1",
                3,
                8 * 1024 * 1024,
                Duration::from_secs(86_400),
            )
            .unwrap();
        assert!(url.starts_with("https://acct.r2.cloudflarestorage.com/csl-clips/clips/u/c.mp4?"));
        assert!(url.contains("partNumber=3"));
        assert!(url.contains("uploadId=UPLOAD1"));
        assert!(url.contains("X-Amz-Expires=900"), "{url}");
        assert!(!url.contains("topsecret"));
    }

    fn query(url: &str) -> std::collections::HashMap<String, String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    #[test]
    fn part_url_signs_content_length() {
        // SEC-006: the part size is a signed header, so the same part with another length has
        // another signature (a PUT with a different Content-Length fails verification).
        let store = R2Store::new(&cfg(true)).unwrap();
        let ttl = Duration::from_secs(60);
        let a = store
            .presign_upload_part("clips/u/c.mp4", "U", 1, 5 * 1024 * 1024, ttl)
            .unwrap();
        let b = store
            .presign_upload_part("clips/u/c.mp4", "U", 1, 5 * 1024 * 1024 + 1, ttl)
            .unwrap();
        let (qa, qb) = (query(&a), query(&b));
        assert_eq!(qa["X-Amz-SignedHeaders"], "content-length;host");
        assert_ne!(qa["X-Amz-Signature"], qb["X-Amz-Signature"]);
        assert!(
            store
                .presign_upload_part("clips/u/c.mp4", "U", 1, 0, ttl)
                .is_err()
        );
        assert!(
            store
                .presign_upload_part("clips/u/c.mp4", "U", 1, MAX_PART_SIZE + 1, ttl)
                .is_err()
        );
    }

    #[test]
    fn put_url_signs_type_and_length() {
        let store = R2Store::new(&cfg(true)).unwrap();
        let url = store
            .presign_put(
                "thumbs/u/c.jpg",
                "image/jpeg",
                1234,
                Duration::from_secs(86_400),
            )
            .unwrap();
        let q = query(&url);
        assert_eq!(q["X-Amz-SignedHeaders"], "content-length;content-type;host");
        assert_eq!(q["X-Amz-Expires"], "900");
        assert!(
            store
                .presign_put(
                    "thumbs/u/c.jpg",
                    "image/jpeg\r\nx: y",
                    1,
                    Duration::from_secs(1)
                )
                .is_err()
        );
    }

    #[test]
    fn get_url_pins_response_headers() {
        let store = R2Store::new(&cfg(true)).unwrap();
        let ttl = Duration::from_secs(60);
        let q = query(&store.presign_get("clips/u/c.mp4", ttl).unwrap());
        assert_eq!(q["response-content-disposition"], "attachment");
        assert_eq!(q["response-content-type"], "video/mp4");
        let q = query(&store.presign_get("thumbs/u/c.jpg", ttl).unwrap());
        assert_eq!(q["response-content-type"], "image/jpeg");
        assert!(!q.contains_key("response-content-disposition"));
    }

    #[test]
    fn presigned_get_clamped_to_ten_minutes() {
        let store = R2Store::new(&cfg(false)).unwrap();
        let url = store
            .presign_get("clips/u/c.mp4", Duration::from_secs(3600))
            .unwrap();
        assert!(url.starts_with("https://csl-clips.acct.r2.cloudflarestorage.com/clips/u/c.mp4?"));
        assert!(url.contains("X-Amz-Expires=600"), "{url}");
    }

    #[test]
    fn validation_errors() {
        let store = R2Store::new(&cfg(true)).unwrap();
        let ttl = Duration::from_secs(60);
        assert!(store.presign_upload_part("../x", "u", 1, 1, ttl).is_err());
        assert!(store.presign_upload_part("a/b", "u", 0, 1, ttl).is_err());
        assert!(
            store
                .presign_upload_part("a/b", "u", 10_001, 1, ttl)
                .is_err()
        );
        assert!(store.presign_upload_part("a/b", "", 1, 1, ttl).is_err());
        assert!(store.presign_get("", ttl).is_err());
    }

    #[test]
    fn store_debug_hides_secrets() {
        let store = R2Store::new(&cfg(true)).unwrap();
        let dbg = format!("{store:?}");
        assert!(
            !dbg.contains("topsecret") && !dbg.contains("AKIDEXAMPLE"),
            "{dbg}"
        );
    }

    #[test]
    fn error_mapping() {
        let nosuch = "<Error><Code>NoSuchUpload</Code><Message>gone</Message></Error>";
        assert!(matches!(map_error(404, nosuch), StorageError::NotFound));
        let invalid = "<Error><Code>InvalidPart</Code><Message>bad etag</Message></Error>";
        assert!(matches!(
            map_error(400, invalid),
            StorageError::InvalidRequest(m) if m.contains("InvalidPart")
        ));
        let slow = "<Error><Code>SlowDown</Code><Message>x</Message></Error>";
        assert!(matches!(
            map_error(503, slow),
            StorageError::Backend { status: Some(503), message } if message.starts_with("SlowDown")
        ));
        assert!(matches!(map_error(404, ""), StorageError::NotFound));
        assert!(matches!(
            map_error(500, "plain text"),
            StorageError::Backend {
                status: Some(500),
                ..
            }
        ));
    }

    #[test]
    fn complete_200_with_error_body_is_an_error() {
        let ok = r#"<?xml version="1.0" encoding="UTF-8"?><CompleteMultipartUploadResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Location>l</Location><Bucket>b</Bucket><Key>k</Key><ETag>"abc-2"</ETag></CompleteMultipartUploadResult>"#;
        assert!(check_complete_body(200, ok).is_ok());
        let err = r#"<?xml version="1.0" encoding="UTF-8"?><Error><Code>InternalError</Code><Message>We encountered an internal error. Please try again.</Message></Error>"#;
        assert!(matches!(
            check_complete_body(200, err),
            Err(StorageError::Backend { status: Some(200), message }) if message.starts_with("InternalError")
        ));
        let gone = "<Error><Code>NoSuchUpload</Code><Message>x</Message></Error>";
        assert!(matches!(
            check_complete_body(200, gone),
            Err(StorageError::NotFound)
        ));
        assert!(matches!(
            check_complete_body(200, ""),
            Err(StorageError::Backend { .. })
        ));
    }

    #[test]
    fn copy_source_encoding() {
        assert_eq!(
            encode_copy_source("clips/u/a b+c.mp4"),
            "clips/u/a%20b%2Bc.mp4"
        );
        assert_eq!(encode_copy_source("clips/u/c.mp4"), "clips/u/c.mp4");
    }

    #[test]
    fn xml_tag_extracts() {
        assert_eq!(xml_tag("<A><Code>X</Code></A>", "Code"), Some("X"));
        assert_eq!(xml_tag("<A/>", "Code"), None);
    }
}

/// Parse an RFC 7231 HTTP-date (IMF-fixdate, e.g. `Tue, 15 Nov 1994 08:12:31 GMT`). `None` on
/// anything unparseable or out of `SystemTime` range.
pub(crate) fn parse_http_date(v: &str) -> Option<std::time::SystemTime> {
    let ts = jiff::fmt::rfc2822::parse(v.trim()).ok()?.timestamp();
    std::time::SystemTime::try_from(ts).ok()
}

#[cfg(test)]
mod http_date_tests {
    use super::parse_http_date;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn parses_imf_fixdate() {
        assert_eq!(
            parse_http_date("Tue, 15 Nov 1994 08:12:31 GMT"),
            Some(UNIX_EPOCH + Duration::from_secs(784_887_151))
        );
        assert_eq!(
            parse_http_date(" Thu, 01 Jan 1970 00:00:00 GMT "),
            Some(UNIX_EPOCH)
        );
    }

    #[test]
    fn garbage_is_none() {
        for v in [
            "",
            "yesterday",
            "2026-12-07T10:00:00Z",
            "Tue, 99 Nov 1994 08:12:31 GMT",
        ] {
            assert_eq!(parse_http_date(v), None, "{v:?}");
        }
    }
}
