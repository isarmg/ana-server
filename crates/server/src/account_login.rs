use crate::platform::{admin_auth, server_http::ContractJson};
use ana_protocol::{LoginRequest, LoginResponse};
use axum::{
    Json,
    extract::{Extension, State},
    http::{HeaderName, StatusCode, header},
};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::{audit, auth::AuthContext, error::AppError, routes::AppState};

const DUMMY_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$5ZQ3RjSgS3eazD2qv8ZO2Cm50ONQ2RplT/MMLbScSMU";
const MAX_ACTIVE_DEVICES: i64 = 32;

fn bearer_token() -> Result<String, AppError> {
    admin_auth::random_token().map_err(|_| credential_worker_failed())
}

pub(crate) fn validate_username(username: &str) -> Result<(), AppError> {
    admin_auth::require_canonical_administrator_username(username)
        .map_err(|error| AppError::bad_request(error.to_string()))
}

pub(crate) async fn hash_password(state: &AppState, password: String) -> Result<String, AppError> {
    admin_auth::validate_password(&password)
        .map_err(|error| AppError::bad_request(error.to_string()))?;
    let work = state.login_admission.acquire_password_work()?;
    work.run(move || admin_auth::hash_password(&password))
        .await
        .map_err(|_| credential_worker_failed())?
        .map_err(|_| credential_worker_failed())
}

pub(crate) async fn login(
    State(state): State<AppState>,
    ContractJson(request): ContractJson<LoginRequest>,
) -> Result<([(HeaderName, &'static str); 1], Json<LoginResponse>), AppError> {
    let LoginRequest {
        username,
        password,
        device_name,
        platform,
        device_id,
    } = request;
    let device_name = device_name.trim();
    let platform = platform.trim();
    validate_username(&username).map_err(|_| AppError::unauthorized())?;
    if !valid_device_text(device_name, 64) || !valid_device_text(platform, 32) {
        return Err(AppError::bad_request("invalid device_name or platform"));
    }
    let work = state.login_admission.acquire_password_work()?;
    let account: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT a.id,c.password_hash FROM accounts a JOIN account_credentials c ON c.account_id=a.id \
         WHERE a.username=?",
    )
    .bind(&username)
    .fetch_optional(&state.pool)
    .await?;
    state
        .login_admission
        .check_password_attempt(account.as_ref().map(|(id, _)| *id))?;
    let verified_account = work
        .run(move || {
            let encoded = account
                .as_ref()
                .map_or(DUMMY_PASSWORD_HASH, |(_, hash)| hash.as_str());
            if admin_auth::verify_password(&password, encoded) {
                account
            } else {
                None
            }
        })
        .await
        .map_err(|_| credential_worker_failed())?;
    let (account_id, password_hash) = verified_account.ok_or_else(AppError::unauthorized)?;

    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let credentials_unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts a JOIN account_credentials c ON c.account_id=a.id \
         WHERE a.id=? AND a.username=? AND c.password_hash=?)",
    )
    .bind(account_id)
    .bind(username)
    .bind(password_hash)
    .fetch_one(&mut *transaction)
    .await?;
    if !credentials_unchanged {
        return Err(AppError::unauthorized());
    }
    let bearer_token = bearer_token()?;
    let token_hash: [u8; 32] = Sha256::digest(bearer_token.as_bytes()).into();
    let device_id = sign_in_device(
        &mut transaction,
        account_id,
        device_id,
        device_name,
        platform,
        &token_hash,
    )
    .await?;
    audit::record_event(
        &mut transaction,
        account_id,
        ("device", Some(device_id)),
        "account.login",
        (Some("device"), Some(device_id)),
    )
    .await?;
    transaction.commit().await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(LoginResponse {
            account_id,
            device_id,
            bearer_token,
        }),
    ))
}

async fn sign_in_device(
    connection: &mut SqliteConnection,
    account_id: Uuid,
    device_id: Option<Uuid>,
    name: &str,
    platform: &str,
    token_hash: &[u8; 32],
) -> Result<Uuid, AppError> {
    if let Some(id) = device_id {
        let updated = sqlx::query(
            "UPDATE devices SET name=?,platform=?,token_hash=?,last_seen_at=datetime('now') \
             WHERE id=? AND account_id=? AND status='active'",
        )
        .bind(name)
        .bind(platform)
        .bind(token_hash.as_slice())
        .bind(id)
        .bind(account_id)
        .execute(&mut *connection)
        .await?;
        if updated.rows_affected() != 0 {
            return Ok(id);
        }
        let revoked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id=? AND account_id=? AND status='revoked')",
        )
        .bind(id)
        .bind(account_id)
        .fetch_one(&mut *connection)
        .await?;
        if revoked {
            return Err(AppError::conflict("this device has been revoked"));
        }
    }

    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO devices(id,account_id,name,platform,token_hash,status,created_at,last_seen_at) \
         SELECT ?1,?2,?3,?4,?5,'active',datetime('now'),datetime('now') \
         WHERE NOT EXISTS(SELECT 1 FROM devices WHERE account_id=?2 AND status='active' \
                          LIMIT 1 OFFSET ?6)",
    )
    .bind(id)
    .bind(account_id)
    .bind(name)
    .bind(platform)
    .bind(token_hash.as_slice())
    .bind(MAX_ACTIVE_DEVICES - 1)
    .execute(connection)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::conflict("active device limit reached"));
    }
    Ok(id)
}

pub(crate) async fn logout(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<StatusCode, AppError> {
    auth.logout_device(&state.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn valid_device_text(value: &str, maximum: usize) -> bool {
    (1..=maximum).contains(&value.chars().count()) && !value.chars().any(char::is_control)
}

fn credential_worker_failed() -> AppError {
    AppError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "credential operation failed",
    )
}
