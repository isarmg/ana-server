use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection};
use uuid::Uuid;
use xcss::server_cli::{ContractJson, ContractPath, ContractQuery};

use crate::{account_login, error::AppError, routes::AppState, storage::LocalStorage};

// Administrator JSON is consumed as exact JavaScript integers.
const MAX_JSON_INTEGER: i64 = (1_i64 << 53) - 1;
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

#[derive(Clone, Debug, Serialize)]
pub(crate) struct AdminInstance {
    id: Uuid,
    name: String,
    platform: String,
    status: String,
    online: bool,
    created_at: String,
    last_seen_at: String,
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

#[derive(Debug, Serialize)]
pub(crate) struct AdminLog {
    sequence: i64,
    action: String,
    entity_id: String,
    occurred_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogsQuery {
    date: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    cursor: Option<String>,
    instance_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub(crate) struct AdminLogs {
    date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_date: Option<String>,
    instance_id: Option<Uuid>,
    logs: Vec<AdminLog>,
    previous_cursor: Option<String>,
    next_cursor: Option<String>,
}

fn valid_calendar_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let year = date[..4].parse::<u32>().unwrap_or(0);
    let month = date[5..7].parse::<u32>().unwrap_or(0);
    let day = date[8..10].parse::<u32>().unwrap_or(0);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year > 0 && (1..=days).contains(&day)
}

pub(crate) async fn require_admin(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let identity = match xcss::admin_axum::authenticate_request(
        &state.administrator,
        request.headers(),
        request.uri(),
        request.method(),
        "ana-server",
        state.administrator_origin,
    )
    .await
    {
        Ok(identity) => identity,
        Err(response) => return *response,
    };
    request.extensions_mut().insert(identity);
    next.run(request).await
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
            "WHERE (a.display_name COLLATE NOCASE,a.display_name,a.id) < (?1 COLLATE NOCASE,?1,?2)",
            "DESC",
        ),
        Some(_) => (
            "WHERE (a.display_name COLLATE NOCASE,a.display_name,a.id) > (?1 COLLATE NOCASE,?1,?2)",
            "ASC",
        ),
    };
    // Names are not unique. Preserve SQLite NOCASE/name/UUID order in every
    // direction, including when the anchor is removed between requests.
    let sql = format!(
        "{USER_SELECT} {predicate} ORDER BY a.display_name COLLATE NOCASE {order},a.display_name {order},a.id {order} LIMIT 50"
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
    load_overview_instances(&state, &mut users).await?;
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

// A cursor belongs to a specific date and instance scope. The sequence is the
// stable order even when many events have the same second-resolution timestamp.
#[derive(Clone, Copy)]
enum LogDirection {
    Older,
    Newer,
}

fn log_cursor(date: &str, instance_id: Option<Uuid>, direction: &str, sequence: i64) -> String {
    let scope = instance_id.map_or_else(|| "all".to_owned(), |id| id.to_string());
    format!("{date}:{scope}:{direction}:{sequence}")
}

fn parse_log_cursor(
    value: &str,
    date: &str,
    instance_id: Option<Uuid>,
) -> Result<(LogDirection, i64), AppError> {
    let invalid = || AppError::bad_request("cursor is invalid for the selected date and instance");
    if value.len() > 96 {
        return Err(invalid());
    }
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 4 || parts[0] != date {
        return Err(invalid());
    }
    let scope = instance_id.map_or_else(|| "all".to_owned(), |id| id.to_string());
    if parts[1] != scope {
        return Err(invalid());
    }
    let direction = match parts[2] {
        "older" => LogDirection::Older,
        "newer" => LogDirection::Newer,
        _ => return Err(invalid()),
    };
    let sequence = parts[3].parse::<i64>().map_err(|_| invalid())?;
    if !(1..=MAX_JSON_INTEGER).contains(&sequence) || sequence.to_string() != parts[3] {
        return Err(invalid());
    }
    Ok((direction, sequence))
}

// Administrator actions identify their device entity; client actions identify
// their authenticated device or its API key. Account ownership alone does not
// prove which instance performed an action.
const LOG_INSTANCE_PREDICATE: &str = "(?3 IS NULL OR \
    (entity_kind = 'device' AND entity_id = ?3) OR \
    (actor_kind = 'device' AND actor_id = ?3) OR \
    (actor_kind = 'api_key' AND actor_id IN (SELECT id FROM api_keys WHERE device_id = ?3)))";

fn select_log_range(query: &LogsQuery) -> Result<Option<(&str, &str)>, AppError> {
    let (start, end) = match (&query.date, &query.start_date, &query.end_date) {
        (None, None, None) => return Ok(None),
        (Some(date), None, None) => (date.as_str(), date.as_str()),
        (None, Some(start), Some(end)) => (start.as_str(), end.as_str()),
        _ => {
            return Err(AppError::bad_request(
                "provide date or both start_date and end_date",
            ));
        }
    };
    if !valid_calendar_date(start) || !valid_calendar_date(end) {
        return Err(AppError::bad_request("dates must be valid YYYY-MM-DD"));
    }
    if start > end {
        return Err(AppError::bad_request(
            "end_date must not precede start_date",
        ));
    }
    Ok(Some((start, end)))
}

pub(crate) async fn logs(
    State(state): State<AppState>,
    ContractQuery(query): ContractQuery<LogsQuery>,
) -> Result<Json<AdminLogs>, AppError> {
    let explicit = query.date.is_some() || query.start_date.is_some() || query.end_date.is_some();
    if query.cursor.is_some() && !explicit {
        return Err(AppError::bad_request(
            "cursor requires an explicit date range",
        ));
    }
    let selected = select_log_range(&query)?;
    let (date, end_date) = match selected {
        Some((start, end)) => (start.to_owned(), end.to_owned()),
        None => {
            let today: String = sqlx::query_scalar("SELECT date('now')")
                .fetch_one(&state.pool)
                .await?;
            (today.clone(), today)
        }
    };
    let range_scope = if date == end_date {
        date.clone()
    } else {
        format!("{date}/{end_date}")
    };
    let cursor = query
        .cursor
        .as_deref()
        .map(|value| parse_log_cursor(value, &range_scope, query.instance_id))
        .transpose()?;
    // Calendar dates are UTC; each included day spans exactly 24 hours.
    let (start_utc, end_utc): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT datetime(?1 || ' 00:00:00'), \
                datetime(date(?2, '+1 day') || ' 00:00:00')",
    )
    .bind(&date)
    .bind(&end_date)
    .fetch_one(&state.pool)
    .await?;
    let (Some(start_utc), Some(end_utc)) = (start_utc, end_utc) else {
        return Err(AppError::bad_request("date is outside the supported range"));
    };
    let (sequence_predicate, order, anchor) = match cursor {
        None => ("", "DESC", None),
        Some((LogDirection::Older, sequence)) => ("AND sequence < ?4", "DESC", Some(sequence)),
        Some((LogDirection::Newer, sequence)) => ("AND sequence > ?4", "ASC", Some(sequence)),
    };
    // Only internal literals are interpolated. All request values are bound.
    let sql = format!(
        r#"
        SELECT sequence, action,
               CASE
                 WHEN entity_id IS NULL THEN ''
                 WHEN typeof(entity_id) = 'blob' AND length(entity_id) = 16 THEN
                   lower(substr(hex(entity_id), 1, 8) || '-' ||
                         substr(hex(entity_id), 9, 4) || '-' ||
                         substr(hex(entity_id), 13, 4) || '-' ||
                         substr(hex(entity_id), 17, 4) || '-' ||
                         substr(hex(entity_id), 21, 12))
                 ELSE CAST(entity_id AS TEXT)
               END AS entity_id,
               strftime('%Y-%m-%dT%H:%M:%SZ', occurred_at) AS occurred_at
        FROM audit_events
        WHERE occurred_at >= ?1 AND occurred_at < ?2 AND {LOG_INSTANCE_PREDICATE}
        {sequence_predicate} ORDER BY sequence {order} LIMIT 50
        "#
    );
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&start_utc)
        .bind(&end_utc)
        .bind(query.instance_id);
    if let Some(anchor) = anchor {
        statement = statement.bind(anchor);
    }
    let rows = statement.fetch_all(&state.pool).await?;
    let mut logs = rows
        .into_iter()
        .map(|row| {
            let sequence = row.try_get("sequence")?;
            if !(1..=MAX_JSON_INTEGER).contains(&sequence) {
                return Err(AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit sequence is outside the JSON integer range",
                ));
            }
            Ok(AdminLog {
                sequence,
                action: row.try_get("action")?,
                entity_id: row.try_get("entity_id")?,
                occurred_at: row.try_get("occurred_at")?,
            })
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    if matches!(cursor, Some((LogDirection::Newer, _))) {
        logs.reverse();
    }
    let mut previous_cursor = None;
    let mut next_cursor = None;
    if let (Some(first), Some(last)) = (logs.first(), logs.last()) {
        for (comparison, direction, sequence, destination) in [
            (">", "newer", first.sequence, &mut previous_cursor),
            ("<", "older", last.sequence, &mut next_cursor),
        ] {
            let sql = format!(
                "SELECT EXISTS(SELECT 1 FROM audit_events \
                WHERE occurred_at >= ?1 AND occurred_at < ?2 AND {LOG_INSTANCE_PREDICATE} \
                AND sequence {comparison} ?4)"
            );
            let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(&start_utc)
                .bind(&end_utc)
                .bind(query.instance_id)
                .bind(sequence)
                .fetch_one(&state.pool)
                .await?;
            if exists {
                *destination = Some(log_cursor(
                    &range_scope,
                    query.instance_id,
                    direction,
                    sequence,
                ));
            }
        }
    }
    Ok(Json(AdminLogs {
        end_date: (date != end_date).then_some(end_date),
        date,
        instance_id: query.instance_id,
        logs,
        previous_cursor,
        next_cursor,
    }))
}

pub(crate) async fn create_user(
    State(state): State<AppState>,
    ContractJson(request): ContractJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<AdminUser>), AppError> {
    let id = Uuid::new_v4();
    let username = request.username.trim();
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
    let username = request.username.as_deref().map(str::trim);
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
    let username = request.username.trim();
    let display_name = request.display_name.trim();
    let storage_path = request.storage_path.trim();
    account_login::validate_username(username)?;
    validate_policy(display_name, storage_path, request.quota_bytes)?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    ensure_unique_username(&mut transaction, username, Some(id)).await?;
    ensure_unique_path(&mut transaction, &state.storage, storage_path, Some(id)).await?;
    let current_path: Option<String> =
        sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?;
    let current_path = current_path.ok_or_else(|| AppError::not_found("user not found"))?;
    if current_path != storage_path {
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
            return Err(AppError::conflict(
                "storage_path cannot change while media or active uploads exist",
            ));
        }
    }
    state.storage.validate_account_path(storage_path).await?;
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

pub(crate) async fn revoke_instance(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
) -> Result<StatusCode, AppError> {
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT account_id,status FROM devices WHERE id=?")
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some((account_id, status)) = row else {
        return Err(AppError::not_found("instance not found"));
    };
    if status == "revoked" {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("UPDATE devices SET token_hash=NULL,status='revoked' WHERE id=?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE api_keys SET revoked_at = datetime('now') WHERE device_id = ? AND revoked_at IS NULL")
        .bind(id).execute(&mut *transaction).await?;
    write_instance_audit(&mut transaction, account_id, id, "device.instance.revoke").await?;
    transaction.commit().await?;
    tracing::info!(event = "ana-server.instance.revoked", instance_id = %id, instance_type = "device");
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn remove_instance(
    State(state): State<AppState>,
    ContractPath(id): ContractPath<Uuid>,
) -> Result<StatusCode, AppError> {
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT account_id,status FROM devices WHERE id=?")
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some((account_id, status)) = row else {
        return Err(AppError::not_found("instance not found"));
    };
    if status != "revoked" {
        return Err(AppError::conflict("revoke the device before deleting it"));
    }
    let references: i64 = sqlx::query_scalar("SELECT (SELECT COUNT(*) FROM assets WHERE device_id=?) + (SELECT COUNT(*) FROM uploads WHERE device_id=?) + (SELECT COUNT(*) FROM albums WHERE device_id=?) + (SELECT COUNT(*) FROM api_keys WHERE device_id=? AND revoked_at IS NULL)")
        .bind(id).bind(id).bind(id).bind(id).fetch_one(&mut *transaction).await?;
    if references != 0 {
        return Err(AppError::conflict("instance still owns backup records"));
    }
    write_instance_audit(&mut transaction, account_id, id, "device.instance.delete").await?;
    sqlx::query("DELETE FROM devices WHERE id=?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    tracing::info!(event = "ana-server.instance.deleted", instance_id = %id, instance_type = "device");
    Ok(StatusCode::NO_CONTENT)
}

async fn write_instance_audit(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    id: Uuid,
    action: &str,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO audit_events(account_id,actor_kind,action,entity_kind,entity_id,occurred_at) VALUES(?,'administrator',?,'device',?,datetime('now'))")
        .bind(account_id).bind(action).bind(id).execute(&mut **transaction).await?;
    Ok(())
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

const INSTANCE_SELECT: &str = "SELECT d.id,d.account_id,d.name,d.platform,d.status, \
    (d.status='active' AND d.token_hash IS NOT NULL AND d.last_seen_at IS NOT NULL AND d.last_seen_at>=datetime('now','-10 minutes')) online, \
    strftime('%Y-%m-%dT%H:%M:%SZ',d.created_at) created_at, \
    COALESCE(strftime('%Y-%m-%dT%H:%M:%SZ',d.last_seen_at),'') last_seen_at \
    FROM devices d";

fn row_to_instance(row: sqlx::sqlite::SqliteRow) -> Result<AdminInstance, AppError> {
    let id: Uuid = row.try_get("id")?;
    Ok(AdminInstance {
        id,
        name: row.try_get("name")?,
        platform: row.try_get("platform")?,
        status: row.try_get("status")?,
        online: row.try_get("online")?,
        created_at: row.try_get("created_at")?,
        last_seen_at: row.try_get("last_seen_at")?,
    })
}

const USER_SELECT: &str = "SELECT a.id,a.username,a.display_name,a.storage_path,a.quota_bytes, \
    strftime('%Y-%m-%dT%H:%M:%SZ',a.created_at) AS created_at, \
    COALESCE((SELECT SUM(b.stored_size) FROM blobs b WHERE b.account_id=a.id),0) AS used_bytes, \
    COALESCE((SELECT SUM(p.expected_size) FROM upload_parts p JOIN uploads u ON u.id=p.upload_id WHERE u.account_id=a.id AND u.state='uploading' AND u.commit_state IN ('receiving','commit_started','finalizing','unknown')),0) AS pending_bytes, \
    (SELECT COUNT(*) FROM devices d WHERE d.account_id=a.id) AS device_count, \
    (SELECT COUNT(*) FROM resources r JOIN assets s ON s.id=r.asset_id WHERE s.account_id=a.id) AS resource_count, \
    COALESCE(strftime('%Y-%m-%dT%H:%M:%SZ',(SELECT MAX(d.last_seen_at) FROM devices d WHERE d.account_id=a.id)),'') AS last_seen_at \
    FROM accounts a";

async fn load_overview_instances(
    state: &AppState,
    users: &mut [AdminUser],
) -> Result<(), AppError> {
    if users.is_empty() {
        return Ok(());
    }
    // The list needs a representative device, while details loads the account's devices.
    let mut query = QueryBuilder::<Sqlite>::new(INSTANCE_SELECT);
    query.push(" WHERE d.account_id IN (");
    let mut ids = query.separated(",");
    for user in users.iter() {
        ids.push_bind(user.id);
    }
    ids.push_unseparated(
        ") AND d.id=(SELECT first.id FROM devices first WHERE first.account_id=d.account_id \
        ORDER BY (first.status='active') DESC,first.last_seen_at DESC,first.id LIMIT 1)",
    );
    let mut instances = std::collections::HashMap::with_capacity(users.len());
    for row in query.build().fetch_all(&state.pool).await? {
        instances.insert(row.try_get::<Uuid, _>("account_id")?, row_to_instance(row)?);
    }
    for user in users {
        user.instances.extend(instances.remove(&user.id));
    }
    Ok(())
}

async fn load_user(state: &AppState, id: Uuid) -> Result<AdminUser, AppError> {
    let sql = format!("{USER_SELECT} WHERE a.id=?");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::not_found("user not found"))?;
    let sql = format!(
        "{INSTANCE_SELECT} WHERE d.account_id=? ORDER BY \
        (d.status='active') DESC,d.last_seen_at DESC,d.id LIMIT 100"
    );
    let instances = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(&state.pool)
        .await?
        .into_iter()
        .map(row_to_instance)
        .collect::<Result<Vec<_>, _>>()?;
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
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE lower(username)=lower(?1) AND (?2 IS NULL OR id<>?2)",
    )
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

pub(crate) async fn web_page(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path().strip_prefix("/admin").unwrap_or("");
    let mut response = if let Some(directory) = state.web_directory.as_deref() {
        directory
            .response(path, request.method(), request.headers())
            .map(axum::body::Body::from)
    } else {
        crate::web_assets::response(path, request.method(), request.headers())
    };
    if path.is_empty() || path == "/" {
        secure_page(&mut response);
    }
    response
}

fn secure_page(response: &mut Response) {
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
            "default-src 'self'; style-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'; img-src 'self' data: blob:; font-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, Method};

    fn embedded_stylesheet() -> (&'static str, &'static str) {
        let index = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == "index.html")
            .expect("embedded administrator index");
        let html = std::str::from_utf8(index.bytes).unwrap();
        let stylesheet = html
            .split("<link")
            .find(|link| link.contains("rel=\"stylesheet\""))
            .expect("administrator stylesheet link");
        let url = stylesheet
            .split("href=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let path = url.strip_prefix("/admin/").expect("same-origin admin URL");
        let asset = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == path)
            .expect("stylesheet referenced by the actual index is embedded");
        (asset.path, std::str::from_utf8(asset.bytes).unwrap())
    }

    #[test]
    fn log_dates_are_strict_gregorian_calendar_dates() {
        for date in ["2024-02-29", "2026-09-23", "2000-02-29"] {
            assert!(valid_calendar_date(date), "{date}");
        }
        for date in [
            "",
            "2025-02-29",
            "1900-02-29",
            "2026-04-31",
            "2026-00-01",
            "2026-13-01",
            "0000-01-01",
            "2026-01-00",
            "2026-1-01",
            "2026-01-01Z",
            "２０２６-01-01",
        ] {
            assert!(!valid_calendar_date(date), "{date}");
        }
    }

    #[test]
    fn log_times_normalize_absolute_instants_to_utc() {
        xcss::sqlite::block_on_sqlite_connection(async {
            use sqlx::Connection as _;
            let mut database = sqlx::SqliteConnection::connect("sqlite::memory:")
                .await
                .unwrap();
            for value in [
                "2026-10-12 07:30:00",
                "2026-10-12T07:30:00Z",
                "2026-10-12T15:30:00+08:00",
            ] {
                let actual: String = sqlx::query_scalar("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?)")
                    .bind(value)
                    .fetch_one(&mut database)
                    .await
                    .unwrap();
                assert_eq!(actual, "2026-10-12T07:30:00Z");
            }
            database.close().await.unwrap();
        });
    }

    #[test]
    fn utc_midnight_bounds_span_fixed_twenty_four_hours() {
        xcss::sqlite::block_on_sqlite_connection(async {
            use sqlx::Connection as _;
            let mut database = sqlx::SqliteConnection::connect("sqlite::memory:")
                .await
                .unwrap();
            for (day, next) in [
                ("2024-02-29", "2024-03-01"),
                ("2026-01-01", "2026-01-02"),
                ("2026-12-31", "2027-01-01"),
            ] {
                let actual: (String, String, i64) = sqlx::query_as(
                    "SELECT datetime(?1 || ' 00:00:00'), \
                            datetime(date(?1, '+1 day') || ' 00:00:00'), \
                            CAST(strftime('%s', date(?1, '+1 day')) AS INTEGER) - CAST(strftime('%s', ?1) AS INTEGER)",
                ).bind(day).fetch_one(&mut database).await.unwrap();
                assert_eq!(
                    actual,
                    (
                        format!("{day} 00:00:00"),
                        format!("{next} 00:00:00"),
                        86_400
                    )
                );
            }
            database.close().await.unwrap();
        });
    }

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

    #[tokio::test]
    async fn embedded_fonts_and_license_are_the_verified_release_bytes() {
        crate::web_assets::verify().unwrap();
        let index = crate::web_assets::ASSETS
            .iter()
            .find(|asset| asset.path == "index.html")
            .unwrap();
        let html = std::str::from_utf8(index.bytes).unwrap();
        let font_paths = html
            .split("href=\"")
            .skip(1)
            .filter_map(|attribute| attribute.split('"').next())
            .filter(|url| url.ends_with(".woff2"))
            .map(|url| url.strip_prefix("/admin/").expect("same-origin font URL"))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(font_paths.len(), 2, "regular and bold fonts are preloaded");
        let (_, css) = embedded_stylesheet();
        let css_font_paths = css
            .split("url(")
            .skip(1)
            .filter_map(|value| value.split(')').next())
            .map(|url| url.trim().trim_matches(['\'', '"']))
            .filter(|url| url.ends_with(".woff2"))
            .map(|url| url.strip_prefix("/admin/").expect("same-origin font URL"))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(css_font_paths, font_paths);
        for path in &font_paths {
            assert!(
                crate::web_assets::ASSETS
                    .iter()
                    .any(|asset| asset.path == *path),
                "font referenced by the actual index and CSS must be embedded: {path}"
            );
        }
        assert!(
            crate::web_assets::ASSETS
                .iter()
                .any(|asset| asset.path.ends_with(".wasm")),
            "xcss-web browser WASM must be embedded"
        );
        for asset in crate::web_assets::ASSETS {
            let path = asset.path;
            let bytes = asset.bytes;
            if !path.ends_with(".woff2") && !path.ends_with(".txt") && !path.ends_with(".wasm") {
                continue;
            }
            let response = crate::web_assets::response(path, &Method::GET, &HeaderMap::new());
            let content_type = if path.ends_with(".woff2") {
                "font/woff2"
            } else if path.ends_with(".wasm") {
                "application/wasm"
            } else {
                "text/plain; charset=utf-8"
            };
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], content_type);
            assert!(
                response.headers()[header::CACHE_CONTROL]
                    .to_str()
                    .unwrap()
                    .contains("no-cache")
            );
            assert!(response.headers().contains_key(header::ETAG));
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            let expected_headers = response.headers().clone();
            let body = axum::body::to_bytes(response.into_body(), bytes.len())
                .await
                .unwrap();
            assert_eq!(body.as_ref(), bytes);
            let head = crate::web_assets::response(path, &Method::HEAD, &HeaderMap::new());
            assert_eq!(head.status(), StatusCode::OK);
            assert_eq!(head.headers(), &expected_headers);
            assert!(
                axum::body::to_bytes(head.into_body(), 0)
                    .await
                    .unwrap()
                    .is_empty()
            );
            if path.ends_with(".woff2") {
                assert!(font_paths.contains(path));
                assert!(bytes.starts_with(b"wOF2"));
            } else if path.ends_with(".wasm") {
                assert!(bytes.starts_with(b"\0asm"));
            } else {
                let license = std::str::from_utf8(bytes).unwrap();
                match path.rsplit('/').next().unwrap() {
                    "OFL.txt" | "NORMAL-LICENSE.txt" | "CJK-LICENSE.txt" => {
                        assert!(license.contains("SIL OPEN FONT LICENSE"));
                    }
                    "LICENSE-xcss-web-core-MIT.txt" | "LICENSE-xcss-web-macro-MIT.txt" => {
                        assert!(license.contains("MIT License"));
                        assert!(license.contains("Permission is hereby granted, free of charge"));
                    }
                    "LICENSE-xcss-Apache-2.0.txt" => {
                        assert!(license.contains("Apache License"));
                        assert!(license.contains("Version 2.0, January 2004"));
                    }
                    _ => panic!("unreviewed embedded license: {path}"),
                }
            }
        }
        for name in ["../index.html", "missing.woff2", "MapleMono.woff2"] {
            assert_eq!(
                crate::web_assets::response(
                    &format!("assets/{name}"),
                    &Method::GET,
                    &HeaderMap::new()
                )
                .status(),
                StatusCode::NOT_FOUND
            );
        }
    }

    #[tokio::test]
    async fn embedded_assets_revalidate_without_retransmitting_the_body() {
        let (path, css) = embedded_stylesheet();
        let initial = crate::web_assets::response(path, &Method::GET, &HeaderMap::new());
        assert_eq!(initial.status(), StatusCode::OK);
        assert_eq!(
            initial.headers()[header::CONTENT_TYPE],
            "text/css; charset=utf-8"
        );
        assert_eq!(initial.headers()[header::CACHE_CONTROL], "public, no-cache");
        assert_eq!(initial.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(
            initial.headers()[header::CONTENT_LENGTH].to_str().unwrap(),
            css.len().to_string()
        );
        let etag = initial.headers()[header::ETAG].clone();
        let expected_headers = initial.headers().clone();
        assert_eq!(
            axum::body::to_bytes(initial.into_body(), css.len())
                .await
                .unwrap()
                .as_ref(),
            css.as_bytes()
        );
        let head = crate::web_assets::response(path, &Method::HEAD, &HeaderMap::new());
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers(), &expected_headers);
        assert!(
            axum::body::to_bytes(head.into_body(), 0)
                .await
                .unwrap()
                .is_empty()
        );
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, etag.clone());
        for method in [Method::GET, Method::HEAD] {
            let cached = crate::web_assets::response(path, &method, &headers);
            assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(cached.headers()[header::ETAG], etag);
            assert_eq!(cached.headers()[header::CACHE_CONTROL], "public, no-cache");
            assert_eq!(cached.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert!(
                axum::body::to_bytes(cached.into_body(), 0)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn administrator_page_cannot_execute_inline_or_external_scripts() {
        let mut response =
            crate::web_assets::response("index.html", &Method::GET, &HeaderMap::new());
        secure_page(&mut response);
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        // Keep JavaScript evaluation and inline styles disabled while allowing
        // the xcss-web WASM module and generated corner SVG Blob images.
        assert_eq!(
            policy.split(';').map(str::trim).collect::<Vec<_>>(),
            [
                "default-src 'self'",
                "style-src 'self'",
                "script-src 'self' 'wasm-unsafe-eval'",
                "connect-src 'self'",
                "img-src 'self' data: blob:",
                "font-src 'self'",
                "object-src 'none'",
                "base-uri 'none'",
                "form-action 'self'",
                "frame-ancestors 'none'",
            ]
        );
        assert!(!policy.contains("unsafe-inline"));
        assert!(
            !policy
                .split_whitespace()
                .any(|token| token.trim_end_matches(';') == "'unsafe-eval'")
        );
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }
}
