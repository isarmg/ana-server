//! HTTP request contracts and service identification shared by the API routes.

mod extractors;
#[cfg(test)]
pub use extractors::request_context_middleware;
pub use extractors::{ContractJson, ContractPath, ContractQuery};

use axum::{
    extract::{Request, State},
    http::HeaderValue,
    middleware::Next,
    response::Response,
};

const SERVICE_IDENTITY_HEADER: &str = "x-service";

/// Response identity comes from the product that owns this router. Validate
/// the service name before installing the middleware; invalid names fail
/// closed because a status caller requires the header to match exactly.
pub async fn service_identity_middleware(
    State(service): State<String>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&service) {
        response
            .headers_mut()
            .insert(SERVICE_IDENTITY_HEADER, value);
    }
    response
}
