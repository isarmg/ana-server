//! The generated inventory and bytes are part of this executable.

include!(concat!(env!("OUT_DIR"), "/ana-server-web-assets.rs"));

pub(crate) fn verify() -> anyhow::Result<()> {
    crate::platform::web_assets::verify_embedded(ASSETS, MANIFEST, DIGEST)
}

pub(crate) fn response(
    path: &str,
    method: &axum::http::Method,
    headers: &axum::http::HeaderMap,
) -> axum::response::Response {
    crate::platform::web_assets::response(ASSETS, path, method, headers).map(axum::body::Body::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, Method, StatusCode, header};

    #[tokio::test]
    async fn embedded_script_serves_verified_bytes_head_and_304() {
        let script = ASSETS
            .iter()
            .find(|asset| asset.path.ends_with(".js"))
            .unwrap();
        let mut headers = HeaderMap::new();
        let get = response(script.path, &Method::GET, &headers);
        assert_eq!(get.status(), StatusCode::OK);
        assert_eq!(get.headers()[header::CONTENT_TYPE], script.content_type);
        let etag = get.headers()[header::ETAG].clone();
        let body = axum::body::to_bytes(get.into_body(), script.bytes.len())
            .await
            .unwrap();
        assert_eq!(body.as_ref(), script.bytes);
        let head = response(script.path, &Method::HEAD, &headers);
        assert_eq!(
            head.headers()[header::CONTENT_LENGTH].to_str().unwrap(),
            script.bytes.len().to_string()
        );
        assert!(
            axum::body::to_bytes(head.into_body(), 0)
                .await
                .unwrap()
                .is_empty()
        );
        headers.insert(header::IF_NONE_MATCH, etag);
        let unchanged = response(script.path, &Method::GET, &headers);
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
        assert!(
            axum::body::to_bytes(unchanged.into_body(), 0)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
