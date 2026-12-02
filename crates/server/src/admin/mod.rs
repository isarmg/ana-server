mod accounts;
mod devices;
mod logs;
mod web;

#[cfg(test)]
pub(crate) use accounts::{OverviewQuery, UpdateUserRequest};
pub(crate) use accounts::{create_user, get_user, overview, set_user_password, update_user};
pub(crate) use devices::{remove_instance, revoke_instance};
pub(crate) use logs::logs;
pub(crate) use web::web_page;

use axum::{
    extract::{Request, State},
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};

use crate::{database_definition::APPLICATION, routes::AppState};

// Administrator JSON is consumed as exact JavaScript integers.
const MAX_JSON_INTEGER: i64 = (1_i64 << 53) - 1;

pub(crate) async fn require_admin(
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
