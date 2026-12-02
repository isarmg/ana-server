mod accounts;
mod devices;
mod logs;
mod web;

#[cfg(test)]
pub(crate) use accounts::{
    OverviewQuery, UpdateUserRequest, overview, set_user_password, update_user,
};
#[cfg(test)]
pub(crate) use devices::{remove_instance, revoke_instance};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, post, put},
};

use crate::{database_definition::APPLICATION, routes::AppState};

// Administrator JSON is consumed as exact JavaScript integers.
const MAX_JSON_INTEGER: i64 = (1_i64 << 53) - 1;

pub(crate) fn router(state: &AppState) -> Router<AppState> {
    let protected = Router::new()
        .route("/api/v1/admin/overview", get(accounts::overview))
        .route("/api/v1/admin/logs", get(logs::logs))
        .route("/api/v1/admin/users", post(accounts::create_user))
        .route(
            "/api/v1/admin/users/{id}",
            get(accounts::get_user).put(accounts::update_user),
        )
        .route(
            "/api/v1/admin/users/{id}/password",
            put(accounts::set_user_password),
        )
        .route(
            "/api/v1/admin/instances/{id}/revoke",
            post(devices::revoke_instance),
        )
        .route(
            "/api/v1/admin/instances/{id}",
            delete(devices::remove_instance),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin));
    Router::new()
        .route("/admin", get(web::web_page))
        .route("/admin/", get(web::web_page))
        .route("/admin/assets/{*path}", get(web::web_page))
        .merge(protected)
}

async fn require_admin(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let identity = match crate::platform::admin_axum::authenticate_request(
        &state.administrator,
        request.headers(),
        request.uri(),
        request.method(),
        APPLICATION,
        state.administrator_origin,
    )
    .await
    {
        Ok(identity) => identity,
        Err(response) => return *response,
    };
    request.extensions_mut().insert(identity);
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
