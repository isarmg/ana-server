//! Compose platform, account, administrator, and media HTTP routes.

pub(crate) mod admission;
mod resources;
mod uploads;

use std::sync::Arc;

use ana_protocol::API_BASE_PATH;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    routing::{get, post, put},
};
use sqlx::SqlitePool;

use crate::{
    account_login, admin, api_access, auth::require_auth, config::Config,
    database_definition::APPLICATION, error::AppError, library, login_admission::LoginAdmission,
    metrics, storage::LocalStorage,
};

use self::admission::UploadAdmission;

#[derive(Clone)]
pub struct AppState {
    pub web_directory: Option<Arc<crate::platform::web_assets::DirectoryAssets>>,
    pub pool: SqlitePool,
    pub storage: LocalStorage,
    pub config: Arc<Config>,
    pub login_admission: LoginAdmission,
    pub upload_admission: UploadAdmission,
    pub completion_admission: UploadAdmission,
    pub administrator: Arc<
        crate::platform::admin_core::AdministratorService<
            crate::platform::admin_sqlite::SqliteAdministratorStore,
        >,
    >,
    pub administrator_origin: crate::platform::admin_axum::AdministratorOriginPolicy,
}

pub fn router(
    state: AppState,
    runtime: crate::platform::server_runtime::RuntimeHandle,
) -> Result<Router, AppError> {
    const JSON_BODY_LIMIT: usize = 256 * 1024;
    let protected = Router::new()
        .route("/auth/logout", post(account_login::logout))
        .merge(uploads::router())
        .merge(resources::router())
        .merge(library::router())
        .route(
            "/api-keys",
            get(api_access::list_api_keys).post(api_access::create_api_key),
        )
        .route(
            "/api-keys/{id}",
            axum::routing::delete(api_access::revoke_api_key),
        )
        .route("/audit-events", get(api_access::audit_events))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let admin_protected = Router::new()
        .route("/api/v1/admin/overview", get(admin::overview))
        .route("/api/v1/admin/logs", get(admin::logs))
        .route("/api/v1/admin/users", post(admin::create_user))
        .route(
            "/api/v1/admin/users/{id}",
            get(admin::get_user).put(admin::update_user),
        )
        .route(
            "/api/v1/admin/users/{id}/password",
            put(admin::set_user_password),
        )
        .route(
            "/api/v1/admin/instances/{id}/revoke",
            post(admin::revoke_instance),
        )
        .route(
            "/api/v1/admin/instances/{id}",
            axum::routing::delete(admin::remove_instance),
        )
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            admin::require_admin,
        ));

    let mobile_api = Router::new()
        .route(
            "/auth/login",
            post(account_login::login).layer(DefaultBodyLimit::max(
                crate::login_admission::LOGIN_BODY_LIMIT_BYTES,
            )),
        )
        .merge(protected);

    let sensitive = Router::new()
        .route("/metrics", get(metrics::prometheus))
        .route("/admin", get(admin::web_page))
        .route("/admin/", get(admin::web_page))
        .route("/admin/assets/{*path}", get(admin::web_page))
        .nest(API_BASE_PATH, mobile_api)
        .merge(admin_protected);

    let platform = crate::platform::server_runtime::platform_router(
        runtime,
        APPLICATION,
        state.administrator_origin,
        Arc::clone(&state.administrator),
    )
    .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let product = sensitive
        .layer(DefaultBodyLimit::max(JSON_BODY_LIMIT))
        .with_state(state);
    Ok(Router::new()
        .merge(platform)
        .merge(product)
        .fallback(|| async { AppError::not_found("Not Found") })
        .method_not_allowed_fallback(|| async {
            AppError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
        })
        .layer(axum::middleware::from_fn(log_request)))
}

async fn log_request(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use tracing::Instrument;
    let request_id = request
        .extensions()
        .get::<crate::platform::contracts::RequestId>()
        .map(|value| value.as_str().to_owned())
        .unwrap_or_default();
    let span = tracing::info_span!("http.request", request_id = request_id.as_str());
    async move {
        let started = std::time::Instant::now();
        let response = next.run(request).await;
        tracing::info!(
            event = "ana-server.http.completed",
            component = "http",
            status = response.status().as_u16() as u64,
            duration_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
        );
        response
    }
    .instrument(span)
    .await
}
