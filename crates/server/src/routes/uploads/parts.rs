use ana_protocol::UploadPartSpec;
use axum::{
    body::Body,
    extract::{Extension, State},
    http::StatusCode,
};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    auth::AuthContext, error::AppError, platform::server_http::ContractPath, routes::AppState,
};

pub(super) async fn put_part(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath((upload_id, index)): ContractPath<(Uuid, u32)>,
    body: Body,
) -> Result<StatusCode, AppError> {
    let Some(spec) = receiving_part(&state.pool, auth.account_id, upload_id, index).await? else {
        return Ok(StatusCode::NO_CONTENT);
    };
    let _admission = state.upload_admission.acquire(auth.device_id).await?;
    let part = state
        .storage
        .stage_part(upload_id, &spec, body, state.config.max_part_bytes)
        .await?;
    // Stream and verify the network body before taking either lock. Publication
    // must be serialized with completion, and its manifest with asset deletion.
    let _guard = state.storage.lock_upload_commit(upload_id).await?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let Some(current) =
        receiving_part(&mut *transaction, auth.account_id, upload_id, index).await?
    else {
        return Ok(StatusCode::NO_CONTENT);
    };
    if current.size != spec.size || current.blake3 != spec.blake3 {
        return Err(AppError::conflict("upload part manifest changed"));
    }
    state.storage.publish_part(upload_id, &spec, part).await?;
    sqlx::query(
        "UPDATE upload_parts SET received_size = expected_size, received_at = datetime('now') WHERE upload_id = ? AND part_index = ?",
    )
    .bind(upload_id)
    .bind(i64::from(index))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn receiving_part<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    account_id: Uuid,
    upload_id: Uuid,
    index: u32,
) -> Result<Option<UploadPartSpec>, AppError> {
    let row = sqlx::query(
        r#"
        SELECT p.expected_size, p.expected_blake3, u.commit_state
        FROM upload_parts p JOIN uploads u ON u.id = p.upload_id
        WHERE p.upload_id = ? AND p.part_index = ? AND u.account_id = ?
        "#,
    )
    .bind(upload_id)
    .bind(i64::from(index))
    .bind(account_id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(|| AppError::not_found("upload part not found"))?;
    let commit_state: &str = row.get("commit_state");
    if commit_state == "committed" {
        return Ok(None);
    }
    if commit_state != "receiving" {
        return Err(AppError::conflict(
            "upload parts are frozen after commit starts",
        ));
    }
    Ok(Some(UploadPartSpec {
        index,
        size: row.get::<i64, _>("expected_size") as u64,
        blake3: row.get("expected_blake3"),
    }))
}
