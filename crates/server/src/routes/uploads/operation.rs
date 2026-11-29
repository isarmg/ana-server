use ana_protocol::{
    CreateUploadRequest, CreateUploadResponse, UPLOAD_OPERATION_HEADER, UploadDisposition,
    parse_upload_operation,
};
use axum::{
    Json,
    extract::{Extension, State},
    http::HeaderMap,
};
use serde_json::Value;
use sqlx::{QueryBuilder, Row, Sqlite};
use uuid::Uuid;

use crate::{
    audit,
    auth::AuthContext,
    database,
    error::AppError,
    platform::server_http::ContractJson,
    routes::AppState,
    storage::ObjectState,
    upload_commit,
    upload_records::{
        BlobCandidate, SUPERSEDED_REASON, ensure_quota, is_superseded, load_blob_candidate,
        missing_parts, publish_asset_metadata, upsert_resource,
    },
};

// A legal 4096-part manifest plus bounded metadata fits this budget.
pub(super) const UPLOAD_MANIFEST_BODY_LIMIT: usize = 1024 * 1024;

pub(super) async fn create_upload(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    ContractJson(mut request): ContractJson<CreateUploadRequest>,
) -> Result<Json<CreateUploadResponse>, AppError> {
    let operation_id = headers
        .get(UPLOAD_OPERATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_upload_operation)
        .ok_or_else(|| AppError::bad_request("X-Upload-Operation must be a non-nil UUID"))?;
    let requested_bytes = normalize_upload_request(&mut request, state.config.max_part_bytes)?;
    let manifest = serde_json::to_value(&request)?;
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(response) =
        replay_upload_operation(&mut transaction, operation_id, &auth, &manifest).await?
    {
        transaction.commit().await?;
        return verified_upload_replay(&state, operation_id, &auth, &manifest, response).await;
    }
    let policy = account_policy_for_update(&mut transaction, auth.account_id).await?;
    let existing_blob =
        load_blob_candidate(&mut *transaction, auth.account_id, &request.content_blake3).await?;
    if let Some(BlobCandidate {
        id: blob_id,
        storage_path,
        stored_size,
        ..
    }) = existing_blob
    {
        transaction.rollback().await?;
        let size_matches = u64::try_from(stored_size).ok() == Some(request.content_size);
        let file_matches = size_matches
            && state
                .storage
                .inspect_object(
                    &policy.storage_path,
                    &storage_path,
                    request.content_size,
                    &request.content_blake3,
                )
                .await?
                == ObjectState::Matches;
        if !file_matches {
            return Err(AppError::conflict(
                "deduplicated blob is missing or does not match its full hash",
            ));
        }
        let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
        // Hashing releases the write lock. A concurrent retry may have created
        // this operation while the object was being verified.
        if let Some(response) =
            replay_upload_operation(&mut transaction, operation_id, &auth, &manifest).await?
        {
            transaction.commit().await?;
            return verified_upload_replay(&state, operation_id, &auth, &manifest, response).await;
        }
        let blob_still_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE id = ? AND account_id = ? \
             AND content_blake3 = ? AND storage_path = ? AND stored_size = ?)",
        )
        .bind(blob_id)
        .bind(auth.account_id)
        .bind(&request.content_blake3)
        .bind(&storage_path)
        .bind(stored_size)
        .fetch_one(&mut *transaction)
        .await?;
        if !blob_still_exists {
            return Err(AppError::conflict(
                "deduplicated blob changed during verification",
            ));
        }
        let asset_id = reserve_asset(&mut transaction, &auth, &request).await?;
        let resource_id = upsert_resource(&mut transaction, asset_id, blob_id, &request).await?;
        // Deduplication is a completed backup too. Record it in the same ordered
        // receipt ledger as uploaded resources so an older in-flight upload
        // cannot overwrite this version when it eventually completes.
        let receipt_id = operation_id;
        sqlx::query(
            r#"INSERT INTO uploads(
                 id,account_id,device_id,asset_id,source_resource_id,content_blake3,request,
                 state,commit_state,commit_final_key,commit_account_path,commit_expected_size,
                 commit_expected_blake3,commit_blob_id,commit_resource_id,commit_deduplicated,
                 created_at,updated_at,completed_at)
               VALUES(?,?,?,?,?,?,?,'complete','committed',?,?,?,?,?,?,1,
                      datetime('now'),datetime('now'),datetime('now'))"#,
        )
        .bind(receipt_id)
        .bind(auth.account_id)
        .bind(auth.device_id)
        .bind(asset_id)
        .bind(&request.source_resource_id)
        .bind(&request.content_blake3)
        .bind(&manifest)
        .bind(&storage_path)
        .bind(&policy.storage_path)
        .bind(stored_size)
        .bind(&request.content_blake3)
        .bind(blob_id)
        .bind(resource_id)
        .execute(&mut *transaction)
        .await?;
        publish_asset_metadata(&mut transaction, receipt_id, asset_id, &request).await?;
        audit::record_change(
            &mut transaction,
            auth.account_id,
            "asset",
            asset_id,
            "upsert",
        )
        .await?;
        audit::record_in_transaction(
            &mut transaction,
            &auth,
            "resource.deduplicate",
            Some("resource"),
            Some(resource_id),
        )
        .await?;
        transaction.commit().await?;
        return Ok(Json(CreateUploadResponse {
            disposition: UploadDisposition::Complete,
            upload_id: None,
            resource_id: Some(resource_id),
            missing_parts: Vec::new(),
        }));
    }

    let asset_id = reserve_asset(&mut transaction, &auth, &request).await?;

    ensure_quota(
        &mut *transaction,
        auth.account_id,
        policy.quota_bytes,
        requested_bytes,
        true,
    )
    .await?;

    let upload_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO uploads(
            id, account_id, device_id, asset_id, source_resource_id, content_blake3, request,
            created_at, updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, datetime('now'), datetime('now'))
        RETURNING id
        "#,
    )
    .bind(operation_id)
    .bind(auth.account_id)
    .bind(auth.device_id)
    .bind(asset_id)
    .bind(&request.source_resource_id)
    .bind(&request.content_blake3)
    .bind(manifest)
    .fetch_one(&mut *transaction)
    .await?;
    const PART_BIND_PARAMETERS: u32 = 4;
    const PARTS_PER_INSERT: usize =
        (database::connection_limits().max_bind_parameters / PART_BIND_PARAMETERS) as usize;
    for batch in request.parts.chunks(PARTS_PER_INSERT) {
        let mut insert = QueryBuilder::<Sqlite>::new(
            "INSERT INTO upload_parts(upload_id, part_index, expected_size, expected_blake3) ",
        );
        insert.push_values(batch, |mut row, part| {
            row.push_bind(upload_id)
                .push_bind(i64::from(part.index))
                .push_bind(part.size as i64)
                .push_bind(&part.blake3);
        });
        insert
            .build()
            .persistent(batch.len() == PARTS_PER_INSERT)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(Json(CreateUploadResponse {
        disposition: UploadDisposition::Upload,
        upload_id: Some(upload_id),
        resource_id: None,
        missing_parts: request.parts.iter().map(|part| part.index).collect(),
    }))
}

// Receipt replay retains the complete endpoint's physical-object validation.
// Hash outside the SQLite write lock, then recheck ordering before reporting
// success: a newer operation may have committed while the hash was running.
async fn verified_upload_replay(
    state: &AppState,
    operation_id: Uuid,
    auth: &AuthContext,
    manifest: &Value,
    response: CreateUploadResponse,
) -> Result<Json<CreateUploadResponse>, AppError> {
    if matches!(response.disposition, UploadDisposition::Upload) {
        return Ok(Json(response));
    }
    upload_commit::complete(state, operation_id, auth.account_id).await?;
    let mut transaction = state.pool.begin().await?;
    let response = replay_upload_operation(&mut transaction, operation_id, auth, manifest)
        .await?
        .ok_or_else(|| AppError::conflict("upload operation is no longer available"))?;
    transaction.commit().await?;
    Ok(Json(response))
}

// The client supplies its durable preparation generation, including when the
// first create response is lost. Content hashes cannot identify operations:
// a deliberate A -> B -> A edit is distinct from retrying the original A.
async fn replay_upload_operation(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    operation_id: Uuid,
    auth: &AuthContext,
    manifest: &Value,
) -> Result<Option<CreateUploadResponse>, AppError> {
    let row = sqlx::query(
        "SELECT account_id, device_id, request, commit_state, commit_resource_id, commit_error \
         FROM uploads WHERE id = ?",
    )
    .bind(operation_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.get::<Uuid, _>("account_id") != auth.account_id
        || row.get::<Uuid, _>("device_id") != auth.device_id
    {
        return Err(AppError::conflict("upload operation is unavailable"));
    }
    if &row.get::<Value, _>("request") != manifest {
        return Err(AppError::conflict("upload operation manifest changed"));
    }
    if is_superseded(&mut **transaction, operation_id).await?
        || row.get::<Option<String>, _>("commit_error").as_deref() == Some(SUPERSEDED_REASON)
    {
        return Err(AppError::upload_superseded());
    }
    match row.get::<String, _>("commit_state").as_str() {
        "committed" => Ok(Some(CreateUploadResponse {
            disposition: UploadDisposition::Complete,
            upload_id: None,
            resource_id: Some(row.try_get::<Uuid, _>("commit_resource_id")?),
            missing_parts: Vec::new(),
        })),
        "receiving" | "commit_started" | "finalizing" => Ok(Some(CreateUploadResponse {
            disposition: UploadDisposition::Upload,
            upload_id: Some(operation_id),
            resource_id: None,
            missing_parts: missing_parts(&mut **transaction, operation_id).await?,
        })),
        _ => Err(AppError::conflict("upload operation cannot be resumed")),
    }
}

async fn reserve_asset(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    auth: &AuthContext,
    request: &CreateUploadRequest,
) -> Result<Uuid, AppError> {
    // A pending upload needs an asset ID for its receipt, but it must not
    // modify a visible asset before its resource and sync event commit.
    if let Some(id) = sqlx::query_scalar(
        "SELECT id FROM assets WHERE account_id = ? AND device_id = ? AND source_asset_id = ?",
    )
    .bind(auth.account_id)
    .bind(auth.device_id)
    .bind(&request.source_asset_id)
    .fetch_optional(&mut **transaction)
    .await?
    {
        return Ok(id);
    }
    Ok(sqlx::query_scalar(
        r#"
        INSERT INTO assets(
            id, account_id, device_id, source_asset_id, media_kind, source_created_at_ms, favorite,
            created_at, updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, datetime('now'), datetime('now'))
        RETURNING id
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(auth.account_id)
    .bind(auth.device_id)
    .bind(&request.source_asset_id)
    .bind(request.media_kind.as_str())
    .bind(request.source_created_at_ms)
    .bind(
        request
            .metadata
            .as_ref()
            .and_then(|value| value.get("favorite"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    )
    .fetch_one(&mut **transaction)
    .await?)
}

fn normalize_upload_request(
    request: &mut CreateUploadRequest,
    max_part_bytes: usize,
) -> Result<i64, AppError> {
    if request.source_asset_id.is_empty()
        || request.source_resource_id.is_empty()
        || request.filename.is_empty()
        || request.mime_type.is_empty()
        || !is_blake3(&request.content_blake3)
        || request.parts.is_empty()
        || request.parts.len() > 4096
        || request.source_asset_id.len() > 4096
        || request.source_resource_id.len() > 4096
        || request.role.is_empty()
        || request.role.len() > 64
        || request.filename.len() > 1024
        || request.mime_type.len() > 255
        || request.metadata.as_ref().is_some_and(|value| {
            serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() > 64 * 1024)
        })
    {
        return Err(AppError::bad_request("upload manifest is incomplete"));
    }
    // Hash verification, replay identity and blob lookup use canonical digests.
    request.content_blake3.make_ascii_lowercase();
    let mut total = 0_u64;
    for (position, part) in request.parts.iter_mut().enumerate() {
        if part.index as usize != position
            || (part.size == 0 && request.content_size != 0)
            || part.size > max_part_bytes as u64
            || !is_blake3(&part.blake3)
        {
            return Err(AppError::bad_request("invalid part manifest"));
        }
        part.blake3.make_ascii_lowercase();
        total = total
            .checked_add(part.size)
            .ok_or_else(|| AppError::bad_request("upload size overflow"))?;
    }
    if total != request.content_size {
        return Err(AppError::bad_request(
            "part sizes do not match content_size",
        ));
    }
    i64::try_from(total).map_err(|_| AppError::bad_request("upload is too large"))
}

fn is_blake3(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

struct AccountPolicy {
    storage_path: String,
    quota_bytes: i64,
}

async fn account_policy_for_update(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
) -> Result<AccountPolicy, AppError> {
    let row = sqlx::query("SELECT storage_path, quota_bytes FROM accounts WHERE id = ?")
        .bind(account_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(AppError::unauthorized)?;
    Ok(AccountPolicy {
        storage_path: row.get("storage_path"),
        quota_bytes: row.get("quota_bytes"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn mobile_manifest_budget_accepts_4096_parts_and_rejects_overflow() {
        let mut request: CreateUploadRequest = serde_json::from_value(serde_json::json!({
            "source_asset_id":"asset", "source_resource_id":"resource", "media_kind":"photo",
            "role":"primary", "filename":"photo.jpg", "mime_type":"image/jpeg", "source_created_at_ms":0,
            "storage_encoding":"plain-v1", "content_size":4096, "content_blake3":"a".repeat(64),
            "metadata":{"description":"x".repeat(64 * 1024 - 32)},
            "parts":(0..4096).map(|index| serde_json::json!({"index":index,"size":1,"blake3":"b".repeat(64)})).collect::<Vec<_>>()
        })).unwrap();
        let bytes = serde_json::to_vec(&request).unwrap();
        assert!(
            bytes.len() > 64 * 1024,
            "exercise the old body-limit failure"
        );
        assert!(bytes.len() <= UPLOAD_MANIFEST_BODY_LIMIT);
        normalize_upload_request(&mut request, 16 * 1024 * 1024).unwrap();
        request.parts.push(ana_protocol::UploadPartSpec {
            index: 4096,
            size: 1,
            blake3: "b".repeat(64),
        });
        request.content_size += 1;
        assert_eq!(
            normalize_upload_request(&mut request, 16 * 1024 * 1024)
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        request.parts.truncate(1);
        request.content_size = 16 * 1024 * 1024 + 1;
        request.parts[0].size = request.content_size;
        assert_eq!(
            normalize_upload_request(&mut request, 16 * 1024 * 1024)
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
    }
}
