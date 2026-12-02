use ana_protocol::CreateUploadRequest;
use axum::http::StatusCode;
use serde_json::Value;
use sqlx::{Sqlite, SqliteExecutor, Transaction};
use uuid::Uuid;

use crate::{audit, auth::AuthContext, error::AppError};

pub(crate) const SUPERSEDED_REASON: &str = "superseded by newer committed resource";

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct BlobCandidate {
    pub(crate) id: Uuid,
    pub(crate) storage_path: String,
    pub(crate) stored_size: i64,
    pub(crate) content_blake3: String,
}

impl BlobCandidate {
    pub(crate) fn matches(&self, request: &CreateUploadRequest) -> bool {
        u64::try_from(self.stored_size).ok() == Some(request.content_size)
            && self.content_blake3 == request.content_blake3
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct AccountPolicy {
    pub(crate) storage_path: String,
    pub(crate) quota_bytes: i64,
}

impl AccountPolicy {
    pub(crate) async fn load(
        transaction: &mut Transaction<'_, Sqlite>,
        account_id: Uuid,
    ) -> Result<Self, AppError> {
        sqlx::query_as("SELECT storage_path, quota_bytes FROM accounts WHERE id = ?")
            .bind(account_id)
            .fetch_optional(&mut **transaction)
            .await?
            .ok_or_else(AppError::unauthorized)
    }
}

pub(crate) struct UploadOperation<'a> {
    pub(crate) id: Uuid,
    pub(crate) account_id: Uuid,
    pub(crate) asset_id: Uuid,
    pub(crate) request: &'a CreateUploadRequest,
}

pub(crate) enum Publication<'a> {
    Finalizing { deduplicated: bool },
    ReusedBlob(&'a AuthContext),
}

impl UploadOperation<'_> {
    pub(crate) async fn insert(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        device_id: Uuid,
        manifest: &Value,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"
            INSERT INTO uploads(
                id, account_id, device_id, asset_id, source_resource_id, content_blake3, request,
                created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, datetime('now'), datetime('now'))
            "#,
        )
        .bind(self.id)
        .bind(self.account_id)
        .bind(device_id)
        .bind(self.asset_id)
        .bind(&self.request.source_resource_id)
        .bind(&self.request.content_blake3)
        .bind(manifest)
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }

    /// Publish an already verified blob and its receipt in the caller's write transaction.
    pub(crate) async fn publish(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        account_path: &str,
        blob: &BlobCandidate,
        publication: Publication<'_>,
    ) -> Result<Uuid, AppError> {
        let (phase, deduplicated, actor, action) = match publication {
            Publication::Finalizing { deduplicated } => (
                "finalizing",
                deduplicated,
                ("system", None),
                "upload.commit",
            ),
            Publication::ReusedBlob(auth) => (
                "receiving",
                true,
                auth.audit_actor(),
                "resource.deduplicate",
            ),
        };
        let resource_id =
            upsert_resource(transaction, self.asset_id, blob.id, self.request).await?;
        let updated = sqlx::query(
            r#"
            UPDATE uploads
            SET state = 'complete', commit_state = 'committed',
                commit_account_path = ?, commit_expected_size = ?, commit_expected_blake3 = ?,
                commit_blob_id = ?, commit_resource_id = ?, commit_final_key = ?,
                commit_deduplicated = ?, commit_error = NULL,
                completed_at = datetime('now'), updated_at = datetime('now')
            WHERE id = ? AND commit_state = ?
            "#,
        )
        .bind(account_path)
        .bind(blob.stored_size)
        .bind(&blob.content_blake3)
        .bind(blob.id)
        .bind(resource_id)
        .bind(&blob.storage_path)
        .bind(deduplicated)
        .bind(self.id)
        .bind(phase)
        .execute(&mut **transaction)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(AppError::conflict("upload commit changed concurrently"));
        }
        publish_asset_metadata(transaction, self.id, self.asset_id, self.request).await?;
        audit::record_change(
            transaction,
            self.account_id,
            "asset",
            self.asset_id,
            "upsert",
        )
        .await?;
        audit::record_event(
            transaction,
            self.account_id,
            actor,
            action,
            (Some("resource"), Some(resource_id)),
        )
        .await?;
        Ok(resource_id)
    }
}

pub(crate) async fn load_blob_candidate<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: Uuid,
    content_blake3: &str,
) -> Result<Option<BlobCandidate>, AppError> {
    Ok(sqlx::query_as(
        "SELECT id, storage_path, stored_size, content_blake3 FROM blobs \
         WHERE account_id = ? AND content_blake3 = ?",
    )
    .bind(account_id)
    .bind(content_blake3)
    .fetch_optional(executor)
    .await?)
}

pub(crate) async fn is_superseded<'e>(
    executor: impl SqliteExecutor<'e>,
    upload_id: Uuid,
) -> Result<bool, AppError> {
    // Seek to receipts after this one instead of scanning the committed-state index.
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM uploads AS newer NOT INDEXED JOIN uploads AS current ON current.id = ? \
         WHERE newer.account_id = current.account_id AND newer.asset_id = current.asset_id \
         AND newer.source_resource_id = current.source_resource_id \
         AND newer.rowid > current.rowid AND newer.commit_state = 'committed')",
    )
    .bind(upload_id)
    .fetch_one(executor)
    .await?)
}

pub(crate) async fn missing_parts<'e>(
    executor: impl SqliteExecutor<'e>,
    upload_id: Uuid,
) -> Result<Vec<u32>, AppError> {
    let indexes: Vec<i32> = sqlx::query_scalar(
        "SELECT part_index FROM upload_parts WHERE upload_id = ? AND received_at IS NULL ORDER BY part_index",
    )
    .bind(upload_id)
    .fetch_all(executor)
    .await?;
    Ok(indexes.into_iter().map(|index| index as u32).collect())
}

pub(crate) async fn ensure_quota<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: Uuid,
    quota_bytes: i64,
    requested_bytes: i64,
    include_unknown: bool,
) -> Result<(), AppError> {
    if quota_bytes == 0 {
        return Ok(());
    }
    let (used_bytes, reserved_bytes): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            (SELECT COALESCE(SUM(stored_size), 0) FROM blobs WHERE account_id = ?1),
            (SELECT COALESCE(SUM(p.expected_size), 0)
             FROM upload_parts p JOIN uploads u ON u.id = p.upload_id
             WHERE u.account_id = ?1 AND u.state = 'uploading'
               AND (u.commit_state IN ('receiving', 'commit_started', 'finalizing')
                    OR (?2 AND u.commit_state = 'unknown')))
        "#,
    )
    .bind(account_id)
    .bind(include_unknown)
    .fetch_one(executor)
    .await?;
    let projected = used_bytes
        .checked_add(reserved_bytes)
        .and_then(|value| value.checked_add(requested_bytes))
        .unwrap_or(i64::MAX);
    if projected > quota_bytes {
        return Err(quota_exceeded());
    }
    Ok(())
}

pub(crate) fn quota_exceeded() -> AppError {
    AppError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "account storage quota exceeded",
    )
}

async fn publish_asset_metadata(
    transaction: &mut Transaction<'_, Sqlite>,
    upload_id: Uuid,
    asset_id: Uuid,
    request: &CreateUploadRequest,
) -> Result<(), AppError> {
    // Related resources may finish out of order. The newest committed receipt
    // supplies shared asset metadata, including when an older resource arrives later.
    // Search only receipts newer than this one, even for devices with large histories.
    sqlx::query(
        r#"
        UPDATE assets
        SET media_kind = ?1, source_created_at_ms = ?2, updated_at = datetime('now')
        WHERE id = ?3 AND NOT EXISTS (
            SELECT 1 FROM uploads AS newer NOT INDEXED
            WHERE newer.rowid > (SELECT rowid FROM uploads WHERE id = ?4)
              AND newer.asset_id = ?3 AND newer.commit_state = 'committed'
        )
        "#,
    )
    .bind(request.media_kind.as_str())
    .bind(request.source_created_at_ms)
    .bind(asset_id)
    .bind(upload_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn upsert_resource(
    transaction: &mut Transaction<'_, Sqlite>,
    asset_id: Uuid,
    blob_id: Uuid,
    request: &CreateUploadRequest,
) -> Result<Uuid, AppError> {
    Ok(sqlx::query_scalar(
        r#"
        INSERT INTO resources(
            id, asset_id, blob_id, source_resource_id, role, filename, mime_type,
            metadata, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, datetime('now'))
        ON CONFLICT(asset_id, source_resource_id) DO UPDATE SET
            blob_id = excluded.blob_id,
            role = excluded.role,
            filename = excluded.filename,
            mime_type = excluded.mime_type,
            metadata = excluded.metadata
        RETURNING id
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(asset_id)
    .bind(blob_id)
    .bind(&request.source_resource_id)
    .bind(&request.role)
    .bind(&request.filename)
    .bind(&request.mime_type)
    .bind(&request.metadata)
    .fetch_one(&mut **transaction)
    .await?)
}
