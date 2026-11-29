use ana_protocol::{API_BASE_PATH, MediaKind, ResourceManifest, StorageEncoding};
use axum::{
    Json, Router,
    extract::{Extension, State},
    routing::get,
};
use serde_json::Value;
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::{
    auth::AuthContext, error::AppError, media_delivery, platform::server_http::ContractPath,
};

use super::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/resources", get(list_resources))
        .route("/resources/{id}", get(resource_manifest))
        .route("/resources/{id}/content", get(media_delivery::content))
        .route("/resources/{id}/preview", get(media_delivery::preview))
}

async fn list_resources(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<ResourceManifest>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT r.id AS resource_id, r.asset_id, r.source_resource_id, r.role, r.filename,
               r.mime_type, r.metadata,
               a.source_asset_id, a.media_kind, a.source_created_at_ms,
               b.plaintext_size, b.content_blake3, b.part_manifest
        FROM resources r
        JOIN assets a ON a.id = r.asset_id
        JOIN blobs b ON b.id = r.blob_id
        WHERE a.account_id = ? AND a.deleted_at IS NULL
        ORDER BY a.source_created_at_ms DESC, r.created_at DESC
        LIMIT 1000
        "#,
    )
    .bind(auth.account_id)
    .fetch_all(&state.pool)
    .await?;
    let resources = rows
        .iter()
        .map(resource_manifest_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(resources))
}

async fn resource_manifest(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(resource_id): ContractPath<Uuid>,
) -> Result<Json<ResourceManifest>, AppError> {
    Ok(Json(
        load_manifest(&state.pool, auth.account_id, resource_id).await?,
    ))
}

async fn load_manifest(
    pool: &SqlitePool,
    account_id: Uuid,
    resource_id: Uuid,
) -> Result<ResourceManifest, AppError> {
    let row = sqlx::query(
        r#"
        SELECT r.id AS resource_id, r.asset_id, r.source_resource_id, r.role, r.filename,
               r.mime_type, r.metadata,
               a.source_asset_id, a.media_kind, a.source_created_at_ms,
               b.plaintext_size, b.content_blake3, b.part_manifest
        FROM resources r
        JOIN assets a ON a.id = r.asset_id
        JOIN blobs b ON b.id = r.blob_id
        WHERE r.id = ? AND a.account_id = ?
        "#,
    )
    .bind(resource_id)
    .bind(account_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::not_found("resource not found"))?;
    resource_manifest_from_row(&row)
}

fn resource_manifest_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ResourceManifest, AppError> {
    let resource_id: Uuid = row.get("resource_id");
    let media_kind = match row.get::<String, _>("media_kind").as_str() {
        "photo" => MediaKind::Photo,
        "video" => MediaKind::Video,
        _ => MediaKind::Other,
    };
    Ok(ResourceManifest {
        resource_id,
        asset_id: row.get("asset_id"),
        source_asset_id: row.get("source_asset_id"),
        source_resource_id: row.get("source_resource_id"),
        media_kind,
        role: row.get("role"),
        filename: row.get("filename"),
        mime_type: row.get("mime_type"),
        source_created_at_ms: row.get("source_created_at_ms"),
        content_size: row.get::<i64, _>("plaintext_size") as u64,
        content_blake3: row.get("content_blake3"),
        storage_encoding: StorageEncoding::PlainV1,
        metadata: row.get("metadata"),
        parts: serde_json::from_value(row.get::<Value, _>("part_manifest"))?,
        content_path: format!("{API_BASE_PATH}/resources/{resource_id}/content"),
    })
}
