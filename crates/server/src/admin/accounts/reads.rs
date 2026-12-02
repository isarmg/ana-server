use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::error::AppError;

use super::{
    super::{
        MAX_JSON_INTEGER,
        devices::{AdminInstance, INSTANCE_ONLINE, load_account_instances},
    },
    valid_display_name,
};

const ACCOUNT_ORDER_KEY: &str = "display_name COLLATE NOCASE,display_name,id";
const PENDING_UPLOAD: &str = "u.state='uploading' AND u.commit_state IN ('receiving', 'commit_started', 'finalizing', 'unknown')";

fn require_json_integers(values: &[i64]) -> Result<(), AppError> {
    if values
        .iter()
        .any(|value| !(0..=MAX_JSON_INTEGER).contains(value))
    {
        return Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "administrator total is outside the JSON integer range",
        ));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub(crate) struct AdminUser {
    #[serde(flatten)]
    account: AccountSummary,
    instances: Vec<AdminInstance>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct AccountSummary {
    id: Uuid,
    username: String,
    display_name: String,
    storage_path: String,
    quota_bytes: i64,
    used_bytes: i64,
    pending_bytes: i64,
    device_count: i64,
    online_device_count: i64,
    resource_count: i64,
    created_at: String,
    last_seen_at: String,
}

impl AccountSummary {
    fn check_integer_counts(&self) -> Result<(), AppError> {
        require_json_integers(&[
            self.quota_bytes,
            self.used_bytes,
            self.pending_bytes,
            self.device_count,
            self.online_device_count,
            self.resource_count,
        ])
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Overview {
    users: Vec<AccountSummary>,
    previous_cursor: Option<String>,
    next_cursor: Option<String>,
    #[serde(flatten)]
    totals: OverviewTotals,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct OverviewTotals {
    total_users: i64,
    online_users: i64,
    unlimited_users: i64,
    used_bytes: i64,
    pending_bytes: i64,
    quota_bytes: i64,
}

impl OverviewTotals {
    fn check_integer_counts(&self) -> Result<(), AppError> {
        require_json_integers(&[
            self.total_users,
            self.online_users,
            self.unlimited_users,
            self.used_bytes,
            self.pending_bytes,
            self.quota_bytes,
        ])
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverviewQuery {
    cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountCursor {
    name: String,
    id: Uuid,
    before: bool,
}

impl AccountCursor {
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
            || !valid_display_name(&cursor.name)
            || cursor.encode()? != value
        {
            return Err(invalid());
        }
        Ok(cursor)
    }
}

pub(super) async fn load_overview(
    pool: &SqlitePool,
    query: OverviewQuery,
) -> Result<Overview, AppError> {
    let cursor = query
        .cursor
        .as_deref()
        .map(AccountCursor::decode)
        .transpose()?;
    let (predicate, order) = match cursor.as_ref() {
        None => (String::new(), "ASC"),
        Some(cursor) => {
            let (comparison, order) = if cursor.before {
                ("<", "DESC")
            } else {
                (">", "ASC")
            };
            (
                format!("WHERE ({ACCOUNT_ORDER_KEY}) {comparison} (?1 COLLATE NOCASE,?1,?2)"),
                order,
            )
        }
    };
    // Names are not unique. Preserve SQLite NOCASE/name/UUID order in every
    // direction, including when the anchor is removed between requests.
    let order_by =
        format!("ORDER BY display_name COLLATE NOCASE {order},display_name {order},id {order}");
    // Select the page first so the media and device aggregates run only for its accounts.
    let sql = format!(
        "{} WHERE a.id IN (SELECT id FROM accounts {predicate} {order_by} LIMIT 50) {order_by}",
        account_select()
    );
    let mut statement = sqlx::query_as::<_, AccountSummary>(sqlx::AssertSqlSafe(sql));
    if let Some(cursor) = cursor.as_ref() {
        statement = statement.bind(&cursor.name).bind(cursor.id);
    }
    // A page, its navigation cursors and its totals describe one database snapshot.
    let mut transaction = pool.begin().await?;
    let mut users = statement.fetch_all(&mut *transaction).await?;
    for user in &users {
        user.check_integer_counts()?;
    }
    if cursor.as_ref().is_some_and(|cursor| cursor.before) {
        users.reverse();
    }
    let (previous_cursor, next_cursor) = page_cursors(&mut transaction, &users).await?;
    // One scalar aggregate statement supplies global statistics independently
    // of the selected page, without collecting accounts/uploads/blobs in memory.
    let sql = format!(
        "SELECT \
        (SELECT COUNT(*) FROM accounts) total_users, \
        (SELECT COUNT(*) FROM accounts WHERE quota_bytes=0) unlimited_users, \
        (SELECT COUNT(DISTINCT d.account_id) FROM devices d WHERE {INSTANCE_ONLINE}) online_users, \
        (SELECT COALESCE(SUM(stored_size),0) FROM blobs) used_bytes, \
        (SELECT COALESCE(SUM(p.expected_size),0) FROM upload_parts p JOIN uploads u ON u.id=p.upload_id WHERE {PENDING_UPLOAD}) pending_bytes, \
        (SELECT COALESCE(SUM(quota_bytes),0) FROM accounts WHERE quota_bytes>0) quota_bytes"
    );
    let totals: OverviewTotals = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    totals.check_integer_counts()?;
    Ok(Overview {
        users,
        previous_cursor,
        next_cursor,
        totals,
    })
}

async fn page_cursors(
    connection: &mut SqliteConnection,
    users: &[AccountSummary],
) -> Result<(Option<String>, Option<String>), AppError> {
    let (Some(first), Some(last)) = (users.first(), users.last()) else {
        return Ok((None, None));
    };
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE ({ACCOUNT_ORDER_KEY}) < (?1 COLLATE NOCASE,?1,?2)), \
         EXISTS(SELECT 1 FROM accounts WHERE ({ACCOUNT_ORDER_KEY}) > (?3 COLLATE NOCASE,?3,?4))"
    );
    let (previous, next): (bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&first.display_name)
        .bind(first.id)
        .bind(&last.display_name)
        .bind(last.id)
        .fetch_one(connection)
        .await?;
    let encode = |exists: bool, user: &AccountSummary, before| {
        exists
            .then(|| {
                AccountCursor {
                    name: user.display_name.clone(),
                    id: user.id,
                    before,
                }
                .encode()
            })
            .transpose()
    };
    Ok((encode(previous, first, true)?, encode(next, last, false)?))
}

fn account_select() -> String {
    format!(
        "SELECT a.id,a.username,a.display_name,a.storage_path,a.quota_bytes, \
    strftime('%Y-%m-%dT%H:%M:%SZ',a.created_at) AS created_at, \
    COALESCE((SELECT SUM(b.stored_size) FROM blobs b WHERE b.account_id=a.id),0) AS used_bytes, \
    COALESCE((SELECT SUM(p.expected_size) FROM upload_parts p JOIN uploads u ON u.id=p.upload_id WHERE u.account_id=a.id AND {PENDING_UPLOAD}),0) AS pending_bytes, \
    (SELECT COUNT(*) FROM devices d WHERE d.account_id=a.id) AS device_count, \
    (SELECT COUNT(*) FROM devices d WHERE d.account_id=a.id AND {INSTANCE_ONLINE}) AS online_device_count, \
    (SELECT COUNT(*) FROM resources r JOIN assets s ON s.id=r.asset_id WHERE s.account_id=a.id) AS resource_count, \
    COALESCE(strftime('%Y-%m-%dT%H:%M:%SZ',(SELECT MAX(d.last_seen_at) FROM devices d WHERE d.account_id=a.id)),'') AS last_seen_at \
    FROM accounts a"
    )
}

pub(super) async fn load_user(pool: &SqlitePool, id: Uuid) -> Result<AdminUser, AppError> {
    let sql = format!("{} WHERE a.id=?", account_select());
    let mut transaction = pool.begin().await?;
    let account: AccountSummary = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| AppError::not_found("user not found"))?;
    account.check_integer_counts()?;
    let instances = load_account_instances(&mut transaction, id).await?;
    transaction.commit().await?;
    Ok(AdminUser { account, instances })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_counts_retain_exact_json_integer_boundaries() {
        assert!(require_json_integers(&[0, 123, MAX_JSON_INTEGER]).is_ok());
        for value in [-1, MAX_JSON_INTEGER + 1, i64::MAX] {
            assert!(require_json_integers(&[value]).is_err());
        }
    }
}
