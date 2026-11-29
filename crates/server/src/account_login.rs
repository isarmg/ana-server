use crate::platform::{admin_auth, server_http::ContractJson};
use ana_protocol::{LoginRequest, LoginResponse};
use axum::{
    Json,
    extract::{Extension, State},
    http::{HeaderName, StatusCode, header},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{auth::AuthContext, error::AppError, routes::AppState};

const DUMMY_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$5ZQ3RjSgS3eazD2qv8ZO2Cm50ONQ2RplT/MMLbScSMU";
const MAX_ACTIVE_DEVICES: i64 = 32;

fn bearer_token() -> Result<String, AppError> {
    admin_auth::random_token().map_err(|_| credential_worker_failed())
}

pub(crate) fn validate_username(username: &str) -> Result<(), AppError> {
    if (3..=64).contains(&username.len())
        && username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        Ok(())
    } else {
        Err(AppError::bad_request(
            "username must contain 3 to 64 letters, digits, dots, dashes or underscores",
        ))
    }
}

pub(crate) async fn hash_password(state: &AppState, password: String) -> Result<String, AppError> {
    admin_auth::validate_password(&password)
        .map_err(|error| AppError::bad_request(error.to_string()))?;
    let permit = state.login_admission.acquire_password_work()?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        admin_auth::hash_password(&password).map_err(|_| credential_worker_failed())
    })
    .await
    .map_err(|_| credential_worker_failed())?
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
    let username = username.trim();
    let device_name = device_name.trim();
    let platform = platform.trim();
    validate_username(username).map_err(|_| AppError::unauthorized())?;
    if !valid_device_text(device_name, 64) || !valid_device_text(platform, 32) {
        return Err(AppError::bad_request("invalid device_name or platform"));
    }
    let username = username.to_ascii_lowercase();
    let permit = state.login_admission.acquire_password_work()?;
    let account: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT a.id,c.password_hash FROM accounts a JOIN account_credentials c ON c.account_id=a.id \
         WHERE lower(a.username)=?",
    )
    .bind(&username)
    .fetch_optional(&state.pool)
    .await?;
    state
        .login_admission
        .check_password_attempt(account.as_ref().map(|(id, _)| *id))?;
    let encoded = account
        .as_ref()
        .map_or_else(|| DUMMY_PASSWORD_HASH.to_owned(), |(_, hash)| hash.clone());
    let verified = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        admin_auth::verify_password(&password, &encoded)
    })
    .await
    .map_err(|_| credential_worker_failed())?;
    let (account_id, password_hash) = account
        .filter(|_| verified)
        .ok_or_else(AppError::unauthorized)?;

    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let credentials_unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts a JOIN account_credentials c ON c.account_id=a.id \
         WHERE a.id=? AND lower(a.username)=? AND c.password_hash=?)",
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
    let token_hash = Sha256::digest(bearer_token.as_bytes()).to_vec();
    let existing: Option<(Uuid, String)> =
        sqlx::query_as("SELECT id,status FROM devices WHERE account_id=? AND id=?")
            .bind(account_id)
            .bind(device_id)
            .fetch_optional(&mut *transaction)
            .await?;
    let device_id = if let Some((id, status)) = existing {
        if status == "revoked" {
            return Err(AppError::conflict("this device has been revoked"));
        }
        sqlx::query(
            "UPDATE devices SET name=?,platform=?,token_hash=?,status='active',last_seen_at=datetime('now') WHERE id=?",
        )
        .bind(device_name)
        .bind(platform)
        .bind(token_hash)
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        id
    } else {
        let active_devices: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM devices WHERE account_id=? AND status='active'",
        )
        .bind(account_id)
        .fetch_one(&mut *transaction)
        .await?;
        if active_devices >= MAX_ACTIVE_DEVICES {
            return Err(AppError::conflict("active device limit reached"));
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO devices(id,account_id,name,platform,token_hash,status,created_at,last_seen_at) \
             VALUES(?,?,?,?,?,'active',datetime('now'),datetime('now'))",
        )
        .bind(id)
        .bind(account_id)
        .bind(device_name)
        .bind(platform)
        .bind(token_hash)
        .execute(&mut *transaction)
        .await?;
        id
    };
    sqlx::query(
        "INSERT INTO audit_events(account_id,actor_kind,actor_id,action,entity_kind,entity_id,occurred_at) \
         VALUES(?,'device',?,'account.login','device',?,datetime('now'))",
    )
    .bind(account_id)
    .bind(device_id)
    .bind(device_id)
    .execute(&mut *transaction)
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

pub(crate) async fn logout(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<StatusCode, AppError> {
    if auth.actor_kind != "device" {
        return Err(AppError::unauthorized());
    }
    sqlx::query("UPDATE devices SET token_hash=NULL WHERE id=? AND account_id=? AND token_hash=?")
        .bind(auth.device_id)
        .bind(auth.account_id)
        .bind(auth.credential_hash)
        .execute(&state.pool)
        .await?;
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
