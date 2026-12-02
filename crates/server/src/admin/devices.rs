use axum::{extract::State, http::StatusCode};
use serde::Serialize;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::{audit, error::AppError, platform::server_http::ContractPath, routes::AppState};

#[derive(Clone, Debug, Serialize)]
pub(super) struct AdminInstance {
    id: Uuid,
    name: String,
    platform: String,
    status: String,
    online: bool,
    created_at: String,
    last_seen_at: String,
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
        return Err(AppError::not_found("device not found"));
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
    audit::record_administrator_action(
        &mut transaction,
        account_id,
        "device.instance.revoke",
        ("device", id),
    )
    .await?;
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
        return Err(AppError::not_found("device not found"));
    };
    if status != "revoked" {
        return Err(AppError::conflict("revoke the device before deleting it"));
    }
    let has_references: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM assets WHERE device_id=?1) \
             OR EXISTS(SELECT 1 FROM uploads WHERE device_id=?1) \
             OR EXISTS(SELECT 1 FROM albums WHERE device_id=?1) \
             OR EXISTS(SELECT 1 FROM api_keys WHERE device_id=?1 AND revoked_at IS NULL)",
    )
    .bind(id)
    .fetch_one(&mut *transaction)
    .await?;
    if has_references {
        return Err(AppError::conflict("device still owns backup records"));
    }
    audit::record_administrator_action(
        &mut transaction,
        account_id,
        "device.instance.delete",
        ("device", id),
    )
    .await?;
    sqlx::query("DELETE FROM devices WHERE id=?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    tracing::info!(event = "ana-server.instance.deleted", instance_id = %id, instance_type = "device");
    Ok(StatusCode::NO_CONTENT)
}

pub(super) const INSTANCE_ONLINE: &str = "(d.status='active' AND d.token_hash IS NOT NULL AND d.last_seen_at IS NOT NULL AND d.last_seen_at>=datetime('now','-10 minutes'))";
const INSTANCE_TIE_BREAK: &str = "(d.status='active') DESC,d.last_seen_at DESC,d.id";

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

pub(super) async fn load_account_instances(
    pool: &SqlitePool,
    account_id: Uuid,
) -> Result<Vec<AdminInstance>, AppError> {
    let sql = format!(
        "SELECT d.id,d.name,d.platform,d.status,{INSTANCE_ONLINE} AS online, \
         strftime('%Y-%m-%dT%H:%M:%SZ',d.created_at) created_at, \
         COALESCE(strftime('%Y-%m-%dT%H:%M:%SZ',d.last_seen_at),'') last_seen_at \
         FROM devices d WHERE d.account_id=? ORDER BY online DESC,{INSTANCE_TIE_BREAK} LIMIT 100"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(row_to_instance)
        .collect()
}
