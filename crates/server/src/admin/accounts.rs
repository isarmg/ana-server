use axum::{Json, extract::State, http::StatusCode};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqliteConnection};
use uuid::Uuid;

use crate::{
    account_login,
    error::AppError,
    platform::server_http::{ContractJson, ContractPath, ContractQuery},
    routes::AppState,
    storage::LocalStorage,
};

use super::{
    MAX_JSON_INTEGER,
    devices::{AdminInstance, load_account_instances, representative_instances},
};

const DEFAULT_QUOTA_BYTES: i64 = 100 * 1024 * 1024 * 1024;

fn require_json_integer(value: i64) -> Result<i64, AppError> {
    if !(0..=MAX_JSON_INTEGER).contains(&value) {
        return Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "administrator total is outside the JSON integer range",
        ));
    }
    Ok(value)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUserRequest {
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
    basis: Option<UserProfile>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
struct UserProfile {
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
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

#[derive(Debug, Serialize)]
pub(crate) struct AdminUser {
    id: Uuid,
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
    used_bytes: i64,
    pending_bytes: i64,
    device_count: i64,
    resource_count: i64,
    created_at: String,
    last_seen_at: String,
    instances: Vec<AdminInstance>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Overview {
    users: Vec<AdminUser>,
    previous_cursor: Option<String>,
    next_cursor: Option<String>,
    total_users: i64,
    online_users: i64,
    unlimited_users: i64,
    used_bytes: i64,
    pending_bytes: i64,
    quota_bytes: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverviewQuery {
    cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstanceCursor {
    name: String,
    id: Uuid,
    before: bool,
}

impl InstanceCursor {
    fn encode(&self) -> Result<String, AppError> {
        Ok(
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).map_err(|_| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "cannot encode instance cursor",
                )
            })?),
        )
    }

    fn decode(value: &str) -> Result<Self, AppError> {
        let invalid = || AppError::bad_request("invalid instance cursor");
        if value.len() > 512 || value.is_empty() {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if cursor.id.is_nil()
            || cursor.name.trim() != cursor.name
            || !(1..=32).contains(&cursor.name.chars().count())
            || cursor.name.chars().any(char::is_control)
            || cursor.encode()? != value
        {
            return Err(invalid());
        }
        Ok(cursor)
    }
}

pub(crate) async fn overview(
    State(state): State<AppState>,
    ContractQuery(query): ContractQuery<OverviewQuery>,
) -> Result<Json<Overview>, AppError> {
    let cursor = query
        .cursor
        .as_deref()
        .map(InstanceCursor::decode)
        .transpose()?;
    let (predicate, order) = match cursor.as_ref() {
        None => ("", "ASC"),
        Some(cursor) if cursor.before => (
            "WHERE (display_name COLLATE NOCASE,display_name,id) < (?1 COLLATE NOCASE,?1,?2)",
            "DESC",
        ),
        Some(_) => (
            "WHERE (display_name COLLATE NOCASE,display_name,id) > (?1 COLLATE NOCASE,?1,?2)",
            "ASC",
        ),
    };
    // Names are not unique. Preserve SQLite NOCASE/name/UUID order in every
    // direction, including when the anchor is removed between requests.
    let order_by =
        format!("ORDER BY display_name COLLATE NOCASE {order},display_name {order},id {order}");
    // Select the page first so the media and device aggregates run only for its accounts.
    let sql = format!(
        "{USER_SELECT} WHERE a.id IN (SELECT id FROM accounts {predicate} {order_by} LIMIT 50) {order_by}"
    );
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql));
    if let Some(cursor) = cursor.as_ref() {
        statement = statement.bind(&cursor.name).bind(cursor.id);
    }
    let mut users = statement
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(|row| row_to_user(row, Vec::new()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut instances =
        representative_instances(&state.pool, users.iter().map(|user| user.id)).await?;
    for user in &mut users {
        user.instances.extend(instances.remove(&user.id));
    }
    if cursor.as_ref().is_some_and(|cursor| cursor.before) {
        users.reverse();
    }
    let mut previous_cursor = None;
    let mut next_cursor = None;
    if let (Some(first), Some(last)) = (users.first(), users.last()) {
        for (comparison, before, user, destination) in [
            ("<", true, first, &mut previous_cursor),
            (">", false, last, &mut next_cursor),
        ] {
            let sql = format!(
                "SELECT EXISTS(SELECT 1 FROM accounts a WHERE (a.display_name COLLATE NOCASE,a.display_name,a.id) {comparison} (?1 COLLATE NOCASE,?1,?2))"
            );
            let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(&user.display_name)
                .bind(user.id)
                .fetch_one(&state.pool)
                .await?;
            if exists {
                *destination = Some(
                    InstanceCursor {
                        name: user.display_name.clone(),
                        id: user.id,
                        before,
                    }
                    .encode()?,
                );
            }
        }
    }
    // One scalar aggregate statement supplies global statistics independently
    // of the selected page, without collecting accounts/uploads/blobs in memory.
    let totals = sqlx::query("SELECT \
        (SELECT COUNT(*) FROM accounts) total_users, \
        (SELECT COUNT(*) FROM accounts WHERE quota_bytes=0) unlimited_users, \
        (SELECT COUNT(DISTINCT account_id) FROM devices WHERE status='active' AND token_hash IS NOT NULL AND last_seen_at>=datetime('now','-10 minutes')) online_users, \
        (SELECT COALESCE(SUM(stored_size),0) FROM blobs) used_bytes, \
        (SELECT COALESCE(SUM(p.expected_size),0) FROM upload_parts p JOIN uploads u ON u.id=p.upload_id WHERE u.state='uploading' AND u.commit_state IN ('receiving','commit_started','finalizing','unknown')) pending_bytes, \
        (SELECT COALESCE(SUM(quota_bytes),0) FROM accounts WHERE quota_bytes>0) quota_bytes")
        .fetch_one(&state.pool).await?;
    let exact = |field| -> Result<i64, AppError> { require_json_integer(totals.try_get(field)?) };
    Ok(Json(Overview {
        users,
        previous_cursor,
        next_cursor,
        total_users: exact("total_users")?,
        online_users: exact("online_users")?,
        unlimited_users: exact("unlimited_users")?,
        used_bytes: exact("used_bytes")?,
        pending_bytes: exact("pending_bytes")?,
        quota_bytes: exact("quota_bytes")?,
    }))
}

pub(crate) async fn get_user(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
) -> Result<Json<AdminUser>, AppError> {
    Ok(Json(load_user(&state, id).await?))
}

pub(crate) async fn create_user(
    State(state): State<AppState>,
    ContractJson(request): ContractJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<AdminUser>), AppError> {
    let id = Uuid::new_v4();
    let username = request.username.as_str();
    let display_name = request.display_name.trim();
    let storage_path = format!("blobs/{id}");
    account_login::validate_username(username)?;
    validate_policy(display_name, &storage_path, DEFAULT_QUOTA_BYTES)?;
    let password_hash = account_login::hash_password(&state, request.password).await?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    ensure_unique_username(&mut transaction, username, None).await?;
    ensure_unique_path(&mut transaction, &state.storage, &storage_path, None).await?;
    state.storage.validate_account_path(&storage_path).await?;
    sqlx::query("INSERT INTO accounts(id,username,display_name,storage_path,quota_bytes,created_at) VALUES(?,?,?,?,?,datetime('now'))")
        .bind(id).bind(username).bind(display_name).bind(storage_path).bind(DEFAULT_QUOTA_BYTES)
        .execute(&mut *transaction).await?;
    sqlx::query("INSERT INTO account_credentials(account_id,password_hash) VALUES(?,?)")
        .bind(id)
        .bind(password_hash)
        .execute(&mut *transaction)
        .await?;
    write_account_audit(&mut transaction, id, "account.create").await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(load_user(&state, id).await?)))
}

pub(crate) async fn set_user_password(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<SetUserPasswordRequest>,
) -> Result<StatusCode, AppError> {
    let username = request.username.as_deref();
    if let Some(username) = username {
        account_login::validate_username(username)?;
    }
    let password_hash = account_login::hash_password(&state, request.password).await?;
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
    sqlx::query(
        "INSERT INTO account_credentials(account_id,password_hash) VALUES(?,?) \
         ON CONFLICT(account_id) DO UPDATE SET password_hash=excluded.password_hash",
    )
    .bind(id)
    .bind(password_hash)
    .execute(&mut *transaction)
    .await?;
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
    write_account_audit(&mut transaction, id, "account.password.set").await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn update_user(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<UpdateUserRequest>,
) -> Result<Json<AdminUser>, AppError> {
    let username = request.username.as_str();
    let display_name = request.display_name.trim();
    let storage_path = request.storage_path.trim();
    account_login::validate_username(username)?;
    validate_policy(display_name, storage_path, request.quota_bytes)?;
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
    ensure_unique_username(&mut transaction, username, Some(id)).await?;
    if current.storage_path != storage_path {
        ensure_unique_path(&mut transaction, &state.storage, storage_path, Some(id)).await?;
        let has_media_or_active_upload: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE account_id = ?1) OR EXISTS(\
             SELECT 1 FROM uploads WHERE account_id = ?1\
             AND (commit_state IN ('receiving', 'commit_started', 'finalizing', 'unknown')
                  OR commit_staged_key IS NOT NULL))",
        )
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
        if has_media_or_active_upload {
            return Err(AppError::conflict_with_code(
                "admin.storage_in_use",
                "storage_path cannot change while media or active uploads exist",
            ));
        }
        // Only a new storage assignment needs the write probe and directory setup.
        state.storage.validate_account_path(storage_path).await?;
    }
    let changed = sqlx::query(
        "UPDATE accounts SET username=?,display_name=?,storage_path=?,quota_bytes=? WHERE id=?",
    )
    .bind(username)
    .bind(display_name)
    .bind(storage_path)
    .bind(request.quota_bytes)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::not_found("user not found"));
    }
    transaction.commit().await?;
    Ok(Json(load_user(&state, id).await?))
}

async fn write_account_audit(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    action: &str,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO audit_events(account_id,actor_kind,action,entity_kind,entity_id,occurred_at) VALUES(?1,'administrator',?2,'account',?1,datetime('now'))")
        .bind(account_id).bind(action).execute(&mut **transaction).await?;
    Ok(())
}

const USER_SELECT: &str = "SELECT a.id,a.username,a.display_name,a.storage_path,a.quota_bytes, \
    strftime('%Y-%m-%dT%H:%M:%SZ',a.created_at) AS created_at, \
    COALESCE((SELECT SUM(b.stored_size) FROM blobs b WHERE b.account_id=a.id),0) AS used_bytes, \
    COALESCE((SELECT SUM(p.expected_size) FROM upload_parts p JOIN uploads u ON u.id=p.upload_id WHERE u.account_id=a.id AND u.state='uploading' AND u.commit_state IN ('receiving','commit_started','finalizing','unknown')),0) AS pending_bytes, \
    (SELECT COUNT(*) FROM devices d WHERE d.account_id=a.id) AS device_count, \
    (SELECT COUNT(*) FROM resources r JOIN assets s ON s.id=r.asset_id WHERE s.account_id=a.id) AS resource_count, \
    COALESCE(strftime('%Y-%m-%dT%H:%M:%SZ',(SELECT MAX(d.last_seen_at) FROM devices d WHERE d.account_id=a.id)),'') AS last_seen_at \
    FROM accounts a";

async fn load_user(state: &AppState, id: Uuid) -> Result<AdminUser, AppError> {
    let sql = format!("{USER_SELECT} WHERE a.id=?");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::not_found("user not found"))?;
    let instances = load_account_instances(&state.pool, id).await?;
    row_to_user(row, instances)
}

fn row_to_user(
    row: sqlx::sqlite::SqliteRow,
    instances: Vec<AdminInstance>,
) -> Result<AdminUser, AppError> {
    let exact = |field| -> Result<i64, AppError> { require_json_integer(row.try_get(field)?) };
    Ok(AdminUser {
        id: row.try_get("id")?,
        username: row.try_get("username")?,
        display_name: row.try_get("display_name")?,
        storage_path: row.try_get("storage_path")?,
        quota_bytes: exact("quota_bytes")?,
        used_bytes: exact("used_bytes")?,
        pending_bytes: exact("pending_bytes")?,
        device_count: row.try_get("device_count")?,
        resource_count: exact("resource_count")?,
        created_at: row.try_get("created_at")?,
        last_seen_at: row.try_get("last_seen_at")?,
        instances,
    })
}

fn validate_policy(
    display_name: &str,
    storage_path: &str,
    quota_bytes: i64,
) -> Result<(), AppError> {
    if display_name.is_empty()
        || display_name.chars().count() > 32
        || display_name.chars().any(char::is_control)
    {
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

async fn ensure_unique_path(
    connection: &mut SqliteConnection,
    storage: &LocalStorage,
    storage_path: &str,
    except_id: Option<Uuid>,
) -> Result<(), AppError> {
    let mut existing = sqlx::query_scalar::<_, String>(
        "SELECT storage_path FROM accounts WHERE ?1 IS NULL OR id<>?1",
    )
    .bind(except_id)
    .fetch(connection);
    while let Some(assigned) = existing.try_next().await? {
        if storage.account_paths_overlap(storage_path, &assigned)? {
            return Err(AppError::conflict(
                "storage_path overlaps another user's directory",
            ));
        }
    }
    Ok(())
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
    fn quota_and_overview_totals_keep_exact_json_integer_boundaries() {
        for quota in [0, 1, MAX_JSON_INTEGER] {
            assert!(validate_policy("instance", "blobs/test", quota).is_ok());
        }
        for quota in [-1, MAX_JSON_INTEGER + 1, i64::MAX] {
            assert!(validate_policy("instance", "blobs/test", quota).is_err());
        }
        for value in [0, 123, MAX_JSON_INTEGER] {
            assert_eq!(require_json_integer(value).unwrap(), value);
        }
        for value in [-1, MAX_JSON_INTEGER + 1, i64::MAX] {
            assert!(require_json_integer(value).is_err());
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
