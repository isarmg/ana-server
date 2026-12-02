mod reads;
mod writes;

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;

use crate::{
    error::AppError,
    platform::server_http::{ContractJson, ContractPath, ContractQuery},
    routes::AppState,
};
use uuid::Uuid;

pub(crate) use reads::OverviewQuery;
use reads::{AdminUser, Overview};
use writes::UserProfile;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUserRequest {
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
    basis: Option<UserProfile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateUserRequest {
    username: String,
    password: String,
    display_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetUserPasswordRequest {
    password: String,
    username: Option<String>,
}

pub(crate) async fn overview(
    State(state): State<AppState>,
    ContractQuery(query): ContractQuery<OverviewQuery>,
) -> Result<Json<Overview>, AppError> {
    Ok(Json(reads::load_overview(&state.pool, query).await?))
}

pub(crate) async fn get_user(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
) -> Result<Json<AdminUser>, AppError> {
    Ok(Json(reads::load_user(&state.pool, id).await?))
}

pub(crate) async fn create_user(
    State(state): State<AppState>,
    ContractJson(request): ContractJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<AdminUser>), AppError> {
    let id = writes::create_user(&state, request).await?;
    Ok((
        StatusCode::CREATED,
        Json(reads::load_user(&state.pool, id).await?),
    ))
}

pub(crate) async fn set_user_password(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<SetUserPasswordRequest>,
) -> Result<StatusCode, AppError> {
    writes::set_user_password(&state, id, request).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn update_user(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<UpdateUserRequest>,
) -> Result<Json<AdminUser>, AppError> {
    writes::update_user(&state, id, request).await?;
    Ok(Json(reads::load_user(&state.pool, id).await?))
}

fn valid_display_name(value: &str) -> bool {
    (1..=32).contains(&value.chars().count()) && !value.chars().any(char::is_control)
}
