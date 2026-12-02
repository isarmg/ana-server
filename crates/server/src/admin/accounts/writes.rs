use futures_util::TryStreamExt as _;
use serde::Deserialize;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::{account_login, audit, error::AppError, routes::AppState, storage::LocalStorage};

use super::{
    super::MAX_JSON_INTEGER, CreateUserRequest, SetUserPasswordRequest, UpdateUserRequest,
    valid_display_name,
};

const DEFAULT_QUOTA_BYTES: i64 = 100 * 1024 * 1024 * 1024;

#[derive(Debug, Deserialize, PartialEq, Eq, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub(super) struct UserProfile {
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
}

impl UserProfile {
    fn validated(mut self) -> Result<Self, AppError> {
        account_login::validate_username(&self.username)?;
        for value in [&mut self.display_name, &mut self.storage_path] {
            let trimmed = value.trim();
            if trimmed.len() != value.len() {
                *value = trimmed.to_owned();
            }
        }
        validate_policy(&self.display_name, &self.storage_path, self.quota_bytes)?;
        Ok(self)
    }
}

pub(super) async fn create_user(
    state: &AppState,
    request: CreateUserRequest,
) -> Result<Uuid, AppError> {
    let id = Uuid::new_v4();
    let profile = UserProfile {
        username: request.username,
        display_name: request.display_name,
        storage_path: format!("blobs/{id}"),
        quota_bytes: DEFAULT_QUOTA_BYTES,
    }
    .validated()?;
    let password_hash = account_login::hash_password(state, request.password).await?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    ensure_unique_username(&mut transaction, &profile.username, None).await?;
    prepare_storage_assignment(
        &mut transaction,
        &state.storage,
        &profile.storage_path,
        None,
    )
    .await?;
    sqlx::query("INSERT INTO accounts(id,username,display_name,storage_path,quota_bytes,created_at) VALUES(?,?,?,?,?,datetime('now'))")
        .bind(id).bind(profile.username).bind(profile.display_name).bind(profile.storage_path).bind(profile.quota_bytes)
        .execute(&mut *transaction).await?;
    save_password_hash(&mut transaction, id, password_hash).await?;
    audit::record_administrator_action(&mut transaction, id, "account.create", ("account", id))
        .await?;
    transaction.commit().await?;
    Ok(id)
}

pub(super) async fn set_user_password(
    state: &AppState,
    id: Uuid,
    request: SetUserPasswordRequest,
) -> Result<(), AppError> {
    let username = request.username.as_deref();
    if let Some(username) = username {
        account_login::validate_username(username)?;
    }
    let password_hash = account_login::hash_password(state, request.password).await?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let account_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?)")
            .bind(id)
            .fetch_one(&mut *transaction)
            .await?;
    if !account_exists {
        return Err(AppError::not_found("user not found"));
    }
    if let Some(username) = username {
        ensure_unique_username(&mut transaction, username, Some(id)).await?;
        sqlx::query("UPDATE accounts SET username=? WHERE id=?")
            .bind(username)
            .bind(id)
            .execute(&mut *transaction)
            .await?;
    }
    save_password_hash(&mut transaction, id, password_hash).await?;
    sqlx::query("UPDATE devices SET token_hash=NULL WHERE account_id=?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "UPDATE api_keys SET revoked_at=datetime('now') WHERE account_id=? AND revoked_at IS NULL",
    )
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    audit::record_administrator_action(
        &mut transaction,
        id,
        "account.password.set",
        ("account", id),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub(super) async fn update_user(
    state: &AppState,
    id: Uuid,
    request: UpdateUserRequest,
) -> Result<(), AppError> {
    let desired = UserProfile {
        username: request.username,
        display_name: request.display_name,
        storage_path: request.storage_path,
        quota_bytes: request.quota_bytes,
    }
    .validated()?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: UserProfile = sqlx::query_as(
        "SELECT username,display_name,storage_path,quota_bytes FROM accounts WHERE id=?",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or_else(|| AppError::not_found("user not found"))?;
    if request
        .basis
        .as_ref()
        .is_some_and(|basis| basis != &current)
    {
        return Err(AppError::conflict_with_code(
            "admin.profile_changed",
            "backup account settings changed since they were read",
        ));
    }
    ensure_unique_username(&mut transaction, &desired.username, Some(id)).await?;
    if current.storage_path != desired.storage_path {
        prepare_storage_assignment(
            &mut transaction,
            &state.storage,
            &desired.storage_path,
            Some(id),
        )
        .await?;
    }
    let changed = sqlx::query(
        "UPDATE accounts SET username=?,display_name=?,storage_path=?,quota_bytes=? WHERE id=?",
    )
    .bind(desired.username)
    .bind(desired.display_name)
    .bind(desired.storage_path)
    .bind(desired.quota_bytes)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::not_found("user not found"));
    }
    transaction.commit().await?;
    Ok(())
}

async fn save_password_hash(
    connection: &mut SqliteConnection,
    account_id: Uuid,
    password_hash: String,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO account_credentials(account_id,password_hash) VALUES(?,?) \
         ON CONFLICT(account_id) DO UPDATE SET password_hash=excluded.password_hash",
    )
    .bind(account_id)
    .bind(password_hash)
    .execute(connection)
    .await?;
    Ok(())
}

fn validate_policy(
    display_name: &str,
    storage_path: &str,
    quota_bytes: i64,
) -> Result<(), AppError> {
    if !valid_display_name(display_name) {
        return Err(AppError::bad_request(
            "display_name must contain 1 to 32 characters without controls",
        ));
    }
    if storage_path.is_empty()
        || storage_path.len() > 1024
        || storage_path.chars().any(char::is_control)
    {
        return Err(AppError::bad_request("invalid storage_path"));
    }
    if !(0..=MAX_JSON_INTEGER).contains(&quota_bytes) {
        return Err(AppError::bad_request(
            "quota_bytes must be a non-negative safe JSON integer",
        ));
    }
    Ok(())
}

async fn ensure_unique_username(
    connection: &mut SqliteConnection,
    username: &str,
    except_id: Option<Uuid>,
) -> Result<(), AppError> {
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM accounts WHERE username=?1 AND (?2 IS NULL OR id<>?2)")
            .bind(username)
            .bind(except_id)
            .fetch_optional(connection)
            .await?;
    if existing.is_some() {
        return Err(AppError::conflict("username is already in use"));
    }
    Ok(())
}

async fn prepare_storage_assignment(
    connection: &mut SqliteConnection,
    storage: &LocalStorage,
    storage_path: &str,
    except_id: Option<Uuid>,
) -> Result<(), AppError> {
    {
        let mut existing = sqlx::query_scalar::<_, String>(
            "SELECT storage_path FROM accounts WHERE ?1 IS NULL OR id<>?1",
        )
        .bind(except_id)
        .fetch(&mut *connection);
        while let Some(assigned) = existing.try_next().await? {
            if storage.account_paths_overlap(storage_path, &assigned)? {
                return Err(AppError::conflict(
                    "storage_path overlaps another user's directory",
                ));
            }
        }
    }
    if let Some(account_id) = except_id {
        let has_media_or_active_upload: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE account_id = ?1) OR EXISTS(\
             SELECT 1 FROM uploads WHERE account_id = ?1\
             AND (commit_state IN ('receiving', 'commit_started', 'finalizing', 'unknown')
                  OR commit_staged_key IS NOT NULL))",
        )
        .bind(account_id)
        .fetch_one(connection)
        .await?;
        if has_media_or_active_upload {
            return Err(AppError::conflict_with_code(
                "admin.storage_in_use",
                "storage_path cannot change while media or active uploads exist",
            ));
        }
    }
    storage.validate_account_path(storage_path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_name_policy_counts_unicode_characters() {
        for character in ["a", "中", "あ", "😀"] {
            assert!(validate_policy(&character.repeat(32), "blobs/test", 0).is_ok());
            assert!(validate_policy(&character.repeat(33), "blobs/test", 0).is_err());
        }
        assert!(validate_policy("bad\nname", "blobs/test", 0).is_err());
    }

    #[test]
    fn quota_keeps_exact_json_integer_boundaries() {
        for quota in [0, 1, MAX_JSON_INTEGER] {
            assert!(validate_policy("instance", "blobs/test", quota).is_ok());
        }
        for quota in [-1, MAX_JSON_INTEGER + 1, i64::MAX] {
            assert!(validate_policy("instance", "blobs/test", quota).is_err());
        }
    }

    #[test]
    fn create_account_requires_explicit_credentials() {
        assert!(serde_json::from_value::<CreateUserRequest>(serde_json::json!({})).is_err());
        assert!(
            serde_json::from_value::<CreateUserRequest>(serde_json::json!({
                "username": "alex", "display_name": "Alex", "password": "example password", "other": true
            })).is_err()
        );
    }
}
