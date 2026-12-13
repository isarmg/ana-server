mod reconcile;

#[cfg(test)]
pub(crate) use reconcile::reconcile_orphan_stages;
pub(crate) use reconcile::{
    reclaim_disposable_upload_parts, reconcile_all, reconcile_periodically,
};

use ana_protocol::CreateUploadRequest;
use axum::http::StatusCode;
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::{
    audit,
    error::AppError,
    library::reclamation::{OrphanBlobReconcileReport, reclaim_blob_candidates},
    routes::AppState,
    storage::ObjectState,
    upload_records::{
        AccountPolicy, BlobCandidate, Publication, SUPERSEDED_REASON, UploadOperation,
        ensure_quota, is_superseded, load_blob_candidate, quota_exceeded,
    },
};

const RECEIVING: &str = "receiving";
const COMMIT_STARTED: &str = "commit_started";
const FINALIZING: &str = "finalizing";
const COMMITTED: &str = "committed";
const UNKNOWN: &str = "unknown";
const FAILED: &str = "failed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommitOutcome {
    pub resource_id: Uuid,
    pub asset_id: Uuid,
    pub deduplicated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitFailpoint {
    CommitStarted,
    StageFsync,
    Finalizing,
    Published,
    MetadataCommitted,
}

#[derive(Debug, sqlx::FromRow)]
struct CommitRecord {
    upload_id: Uuid,
    account_id: Uuid,
    asset_id: Uuid,
    #[sqlx(json)]
    request: CreateUploadRequest,
    commit_state: String,
    commit_error: Option<String>,
    staged_key: Option<String>,
    final_key: Option<String>,
    commit_account_path: Option<String>,
    expected_size: Option<i64>,
    expected_blake3: Option<String>,
    blob_id: Option<Uuid>,
    resource_id: Option<Uuid>,
    deduplicated: bool,
    current_account_path: String,
}

#[derive(Debug)]
struct ReadyCommit<'a> {
    upload_id: Uuid,
    account_id: Uuid,
    asset_id: Uuid,
    request: &'a CreateUploadRequest,
    staged_key: Option<&'a str>,
    final_key: &'a str,
    account_path: &'a str,
    proposed_blob_id: Uuid,
}

enum MetadataResult {
    Committed(CommitOutcome),
    ValidateCandidate(BlobCandidate),
    AccountPathChanged,
    Superseded { blob_id: Uuid },
}

pub(crate) async fn complete(
    state: &AppState,
    upload_id: Uuid,
    account_id: Uuid,
) -> Result<CommitOutcome, AppError> {
    complete_inner(state, upload_id, Some(account_id), None).await
}

#[cfg(test)]
pub(crate) async fn complete_with_failpoint(
    state: &AppState,
    upload_id: Uuid,
    account_id: Uuid,
    failpoint: CommitFailpoint,
) -> Result<CommitOutcome, AppError> {
    complete_inner(state, upload_id, Some(account_id), Some(failpoint)).await
}

async fn complete_inner(
    state: &AppState,
    upload_id: Uuid,
    required_account_id: Option<Uuid>,
    failpoint: Option<CommitFailpoint>,
) -> Result<CommitOutcome, AppError> {
    // Authorize a real upload before any filesystem lock directory or keyed limit.
    let device_id: Uuid = sqlx::query_scalar(
        "SELECT device_id FROM uploads WHERE id = ?1 AND (?2 IS NULL OR account_id = ?2)",
    )
    .bind(upload_id)
    .bind(required_account_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::not_found("upload not found"))?;
    let permit = state.completion_admission.try_acquire(device_id)?;
    let state = state.clone();
    // The owned task retains the work permit after an HTTP request is cancelled.
    crate::routes::admission::run_completion(permit, async move {
        complete_work(&state, upload_id, required_account_id, failpoint).await
    })
    .await
}

async fn complete_work(
    state: &AppState,
    upload_id: Uuid,
    required_account_id: Option<Uuid>,
    failpoint: Option<CommitFailpoint>,
) -> Result<CommitOutcome, AppError> {
    let _guard = state.storage.lock_upload_commit(upload_id).await?;
    let mut record = load_commit(&state.pool, upload_id, required_account_id).await?;
    match record.commit_state.as_str() {
        COMMITTED => return validate_committed(state, &record).await,
        UNKNOWN => return Err(AppError::conflict("upload commit state is unknown")),
        FAILED if record.commit_error.as_deref() == Some(SUPERSEDED_REASON) => {
            return Err(AppError::upload_superseded());
        }
        FAILED => return Err(AppError::conflict("upload commit has failed")),
        RECEIVING => {
            record = begin_commit(state, record).await?;
            stop_at(failpoint, CommitFailpoint::CommitStarted)?;
        }
        COMMIT_STARTED | FINALIZING => {}
        _ => return mark_unknown(state, &record, "invalid persisted commit state").await,
    }

    let ready = match ready_commit(&record) {
        Ok(ready) => ready,
        Err(message) => return mark_unknown(state, &record, message).await,
    };
    let stage_to_publish = match state
        .storage
        .inspect_durable_object(
            ready.account_path,
            ready.final_key,
            ready.request.content_size,
            &ready.request.content_blake3,
        )
        .await
    {
        Ok(ObjectState::Matches) => None,
        Ok(ObjectState::Mismatch) => {
            return mark_unknown(state, &record, "final blob hash or size conflicts").await;
        }
        Ok(ObjectState::Missing) => match ready.staged_key {
            Some(staged_key) => Some(staged_key),
            None => return mark_unknown(state, &record, "deduplicated blob is missing").await,
        },
        Err(error) if error.status.is_server_error() => return Err(error),
        Err(error) => {
            return mark_unknown(
                state,
                &record,
                &format!("cannot safely inspect final blob: {error}"),
            )
            .await;
        }
    };
    let stage_to_assemble = if let Some(staged_key) = stage_to_publish {
        match record.commit_state.as_str() {
            COMMIT_STARTED => Some(staged_key),
            _ => match state.storage.commit_stage_exists(
                ready.account_path,
                ready.upload_id,
                staged_key,
            ) {
                Ok(true) => None,
                Ok(false) => Some(staged_key),
                Err(error) if error.status.is_server_error() => return Err(error),
                Err(error) => {
                    return mark_unknown(
                        state,
                        &record,
                        &format!("cannot safely inspect staged blob: {error}"),
                    )
                    .await;
                }
            },
        }
    } else {
        None
    };
    if let Some(staged_key) = stage_to_assemble {
        // Recovery checks the final object first. If neither name exists,
        // rebuild only from all the independently verified durable parts.
        if let Err(error) = state
            .storage
            .assemble_commit(
                ready.account_path,
                ready.upload_id,
                &ready.request.parts,
                staged_key,
                ready.request.content_size,
                &ready.request.content_blake3,
            )
            .await
        {
            tracing::warn!(upload_id = %upload_id, ?error, "failed to assemble upload commit");
            if error.status == StatusCode::CONFLICT {
                // At finalizing, preserve evidence if recovery cannot prove
                // either a safe final object or its complete source parts.
                if record.commit_state == FINALIZING {
                    return mark_unknown(state, &record, error.message()).await;
                }
                return mark_failed(state, upload_id, error.message()).await;
            }
            return Err(error);
        }
        stop_at(failpoint, CommitFailpoint::StageFsync)?;
    }
    if record.commit_state == COMMIT_STARTED {
        transition_to_finalizing(&state.pool, upload_id).await?;
        stop_at(failpoint, CommitFailpoint::Finalizing)?;
    }

    // Publishing verifies the destination whether this receipt or a concurrent
    // writer created the final object.
    if let Some(staged_key) = stage_to_publish {
        if let Err(error) = state
            .storage
            .publish_commit(
                ready.account_path,
                ready.upload_id,
                staged_key,
                ready.final_key,
                ready.request.content_size,
                &ready.request.content_blake3,
            )
            .await
        {
            if error.status.is_server_error() {
                // An I/O failure may be transient or follow a successful rename.
                // Keep finalizing so the next pass can recheck both names.
                return Err(error);
            }
            return mark_unknown(
                state,
                &record,
                &format!("cannot prove final blob publication: {error}"),
            )
            .await;
        }
        stop_at(failpoint, CommitFailpoint::Published)?;
    }

    let outcome = commit_metadata_with_race_retry(state, &ready).await?;
    stop_at(failpoint, CommitFailpoint::MetadataCommitted)?;
    cleanup_stage_after_commit(state, &ready).await;
    remove_terminal_upload_parts(state, upload_id);
    Ok(outcome)
}

async fn begin_commit(state: &AppState, record: CommitRecord) -> Result<CommitRecord, AppError> {
    if record.request.parts.is_empty()
        || record.request.content_size
            != record
                .request
                .parts
                .iter()
                .try_fold(0_u64, |sum, part| sum.checked_add(part.size))
                .ok_or_else(|| AppError::conflict("upload manifest size overflow"))?
    {
        return mark_failed(
            state,
            record.upload_id,
            "persisted upload manifest is invalid",
        )
        .await;
    }
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM upload_parts WHERE upload_id = ? AND received_at IS NULL)",
    )
    .bind(record.upload_id)
    .fetch_one(&state.pool)
    .await?;
    if missing {
        return Err(AppError::conflict("upload still has missing parts"));
    }

    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let policy = AccountPolicy::load(&mut transaction, record.account_id).await?;
    let existing = load_blob_candidate(
        &mut *transaction,
        record.account_id,
        &record.request.content_blake3,
    )
    .await?;

    let (next_state, staged_key, final_key, blob_id) = if let Some(existing) = existing {
        (FINALIZING, None, existing.storage_path, existing.id)
    } else {
        ensure_commit_quota(
            &mut transaction,
            record.account_id,
            policy.quota_bytes,
            record.upload_id,
        )
        .await?;
        let keys = state.storage.commit_keys(
            &policy.storage_path,
            record.upload_id,
            &record.request.content_blake3,
        )?;
        (
            COMMIT_STARTED,
            Some(keys.staged),
            keys.final_blob,
            Uuid::new_v4(),
        )
    };
    let updated =
        sqlx::query(
            r#"
        UPDATE uploads
        SET commit_state = ?, commit_staged_key = ?, commit_final_key = ?,
            commit_account_path = ?, commit_expected_size = ?, commit_expected_blake3 = ?,
            commit_blob_id = ?, commit_resource_id = NULL, commit_error = NULL,
            commit_deduplicated = 0,
            commit_started_at = datetime('now'), finalized_at = NULL,
            updated_at = datetime('now')
        WHERE id = ? AND commit_state = 'receiving'
        "#,
        )
        .bind(next_state)
        .bind(staged_key)
        .bind(final_key)
        .bind(&policy.storage_path)
        .bind(i64::try_from(record.request.content_size).map_err(|_| {
            AppError::conflict("upload expected size cannot be represented by SQLite")
        })?)
        .bind(&record.request.content_blake3)
        .bind(blob_id)
        .bind(record.upload_id)
        .execute(&mut *transaction)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::conflict("upload commit changed concurrently"));
    }
    transaction.commit().await?;
    load_commit(&state.pool, record.upload_id, Some(record.account_id)).await
}

async fn transition_to_finalizing(pool: &SqlitePool, upload_id: Uuid) -> Result<(), AppError> {
    let updated = sqlx::query(
        "UPDATE uploads SET commit_state = 'finalizing', finalized_at = datetime('now'), updated_at = datetime('now') WHERE id = ? AND commit_state = 'commit_started'",
    )
    .bind(upload_id)
    .execute(pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::conflict("upload commit changed concurrently"));
    }
    Ok(())
}

async fn commit_metadata_with_race_retry(
    state: &AppState,
    ready: &ReadyCommit<'_>,
) -> Result<CommitOutcome, AppError> {
    let mut approved_candidate = None;
    for _ in 0..3 {
        match commit_metadata(state, ready, approved_candidate.as_ref()).await? {
            MetadataResult::Committed(outcome) => return Ok(outcome),
            MetadataResult::ValidateCandidate(candidate) => {
                validate_blob_candidate(state, ready, &candidate).await?;
                approved_candidate = Some(candidate);
            }
            MetadataResult::AccountPathChanged => {
                return mark_unknown_message(
                    &state.pool,
                    ready.upload_id,
                    "account storage path changed during upload commit",
                )
                .await;
            }
            MetadataResult::Superseded { blob_id } => {
                remove_terminal_upload_parts(state, ready.upload_id);
                if let Some(staged_key) = ready.staged_key
                    && let Err(error) = state.storage.remove_commit_stage(
                        ready.account_path,
                        ready.upload_id,
                        staged_key,
                    )
                {
                    tracing::warn!(upload_id = %ready.upload_id, ?error, "superseded staging cleanup needs retry");
                }
                if let Err(error) = reclaim_blob_candidates(
                    state,
                    [(blob_id, ready.account_id)],
                    &mut OrphanBlobReconcileReport::default(),
                )
                .await
                {
                    tracing::warn!(upload_id = %ready.upload_id, ?error, "superseded blob cleanup needs retry");
                }
                return Err(AppError::upload_superseded());
            }
        }
    }
    Err(AppError::conflict(
        "blob metadata changed repeatedly during commit",
    ))
}

async fn commit_metadata(
    state: &AppState,
    ready: &ReadyCommit<'_>,
    approved_candidate: Option<&BlobCandidate>,
) -> Result<MetadataResult, AppError> {
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let current_account_path: Option<String> =
        sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id = ?")
            .bind(ready.account_id)
            .fetch_optional(&mut *transaction)
            .await?;
    if current_account_path.as_deref() != Some(ready.account_path) {
        transaction.rollback().await?;
        return Ok(MetadataResult::AccountPathChanged);
    }
    let content_size = i64::try_from(ready.request.content_size)
        .map_err(|_| AppError::conflict("upload expected size cannot be represented by SQLite"))?;
    sqlx::query(
        r#"
        INSERT INTO blobs(
            id, account_id, content_blake3, plaintext_size, stored_size, storage_path,
            part_manifest, storage_encoding, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, 'plain-v1', datetime('now'))
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(ready.proposed_blob_id)
    .bind(ready.account_id)
    .bind(&ready.request.content_blake3)
    .bind(content_size)
    .bind(content_size)
    .bind(ready.final_key)
    .bind(serde_json::to_value(&ready.request.parts)?)
    .execute(&mut *transaction)
    .await?;

    let actual = load_blob_candidate(
        &mut *transaction,
        ready.account_id,
        &ready.request.content_blake3,
    )
    .await?
    .ok_or_else(|| AppError::conflict("blob metadata insert did not persist"))?;
    // The pending receipt pins the known final path from publication through
    // this transaction. A different path needs its own verification outside
    // the SQLite writer, followed by a match on all the observed metadata.
    let approved = actual.storage_path == ready.final_key && actual.matches(ready.request)
        || approved_candidate == Some(&actual);
    if !approved {
        transaction.rollback().await?;
        return Ok(MetadataResult::ValidateCandidate(actual));
    }

    // Two versions of one source resource may upload concurrently. A late
    // completion of the older upload must not replace a newer committed one.
    if is_superseded(&mut *transaction, ready.upload_id).await? {
        // The blob row remains a durable reclamation intent if unlink fails.
        // Clearing the upload's blob/stage references lets normal reconciliation
        // remove both files without an untracked object or a stale receipt.
        let changed = sqlx::query(
            "UPDATE uploads SET state = 'failed', commit_state = 'failed', \
             commit_blob_id = NULL, commit_resource_id = NULL, commit_staged_key = NULL, \
             commit_error = ?, error = ?, updated_at = datetime('now') \
             WHERE id = ? AND commit_state = 'finalizing'",
        )
        .bind(SUPERSEDED_REASON)
        .bind(SUPERSEDED_REASON)
        .bind(ready.upload_id)
        .execute(&mut *transaction)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(AppError::conflict("superseded upload changed concurrently"));
        }
        audit::record_event(
            &mut transaction,
            ready.account_id,
            ("system", None),
            "upload.superseded",
            (Some("upload"), Some(ready.upload_id)),
        )
        .await?;
        transaction.commit().await?;
        return Ok(MetadataResult::Superseded { blob_id: actual.id });
    }
    let deduplicated = ready.staged_key.is_none() || actual.id != ready.proposed_blob_id;
    let resource_id = UploadOperation {
        id: ready.upload_id,
        account_id: ready.account_id,
        asset_id: ready.asset_id,
        request: ready.request,
    }
    .publish(
        &mut transaction,
        ready.account_path,
        &actual,
        Publication::Finalizing { deduplicated },
    )
    .await?;
    transaction.commit().await?;
    Ok(MetadataResult::Committed(CommitOutcome {
        resource_id,
        asset_id: ready.asset_id,
        deduplicated,
    }))
}

async fn validate_blob_candidate(
    state: &AppState,
    ready: &ReadyCommit<'_>,
    candidate: &BlobCandidate,
) -> Result<(), AppError> {
    if !candidate.matches(ready.request) {
        return mark_unknown_message(
            &state.pool,
            ready.upload_id,
            "existing blob metadata conflicts with upload manifest",
        )
        .await;
    }
    match state
        .storage
        .inspect_object(
            ready.account_path,
            &candidate.storage_path,
            ready.request.content_size,
            &ready.request.content_blake3,
        )
        .await
    {
        Ok(ObjectState::Matches) => Ok(()),
        Ok(ObjectState::Missing | ObjectState::Mismatch) => {
            mark_unknown_message(
                &state.pool,
                ready.upload_id,
                "existing blob file is missing or corrupt",
            )
            .await
        }
        Err(error) => {
            mark_unknown_message(
                &state.pool,
                ready.upload_id,
                &format!("cannot safely validate existing blob: {error}"),
            )
            .await
        }
    }
}

async fn validate_committed(
    state: &AppState,
    record: &CommitRecord,
) -> Result<CommitOutcome, AppError> {
    let ready = match ready_commit(record) {
        Ok(ready) => ready,
        Err(message) => return mark_unknown(state, record, message).await,
    };
    let resource_id = match record.resource_id {
        Some(resource_id) => resource_id,
        None => return mark_unknown(state, record, "committed upload has no resource id").await,
    };
    let metadata: Option<BlobCandidate> = sqlx::query_as(
        r#"
        SELECT b.id, b.storage_path, b.stored_size, b.content_blake3
        FROM blobs b
        WHERE b.id = ? AND b.account_id = ?
          AND EXISTS (
              SELECT 1 FROM resources r WHERE r.id = ? AND r.asset_id = ?
          )
        "#,
    )
    .bind(ready.proposed_blob_id)
    .bind(ready.account_id)
    .bind(resource_id)
    .bind(ready.asset_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(metadata) = metadata else {
        return mark_unknown(state, record, "committed blob/resource metadata is missing").await;
    };
    if metadata.storage_path != ready.final_key || !metadata.matches(ready.request) {
        return mark_unknown(state, record, "committed blob/resource metadata conflicts").await;
    }
    match state
        .storage
        .inspect_object(
            ready.account_path,
            ready.final_key,
            ready.request.content_size,
            &ready.request.content_blake3,
        )
        .await
    {
        Ok(ObjectState::Matches) => {}
        Ok(ObjectState::Missing | ObjectState::Mismatch) => {
            return mark_unknown(state, record, "committed blob is missing or corrupt").await;
        }
        Err(error) => {
            return mark_unknown(
                state,
                record,
                &format!("cannot safely validate committed blob: {error}"),
            )
            .await;
        }
    }
    cleanup_stage_after_commit(state, &ready).await;
    Ok(CommitOutcome {
        resource_id,
        asset_id: ready.asset_id,
        deduplicated: record.deduplicated,
    })
}

async fn cleanup_stage_after_commit(state: &AppState, ready: &ReadyCommit<'_>) {
    if let Some(staged_key) = ready.staged_key
        && let Err(error) =
            cleanup_committed_stage(state, ready.upload_id, ready.account_path, staged_key).await
    {
        tracing::warn!(upload_id = %ready.upload_id, ?error, "committed staged blob needs reconciliation cleanup");
    }
}

async fn cleanup_committed_stage(
    state: &AppState,
    upload_id: Uuid,
    account_path: &str,
    staged_key: &str,
) -> Result<(), AppError> {
    state
        .storage
        .remove_commit_stage(account_path, upload_id, staged_key)?;
    sqlx::query(
        "UPDATE uploads SET commit_staged_key = NULL, updated_at = datetime('now') \
         WHERE id = ? AND commit_state = 'committed' AND commit_staged_key = ?",
    )
    .bind(upload_id)
    .bind(staged_key)
    .execute(&state.pool)
    .await?;
    Ok(())
}

fn ready_commit(record: &CommitRecord) -> Result<ReadyCommit<'_>, &'static str> {
    let account_path = record
        .commit_account_path
        .as_deref()
        .ok_or("upload commit has no account path")?;
    if account_path != record.current_account_path {
        return Err("account storage path changed during upload commit");
    }
    let expected_size = record
        .expected_size
        .and_then(|value| u64::try_from(value).ok())
        .ok_or("upload commit has no valid expected size")?;
    let expected_blake3 = record
        .expected_blake3
        .as_deref()
        .ok_or("upload commit has no expected hash")?;
    if expected_size != record.request.content_size
        || expected_blake3 != record.request.content_blake3
    {
        return Err("upload commit proof does not match its request");
    }
    Ok(ReadyCommit {
        upload_id: record.upload_id,
        account_id: record.account_id,
        asset_id: record.asset_id,
        request: &record.request,
        staged_key: record.staged_key.as_deref(),
        final_key: record
            .final_key
            .as_deref()
            .ok_or("upload commit has no final key")?,
        account_path,
        proposed_blob_id: record.blob_id.ok_or("upload commit has no blob id")?,
    })
}

async fn load_commit(
    pool: &SqlitePool,
    upload_id: Uuid,
    required_account_id: Option<Uuid>,
) -> Result<CommitRecord, AppError> {
    sqlx::query_as(
        r#"
        SELECT u.id AS upload_id, u.account_id, u.asset_id, u.request,
               u.commit_state, u.commit_error, u.commit_account_path,
               u.commit_staged_key AS staged_key, u.commit_final_key AS final_key,
               u.commit_expected_size AS expected_size, u.commit_expected_blake3 AS expected_blake3,
               u.commit_blob_id AS blob_id, u.commit_resource_id AS resource_id,
               u.commit_deduplicated AS deduplicated,
               a.storage_path AS current_account_path
        FROM uploads u
        JOIN accounts a ON a.id = u.account_id
        WHERE u.id = ? AND (?2 IS NULL OR u.account_id = ?2)
        "#,
    )
    .bind(upload_id)
    .bind(required_account_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::not_found("upload not found"))
}

async fn ensure_commit_quota(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    account_id: Uuid,
    quota_bytes: i64,
    upload_id: Uuid,
) -> Result<(), AppError> {
    if quota_bytes == 0 {
        return Ok(());
    }
    let upload_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ? AND account_id = ?)")
            .bind(upload_id)
            .bind(account_id)
            .fetch_one(&mut **transaction)
            .await?;
    if !upload_exists {
        return Err(quota_exceeded());
    }
    // This upload already holds its reservation. Unknown commits remain
    // reserved for new requests, but cannot block existing commit recovery.
    ensure_quota(&mut **transaction, account_id, quota_bytes, 0, false).await
}

async fn mark_unknown<T>(
    state: &AppState,
    record: &CommitRecord,
    reason: &str,
) -> Result<T, AppError> {
    mark_unknown_message(&state.pool, record.upload_id, reason).await
}

async fn mark_failed<T>(state: &AppState, upload_id: Uuid, reason: &str) -> Result<T, AppError> {
    sqlx::query(
        "UPDATE uploads SET commit_state = 'failed', commit_error = ?, error = ?, updated_at = datetime('now') WHERE id = ?",
    )
    .bind(reason)
    .bind(reason)
    .bind(upload_id)
    .execute(&state.pool)
    .await?;
    remove_terminal_upload_parts(state, upload_id);
    Err(AppError::conflict(format!(
        "upload commit failed validation: {reason}"
    )))
}

// The caller holds this upload's commit lock and has persisted a terminal receipt.
fn remove_terminal_upload_parts(state: &AppState, upload_id: Uuid) {
    if let Err(error) = state.storage.remove_upload_parts(upload_id) {
        tracing::warn!(%upload_id, ?error, "terminal upload parts await reconciliation");
    }
}

async fn mark_unknown_message<T>(
    pool: &SqlitePool,
    upload_id: Uuid,
    reason: &str,
) -> Result<T, AppError> {
    sqlx::query(
        "UPDATE uploads SET commit_state = 'unknown', commit_error = ?, error = ?, updated_at = datetime('now') WHERE id = ? AND commit_state <> 'unknown'",
    )
    .bind(reason)
    .bind(reason)
    .bind(upload_id)
    .execute(pool)
    .await?;
    Err(AppError::conflict(format!(
        "upload commit state requires review: {reason}"
    )))
}

fn stop_at(current: Option<CommitFailpoint>, expected: CommitFailpoint) -> Result<(), AppError> {
    if current == Some(expected) {
        return Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("test crash after {expected:?}"),
        ));
    }
    Ok(())
}
