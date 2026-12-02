use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    io::{BufRead, BufReader, Seek},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use crate::platform::server_http::ContractPath;
use crate::{auth::AuthContext, error::AppError, routes::AppState};
use axum::{
    body::{Body, Bytes},
    extract::{Extension, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use image::ImageDecoder;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct MediaObject {
    account_path: String,
    storage_path: String,
    stored_size: i64,
    content_blake3: String,
    mime_type: String,
}

async fn load_object(
    state: &AppState,
    account_id: Uuid,
    resource_id: Uuid,
) -> Result<MediaObject, AppError> {
    sqlx::query_as(
        r#"
        SELECT ac.storage_path AS account_path, b.storage_path, b.stored_size,
               b.content_blake3, r.mime_type
        FROM resources r
        JOIN assets a ON a.id = r.asset_id
        JOIN accounts ac ON ac.id = a.account_id
        JOIN blobs b ON b.id = r.blob_id
        WHERE r.id = ? AND a.account_id = ?
        "#,
    )
    .bind(resource_id)
    .bind(account_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("resource not found"))
}

fn matches_if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value.split(',').any(|candidate| {
                let candidate = candidate.trim();
                candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
            })
        })
    })
}

fn set_cache_headers(response: &mut Response, etag: &str) -> Result<(), AppError> {
    let headers = response.headers_mut();
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(etag).map_err(|_| AppError::conflict("invalid media hash"))?,
    );
    // A resource ID and its preview URL survive replacement of the original.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=0, must-revalidate"),
    );
    Ok(())
}

fn range(value: &str, size: u64) -> Result<(u64, u64), ()> {
    let value = value.strip_prefix("bytes=").ok_or(())?;
    if value.contains(',') || size == 0 {
        return Err(());
    }
    let (start, end) = value.split_once('-').ok_or(())?;
    if start.is_empty() {
        let suffix: u64 = end.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let length = suffix.min(size);
        return Ok((size - length, length));
    }
    let start: u64 = start.parse().map_err(|_| ())?;
    let end = if end.is_empty() {
        size - 1
    } else {
        end.parse::<u64>().map_err(|_| ())?.min(size - 1)
    };
    if start >= size || end < start {
        return Err(());
    }
    Ok((start, end - start + 1))
}

pub async fn content(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(id): ContractPath<Uuid>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let object = load_object(&state, auth.account_id, id).await?;
    let (file, size) = state
        .storage
        .open_blob(&object.account_path, &object.storage_path)?;
    if u64::try_from(object.stored_size).ok() != Some(size) {
        return Err(AppError::conflict("stored resource size mismatch"));
    }
    let etag = format!("\"{}\"", object.content_blake3);
    let mut response = if matches_if_none_match(&headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let honor = method == Method::GET
            && headers
                .get(header::IF_RANGE)
                .is_none_or(|v| v.to_str().ok() == Some(etag.as_str()));
        let selected = if honor {
            let mut requested = headers.get_all(header::RANGE).iter();
            requested.next().map(|value| {
                if requested.next().is_some() {
                    return Err(());
                }
                range(value.to_str().map_err(|_| ())?, size)
            })
        } else {
            None
        };
        match selected {
            Some(Err(())) => {
                let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                r.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
                );
                r
            }
            value => {
                let (start, length) = value.and_then(Result::ok).unwrap_or((0, size));
                let body = if method == Method::HEAD {
                    Body::empty()
                } else {
                    let mut file = tokio::fs::File::from_std(file);
                    if start != 0 {
                        file.seek(std::io::SeekFrom::Start(start)).await?;
                    }
                    Body::from_stream(ReaderStream::new(file.take(length)))
                };
                let mut r = body.into_response();
                if value.is_some() {
                    *r.status_mut() = StatusCode::PARTIAL_CONTENT;
                    r.headers_mut().insert(
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!(
                            "bytes {start}-{}/{size}",
                            start + length - 1
                        ))
                        .unwrap(),
                    );
                }
                r.headers_mut().insert(
                    header::CONTENT_LENGTH,
                    HeaderValue::from_str(&length.to_string()).unwrap(),
                );
                r
            }
        }
    };
    set_cache_headers(&mut response, &etag)?;
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&object.mime_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        "x-ana-server-storage-encoding",
        HeaderValue::from_static("plain-v1"),
    );
    Ok(response)
}

const PREVIEW_DECODERS: u32 = 2;
const PREVIEW_CACHE_BYTES: usize = 64 * 1024 * 1024;
static PREVIEW_WORK: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(PREVIEW_DECODERS as usize)));
static PREVIEWS: LazyLock<Mutex<PreviewCache>> =
    LazyLock::new(|| Mutex::new(PreviewCache::default()));

#[derive(Default)]
struct PreviewCache {
    by_key: HashMap<String, Bytes>,
    order: VecDeque<String>,
    bytes: usize,
}

impl PreviewCache {
    fn insert(&mut self, key: String, bytes: Bytes, limit: usize) {
        let Entry::Vacant(entry) = self.by_key.entry(key) else {
            // Simultaneous cache misses can finish with the same preview.
            return;
        };
        self.order.push_back(entry.key().clone());
        self.bytes += bytes.len();
        entry.insert(bytes);
        while self.bytes > limit {
            let oldest = self
                .order
                .pop_front()
                .expect("cached preview has a FIFO entry");
            self.bytes -= self
                .by_key
                .remove(&oldest)
                .expect("FIFO entry has cached bytes")
                .len();
        }
    }
}

fn cached_preview(key: &str) -> Option<Bytes> {
    PREVIEWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .by_key
        .get(key)
        .cloned()
}

fn jpeg_preview_response(bytes: Bytes) -> Response {
    ([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response()
}

#[cfg(test)]
pub(crate) async fn reserve_preview_workers_for_test() -> OwnedSemaphorePermit {
    PREVIEW_WORK
        .clone()
        .acquire_many_owned(PREVIEW_DECODERS)
        .await
        .unwrap()
}

async fn run_preview_worker(
    permit: OwnedSemaphorePermit,
    work: impl FnOnce() -> image::ImageResult<Bytes> + Send + 'static,
) -> Result<Bytes, AppError> {
    tokio::task::spawn_blocking(move || {
        // The blocking decoder continues after its HTTP waiter is cancelled.
        // Keep admission until that decoder has actually finished.
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| AppError::conflict("preview worker failed"))?
    .map_err(|_| {
        AppError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "image format or dimensions unsupported; use original",
        )
    })
}

fn encode_jpeg_preview(
    source: impl BufRead + Seek,
    mut limits: image::Limits,
) -> image::ImageResult<Bytes> {
    let mut reader = image::ImageReader::new(source).with_guessed_format()?;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    // The orientation-aware decoder path must reserve the decoded buffer just
    // as ImageReader::decode does.
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut decoded = image::DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    let small = decoded.thumbnail(1600, 1600).into_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85).encode_image(&small)?;
    Ok(Bytes::from(bytes))
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(id): ContractPath<Uuid>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let object = load_object(&state, auth.account_id, id).await?;
    if !object.mime_type.starts_with("image/") {
        return Err(AppError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "preview requires an image",
        ));
    }
    let key = format!(
        "{}:{}:preview1600-v1",
        auth.account_id, object.content_blake3
    );
    let etag = format!("\"{key}\"");
    let mut response = if matches_if_none_match(&headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else if let Some(bytes) = cached_preview(&key) {
        jpeg_preview_response(bytes)
    } else {
        let permit = PREVIEW_WORK
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AppError::conflict("preview worker unavailable"))?;
        // A queued request may have been filled while it waited for a decoder.
        let bytes = if let Some(bytes) = cached_preview(&key) {
            bytes
        } else {
            let (file, size) = state
                .storage
                .open_blob(&object.account_path, &object.storage_path)?;
            let bytes = run_preview_worker(permit, move || {
                let mut limits = image::Limits::default();
                limits.max_alloc = Some(256 * 1024 * 1024);
                limits.max_image_width = Some(20000);
                limits.max_image_height = Some(20000);
                // Some decoders load the entire encoded source into memory.
                limits.reserve(size)?;
                encode_jpeg_preview(BufReader::new(file), limits)
            })
            .await?;
            PREVIEWS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, bytes.clone(), PREVIEW_CACHE_BYTES);
            bytes
        };
        jpeg_preview_response(bytes)
    };
    set_cache_headers(&mut response, &etag)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_cache_keeps_one_entry_per_key_and_evicts_in_arrival_order() {
        let mut cache = PreviewCache::default();
        cache.insert("first".into(), Bytes::from_static(b"123"), 6);
        cache.insert("second".into(), Bytes::from_static(b"456"), 6);
        cache.insert("first".into(), Bytes::from_static(b"duplicate"), 6);
        assert_eq!(cache.by_key["first"].as_ref(), b"123");
        assert_eq!(cache.bytes, 6);

        cache.insert("third".into(), Bytes::from_static(b"789"), 6);
        assert!(!cache.by_key.contains_key("first"));
        assert_eq!(cache.by_key["second"].as_ref(), b"456");
        assert_eq!(cache.by_key["third"].as_ref(), b"789");
        assert_eq!(cache.bytes, 6);
    }

    #[tokio::test]
    async fn cancelled_preview_waiter_keeps_the_running_decoder_admitted() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = slots.clone().acquire_owned().await.unwrap();
        let (started, began) = tokio::sync::oneshot::channel();
        let (finish, wait_finish) = std::sync::mpsc::channel();
        let caller = tokio::spawn(run_preview_worker(permit, move || {
            started.send(()).unwrap();
            wait_finish.recv().unwrap();
            Ok(Bytes::from_static(&[1]))
        }));
        began.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert_eq!(slots.available_permits(), 0);
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                slots.clone().acquire_owned(),
            )
            .await
            .is_err()
        );
        finish.send(()).unwrap();
        let permit = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            slots.clone().acquire_owned(),
        )
        .await
        .unwrap()
        .unwrap();
        drop(permit);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn rejected_preview_decode_releases_its_admission() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = slots.clone().acquire_owned().await.unwrap();
        assert!(
            run_preview_worker(
                permit,
                || Err(std::io::Error::other("invalid image").into())
            )
            .await
            .is_err()
        );
        assert_eq!(slots.available_permits(), 1);
    }

    #[test]
    fn preview_reserves_decoded_pixels_before_allocation() {
        let mut encoded = Vec::new();
        let pixels = image::RgbImage::new(16, 16);
        image::codecs::jpeg::JpegEncoder::new(&mut encoded)
            .encode_image(&pixels)
            .unwrap();
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(16 * 16 * 3 - 1);
        let error = encode_jpeg_preview(std::io::Cursor::new(encoded), limits).unwrap_err();
        assert!(matches!(
            error,
            image::ImageError::Limits(error)
                if error.kind() == image::error::LimitErrorKind::InsufficientMemory
        ));
    }

    #[test]
    fn byte_ranges_cover_seek_suffix_and_rejection() {
        assert_eq!(range("bytes=2-5", 10), Ok((2, 4)));
        assert_eq!(range("bytes=6-", 10), Ok((6, 4)));
        assert_eq!(range("bytes=-3", 10), Ok((7, 3)));
        assert_eq!(range("bytes=0-99", 10), Ok((0, 10)));
        for value in [
            "bytes=10-",
            "bytes=5-2",
            "bytes=-0",
            "bytes=0-1,3-4",
            "bytes=x-y",
        ] {
            assert!(range(value, 10).is_err());
        }
        assert!(range("bytes=0-", 0).is_err());
    }
}
