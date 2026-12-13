//! Request identity is installed before Axum routing. Large and streaming
//! media responses never enter the bounded error-correlation path.
use axum::{
    Json,
    extract::Request,
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::FutureExt;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

fn new_request_id() -> String {
    static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let counter = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        bytes[..8].copy_from_slice(&counter.to_be_bytes());
        bytes[8..].copy_from_slice(&(elapsed as u64).to_be_bytes());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn request_error(status: StatusCode, code: &'static str, request_id: &str) -> Response {
    let mut response = (
        status,
        Json(serde_json::json!({
            "code": code,
            "message": code.replace('.', " "),
            "request_id": request_id,
            "retryable": false,
            "details": {},
        })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private, max-age=0"),
    );
    response
}

pub fn request_service<S>(
    inner: S,
) -> tower::util::BoxCloneSyncService<Request, Response, std::convert::Infallible>
where
    S: tower::Service<Request, Response = Response, Error = std::convert::Infallible>
        + Clone
        + Send
        + Sync
        + 'static,
    S::Future: Send,
{
    tower::util::BoxCloneSyncService::new(tower::service_fn(move |request| {
        let inner = inner.clone();
        async move { Ok::<_, std::convert::Infallible>(request_id_boundary(request, inner).await) }
    }))
}

async fn request_id_boundary<S>(mut request: Request, inner: S) -> Response
where
    S: tower::Service<Request, Response = Response, Error = std::convert::Infallible>,
{
    use tower::ServiceExt;
    static HEADER: axum::http::HeaderName = axum::http::HeaderName::from_static("x-request-id");
    let mut supplied = request.headers().get_all(&HEADER).iter();
    let request_id = match (supplied.next(), supplied.next()) {
        (None, None) => new_request_id(),
        (Some(one), None) => match one.to_str() {
            Ok(value) if crate::platform::error::RequestId::new(value).is_ok() => value.to_owned(),
            _ => {
                return request_error(
                    StatusCode::BAD_REQUEST,
                    "request.invalid_id",
                    &new_request_id(),
                );
            }
        },
        _ => {
            return request_error(
                StatusCode::BAD_REQUEST,
                "request.duplicate_id",
                &new_request_id(),
            );
        }
    };
    request.extensions_mut().insert(request_id.clone());
    request.extensions_mut().insert(
        crate::platform::contracts::RequestId::new(request_id.clone())
            .expect("validated request ID"),
    );
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        request.headers_mut().insert(HEADER.clone(), value);
    }
    let mut response = match std::panic::AssertUnwindSafe(inner.oneshot(request))
        .catch_unwind()
        .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(never)) => match never {},
        Err(_) => request_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "platform.internal",
            &request_id,
        ),
    };
    response = correlate_error_response(response, &request_id).await;
    response.headers_mut().insert(
        "x-service",
        HeaderValue::from_static(crate::database_definition::APPLICATION),
    );
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert(HEADER.clone(), value);
    }
    response
}

/// Correlation of flat JSON errors is bounded even when a product accidentally
/// returns a streaming error. Success/download bodies never enter this path.
async fn correlate_error_response(response: Response, request_id: &str) -> Response {
    use axum::http::header;
    const MAX_ERROR_BYTES: usize = 16 * 1024;
    if !(response.status().is_client_error() || response.status().is_server_error())
        || response.headers().contains_key(header::CONTENT_ENCODING)
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| {
                value.to_str().is_ok_and(|value| {
                    value
                        .split(';')
                        .next()
                        .is_some_and(|mime| mime.trim() == "application/json")
                })
            })
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match tokio::time::timeout(
        Duration::from_secs(1),
        axum::body::to_bytes(body, MAX_ERROR_BYTES),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        _ => {
            return request_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "platform.internal",
                request_id,
            );
        }
    };
    let Ok(mut error) = serde_json::from_slice::<crate::platform::contracts::ErrorEnvelope>(&bytes)
    else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    error.request_id =
        Some(crate::platform::contracts::RequestId::new(request_id).expect("validated request ID"));
    let Ok(bytes) = serde_json::to_vec(&error) else {
        return request_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "platform.internal",
            request_id,
        );
    };
    if bytes.len() > MAX_ERROR_BYTES {
        return request_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "platform.internal",
            request_id,
        );
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    parts
        .headers
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use tower::ServiceExt;
    #[test]
    fn request_ids_are_bounded_random_hex() {
        let id = new_request_id();
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn request_policy_injects_one_id_and_redacts_handler_panics() {
        let app = Router::new()
            .route(
                "/echo",
                get(|headers: axum::http::HeaderMap| async move {
                    headers["x-request-id"].to_str().unwrap().to_owned()
                }),
            )
            .route(
                "/panic",
                get(|| async {
                    panic!("password=secret /private/database.sqlite");
                    #[allow(unreachable_code)]
                    StatusCode::OK
                }),
            );
        let app = request_service(app);
        let response = app
            .clone()
            .oneshot(
                Request::get("/echo")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let id = response.headers()["x-request-id"]
            .to_str()
            .unwrap()
            .to_owned();
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), id.as_bytes());
        let response = app
            .oneshot(
                Request::get("/panic")
                    .header("x-request-id", "trace-123")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()["x-request-id"], "trace-123");
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let error: crate::platform::contracts::ErrorEnvelope =
            serde_json::from_slice(&body).unwrap();
        assert_eq!(error.code.as_str(), "platform.internal");
        assert_eq!(error.request_id.unwrap().as_str(), "trace-123");
        assert!(!String::from_utf8_lossy(&body).contains("secret"));
    }

    #[tokio::test]
    async fn invalid_and_duplicate_ids_use_strict_error_envelopes() {
        let app = Router::new().route("/", get(|| async { StatusCode::OK }));
        let app = request_service(app);
        for duplicate in [false, true] {
            let mut request = Request::get("/").body(axum::body::Body::empty()).unwrap();
            request.headers_mut().insert(
                "x-request-id",
                HeaderValue::from_static(if duplicate {
                    "valid-123"
                } else {
                    "contains spaces"
                }),
            );
            if duplicate {
                request
                    .headers_mut()
                    .append("x-request-id", HeaderValue::from_static("valid-123"));
            }
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let id = response.headers()["x-request-id"]
                .to_str()
                .unwrap()
                .to_owned();
            let body = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let error: crate::platform::contracts::ErrorEnvelope =
                serde_json::from_slice(&body).unwrap();
            assert_eq!(error.request_id.unwrap().as_str(), id);
            assert_eq!(
                error.code.as_str(),
                if duplicate {
                    "request.duplicate_id"
                } else {
                    "request.invalid_id"
                }
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn product_error_correlation_is_consistent_and_bounded() {
        let app = request_service(
            Router::new()
                .route(
                    "/error",
                    get(|request: Request| async move {
                        assert_eq!(request.extensions().get::<String>().unwrap(), "trace-123");
                        assert_eq!(
                            request
                                .extensions()
                                .get::<crate::platform::contracts::RequestId>()
                                .unwrap()
                                .as_str(),
                            "trace-123"
                        );
                        (
                            StatusCode::CONFLICT,
                            Json(serde_json::json!({
                                "code": "conflict", "message": "The operation conflicts.",
                                "retryable": false, "request_id": "stale-id", "details": {}
                            })),
                        )
                            .into_response()
                    }),
                )
                .route(
                    "/large",
                    get(|| async {
                        (
                            StatusCode::BAD_REQUEST,
                            [("content-type", "application/json")],
                            "x".repeat(16 * 1024 + 1),
                        )
                            .into_response()
                    }),
                )
                .route(
                    "/stalled",
                    get(|| async {
                        let body = axum::body::Body::from_stream(futures_util::stream::pending::<
                            Result<Vec<u8>, std::convert::Infallible>,
                        >());
                        (
                            StatusCode::BAD_REQUEST,
                            [("content-type", "application/json")],
                            body,
                        )
                            .into_response()
                    }),
                )
                .route(
                    "/other",
                    get(|| async {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({"business": "value"})),
                        )
                            .into_response()
                    }),
                ),
        );
        for path in ["/error", "/large", "/stalled", "/other"] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(path)
                        .header("x-request-id", "trace-123")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.headers()["x-request-id"], "trace-123");
            let status = response.status();
            if path != "/other" {
                assert!(
                    response.headers()["cache-control"]
                        .to_str()
                        .unwrap()
                        .split(',')
                        .any(|directive| directive.trim() == "no-store")
                );
            }
            let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024)
                .await
                .unwrap();
            if path == "/other" {
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                    serde_json::json!({"business": "value"})
                );
            } else {
                let error: crate::platform::contracts::ErrorEnvelope =
                    serde_json::from_slice(&bytes).unwrap();
                assert_eq!(error.request_id.unwrap().as_str(), "trace-123");
                assert_eq!(
                    status,
                    if path == "/error" {
                        StatusCode::CONFLICT
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                );
            }
        }
    }
}
