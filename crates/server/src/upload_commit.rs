use std::collections::HashSet;
use std::time::Duration;

use ana_protocol::CreateUploadRequest;
use axum::http::StatusCode;
use sqlx::{Row, SqlitePool};
use tokio::{sync::watch, time};
use uuid::Uuid;

use crate::{
    audit,
    error::AppError,
    library::reclamation::{
        OrphanBlobReconcileReport, reclaim_blob_candidates, reconcile_orphan_blobs,
    },
    routes::AppState,
    storage::{CommitKeys, ObjectState},
    upload_records::{
        BlobCandidate, SUPERSEDED_REASON, ensure_quota, is_superseded, load_blob_candidate,
        publish_asset_metadata, quota_exceeded, upsert_resource,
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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ReconcileReport {
    pub recovered: u64,
    pub marked_unknown: u64,
    pub orphan_stages_removed: u64,
    pub upload_parts_removed: u64,
    pub orphan_blobs_removed: u64,
    pub errors: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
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
    expected_size: u64,
    expected_blake3: &'a str,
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
    #[cfg_attr(not(test), allow(unused_variables))] failpoint: Option<CommitFailpoint>,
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
    #[cfg_attr(not(test), allow(unused_variables))] failpoint: Option<CommitFailpoint>,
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
    let mut final_verified = false;
    if record.commit_state == COMMIT_STARTED {
        match state
            .storage
            .inspect_object(
                ready.account_path,
                ready.final_key,
                ready.expected_size,
                ready.expected_blake3,
            )
            .await
        {
            Ok(ObjectState::Matches) => final_verified = true,
            Ok(ObjectState::Mismatch) => {
                return mark_unknown(state, &record, "final blob hash or size conflicts").await;
            }
            Ok(ObjectState::Missing) if ready.staged_key.is_none() => {
                return mark_unknown(state, &record, "deduplicated blob is missing").await;
            }
            Ok(ObjectState::Missing) => {
                let Some(staged_key) = ready.staged_key else {
                    return mark_unknown(state, &record, "upload commit has no staged key").await;
                };
                if let Err(error) = state
                    .storage
                    .assemble_commit(
                        ready.account_path,
                        ready.upload_id,
                        &ready.request.parts,
                        staged_key,
                        ready.expected_size,
                        ready.expected_blake3,
                    )
                    .await
                {
                    tracing::warn!(upload_id = %upload_id, ?error, "failed to assemble upload commit");
                    if error.status == StatusCode::CONFLICT {
                        return mark_failed(state, upload_id, error.message()).await;
                    }
                    return Err(error);
                }
                stop_at(failpoint, CommitFailpoint::StageFsync)?;
            }
            Err(error) => {
                return mark_unknown(
                    state,
                    &record,
                    &format!("cannot safely inspect final blob: {error}"),
                )
                .await;
            }
        }
        transition_to_finalizing(&state.pool, upload_id).await?;
        stop_at(failpoint, CommitFailpoint::Finalizing)?;
    }

    if !final_verified {
        match state
            .storage
            .inspect_object(
                ready.account_path,
                ready.final_key,
                ready.expected_size,
                ready.expected_blake3,
            )
            .await
        {
            Ok(ObjectState::Matches) => {}
            Ok(ObjectState::Mismatch) => {
                return mark_unknown(state, &record, "final blob hash or size conflicts").await;
            }
            Ok(ObjectState::Missing) => {
                let Some(staged_key) = ready.staged_key else {
                    return mark_unknown(state, &record, "deduplicated blob is missing").await;
                };
                if let Err(error) = state
                    .storage
                    .publish_commit(
                        ready.account_path,
                        ready.upload_id,
                        staged_key,
                        ready.final_key,
                        ready.expected_size,
                        ready.expected_blake3,
                    )
                    .await
                {
                    return mark_unknown(
                        state,
                        &record,
                        &format!("cannot prove final blob publication: {error}"),
                    )
                    .await;
                }
                stop_at(failpoint, CommitFailpoint::Published)?;
            }
            Err(error) => {
                return mark_unknown(
                    state,
                    &record,
                    &format!("cannot safely inspect final blob: {error}"),
                )
                .await;
            }
        }
    }

    let outcome = commit_metadata_with_race_retry(state, &ready).await?;
    stop_at(failpoint, CommitFailpoint::MetadataCommitted)?;
    if let Some(staged_key) = ready.staged_key
        && let Err(error) =
            cleanup_committed_stage(state, ready.upload_id, ready.account_path, staged_key).await
    {
        tracing::warn!(upload_id = %upload_id, ?error, "committed staged blob needs reconciliation cleanup");
    }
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
    let row = sqlx::query("SELECT storage_path, quota_bytes FROM accounts WHERE id = ?")
        .bind(record.account_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(AppError::unauthorized)?;
    let account_path: String = row.get("storage_path");
    let quota_bytes: i64 = row.get("quota_bytes");
    let existing = load_blob_candidate(
        &mut *transaction,
        record.account_id,
        &record.request.content_blake3,
    )
    .await?;

    let (next_state, keys, blob_id) = if let Some(existing) = existing {
        (
            FINALIZING,
            CommitKeys {
                staged: String::new(),
                final_blob: existing.storage_path,
            },
            existing.id,
        )
    } else {
        ensure_commit_quota(
            &mut transaction,
            record.account_id,
            quota_bytes,
            record.upload_id,
        )
        .await?;
        (
            COMMIT_STARTED,
            state.storage.commit_keys(
                &account_path,
                record.upload_id,
                &record.request.content_blake3,
            )?,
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
        .bind((!keys.staged.is_empty()).then_some(keys.staged))
        .bind(keys.final_blob)
        .bind(account_path)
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
    .bind(ready.expected_blake3)
    .bind(
        i64::try_from(ready.request.content_size).map_err(|_| {
            AppError::conflict("upload expected size cannot be represented by SQLite")
        })?,
    )
    .bind(
        i64::try_from(ready.expected_size).map_err(|_| {
            AppError::conflict("upload expected size cannot be represented by SQLite")
        })?,
    )
    .bind(ready.final_key)
    .bind(serde_json::to_value(&ready.request.parts)?)
    .execute(&mut *transaction)
    .await?;

    let actual = load_blob_candidate(&mut *transaction, ready.account_id, ready.expected_blake3)
        .await?
        .ok_or_else(|| AppError::conflict("blob metadata insert did not persist"))?;
    // The pending receipt pins the known final path from publication through
    // this transaction. A different path needs its own verification outside
    // the SQLite writer, followed by a match on all the observed metadata.
    let approved = actual.storage_path == ready.final_key && candidate_matches(&actual, ready)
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
        sqlx::query(
            "INSERT INTO audit_events(\
             account_id, actor_kind, actor_id, action, entity_kind, entity_id, occurred_at) \
             VALUES (?, 'system', NULL, 'upload.superseded', 'upload', ?, datetime('now'))",
        )
        .bind(ready.account_id)
        .bind(ready.upload_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        return Ok(MetadataResult::Superseded { blob_id: actual.id });
    }
    let resource_id =
        upsert_resource(&mut transaction, ready.asset_id, actual.id, ready.request).await?;
    audit::record_change(
        &mut transaction,
        ready.account_id,
        "asset",
        ready.asset_id,
        "upsert",
    )
    .await?;
    sqlx::query(
        r#"
        INSERT INTO audit_events(
            account_id, actor_kind, actor_id, action, entity_kind, entity_id, occurred_at
        ) VALUES (?, 'system', NULL, 'upload.commit', 'resource', ?, datetime('now'))
        "#,
    )
    .bind(ready.account_id)
    .bind(resource_id)
    .execute(&mut *transaction)
    .await?;
    let deduplicated = ready.staged_key.is_none() || actual.id != ready.proposed_blob_id;
    let updated = sqlx::query(
        r#"
        UPDATE uploads
        SET state = 'complete', commit_state = 'committed', commit_blob_id = ?,
            commit_resource_id = ?, commit_final_key = ?, commit_deduplicated = ?,
            commit_error = NULL,
            completed_at = datetime('now'),
            updated_at = datetime('now')
        WHERE id = ? AND commit_state = 'finalizing'
        "#,
    )
    .bind(actual.id)
    .bind(resource_id)
    .bind(&actual.storage_path)
    .bind(deduplicated)
    .bind(ready.upload_id)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::conflict("upload commit changed concurrently"));
    }
    publish_asset_metadata(
        &mut transaction,
        ready.upload_id,
        ready.asset_id,
        ready.request,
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
    if !candidate_matches(candidate, ready) {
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
            ready.expected_size,
            ready.expected_blake3,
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

fn candidate_matches(candidate: &BlobCandidate, ready: &ReadyCommit<'_>) -> bool {
    u64::try_from(candidate.stored_size).ok() == Some(ready.expected_size)
        && candidate.content_blake3 == ready.expected_blake3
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
    let metadata = sqlx::query(
        r#"
        SELECT b.storage_path, b.stored_size, b.content_blake3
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
    if metadata.get::<String, _>("storage_path") != ready.final_key
        || u64::try_from(metadata.get::<i64, _>("stored_size")).ok() != Some(ready.expected_size)
        || metadata.get::<String, _>("content_blake3") != ready.expected_blake3
    {
        return mark_unknown(state, record, "committed blob/resource metadata conflicts").await;
    }
    match state
        .storage
        .inspect_object(
            ready.account_path,
            ready.final_key,
            ready.expected_size,
            ready.expected_blake3,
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
    if let Some(staged_key) = ready.staged_key {
        cleanup_committed_stage(state, ready.upload_id, ready.account_path, staged_key).await?;
    }
    Ok(CommitOutcome {
        resource_id,
        asset_id: ready.asset_id,
        deduplicated: record.deduplicated,
    })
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
        expected_size,
        expected_blake3,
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

#[cfg(test)]
fn stop_at(current: Option<CommitFailpoint>, expected: CommitFailpoint) -> Result<(), AppError> {
    if current == Some(expected) {
        return Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("test crash after {expected:?}"),
        ));
    }
    Ok(())
}

#[cfg(not(test))]
fn stop_at<T>(_current: Option<T>, _expected: T) -> Result<(), AppError> {
    Ok(())
}

/// Recheck whether parts are disposable under the upload's existing commit lock.
pub(crate) async fn reclaim_disposable_upload_parts(
    state: &AppState,
    upload_id: Uuid,
) -> Result<u64, AppError> {
    if !state.storage.has_upload_parts(upload_id)? {
        return Ok(0);
    }
    let _guard = state.storage.lock_upload_commit(upload_id).await?;
    let commit_state: Option<String> =
        sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_optional(&state.pool)
            .await?;
    if commit_state
        .as_deref()
        .is_some_and(|phase| !matches!(phase, COMMITTED | FAILED))
    {
        return Ok(0);
    }
    state.storage.remove_upload_parts(upload_id)
}

async fn reconcile_upload_parts(state: &AppState) -> Result<(u64, u64), AppError> {
    let mut directories = state.storage.upload_directories()?;
    let mut removed = 0_u64;
    let mut errors = 0_u64;
    loop {
        let batch = directories
            .by_ref()
            .take(256)
            .collect::<Result<Vec<_>, _>>()?;
        if batch.is_empty() {
            break;
        }
        let mut query = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id FROM uploads WHERE commit_state NOT IN ('committed', 'failed') AND id IN (",
        );
        {
            let mut separated = query.separated(",");
            for id in &batch {
                separated.push_bind(*id);
            }
        }
        query.push(")");
        let retained: HashSet<Uuid> = query
            .build_query_scalar()
            .fetch_all(&state.pool)
            .await?
            .into_iter()
            .collect();
        for id in batch {
            if retained.contains(&id) {
                continue;
            }
            match reclaim_disposable_upload_parts(state, id).await {
                Ok(count) => removed = removed.saturating_add(count),
                Err(error) => {
                    errors = errors.saturating_add(1);
                    tracing::warn!(upload_id = %id, ?error, "upload part cleanup will be retried");
                }
            }
        }
        tokio::task::yield_now().await;
    }
    Ok((removed, errors))
}

async fn reconcile_committed_stage(state: &AppState, upload_id: Uuid) -> Result<(), AppError> {
    let _guard = state.storage.lock_upload_commit(upload_id).await?;
    let record = match load_commit(&state.pool, upload_id, None).await {
        Ok(record) if record.commit_state == COMMITTED => record,
        Ok(_) => return Ok(()),
        Err(error) if error.status == StatusCode::NOT_FOUND => return Ok(()),
        Err(error) => return Err(error),
    };
    if let Some(staged_key) = record.staged_key.as_deref() {
        let ready = ready_commit(&record).map_err(AppError::conflict)?;
        cleanup_committed_stage(state, upload_id, ready.account_path, staged_key).await?;
    }
    Ok(())
}

async fn reconcile_upload_commits(state: &AppState) -> Result<ReconcileReport, AppError> {
    let upload_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT id FROM uploads
        WHERE commit_state IN ('commit_started', 'finalizing')
           OR (commit_state = 'committed' AND commit_staged_key IS NOT NULL)
        ORDER BY updated_at, id
        "#,
    )
    .fetch_all(&state.pool)
    .await?;
    let mut report = ReconcileReport::default();
    for upload_id in upload_ids {
        let before: Option<String> =
            sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
                .bind(upload_id)
                .fetch_optional(&state.pool)
                .await?;
        let Some(before) = before else { continue };
        let result = if before == COMMITTED {
            reconcile_committed_stage(state, upload_id).await
        } else {
            complete_inner(state, upload_id, None, None)
                .await
                .map(|_| ())
        };
        match result {
            Ok(_) => {
                if before != COMMITTED {
                    report.recovered = report.recovered.saturating_add(1);
                }
            }
            Err(error) => {
                let after: Option<String> =
                    sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
                        .bind(upload_id)
                        .fetch_optional(&state.pool)
                        .await?;
                match after.as_deref() {
                    None => continue,
                    Some(UNKNOWN) => {
                        report.marked_unknown = report.marked_unknown.saturating_add(1)
                    }
                    Some(_) => report.errors = report.errors.saturating_add(1),
                }
                tracing::warn!(upload_id = %upload_id, ?error, "upload reconciliation did not complete");
            }
        }
    }

    Ok(report)
}

pub(crate) async fn reconcile_all(state: &AppState) -> Result<ReconcileReport, AppError> {
    // Each phase checks its own durable references and can proceed if another fails.
    let commits = reconcile_upload_commits(state)
        .await
        .inspect_err(|error| tracing::warn!(?error, "upload commit recovery scan failed"));
    let blobs = reconcile_orphan_blobs(state)
        .await
        .inspect_err(|error| tracing::warn!(?error, "orphan blob scan failed"));
    let parts = reconcile_upload_parts(state)
        .await
        .inspect_err(|error| tracing::warn!(?error, "upload part scan failed"));
    let stages = reconcile_orphan_stages(state)
        .await
        .inspect_err(|error| tracing::warn!(?error, "orphan stage scan failed"));

    let mut report = commits?;
    let blobs = blobs?;
    let (parts_removed, part_errors) = parts?;
    let (stages_removed, stage_errors) = stages?;
    report.orphan_blobs_removed = blobs.removed;
    report.upload_parts_removed = parts_removed;
    report.orphan_stages_removed = stages_removed;
    report.errors = report
        .errors
        .saturating_add(blobs.errors)
        .saturating_add(part_errors)
        .saturating_add(stage_errors);
    Ok(report)
}

pub(crate) async fn reconcile_periodically(
    state: &AppState,
    mut shutdown: watch::Receiver<bool>,
    period: Duration,
) {
    let mut interval = time::interval_at(time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = crate::platform::server_runtime::wait_for_shutdown(&mut shutdown) => return,
            _ = interval.tick() => {
                // A phase logs its error; the following tick retries the scan.
                let _ = reconcile_all(state).await;
            }
        }
    }
}

pub(crate) async fn reconcile_orphan_stages(state: &AppState) -> Result<(u64, u64), AppError> {
    let mut removed_count = 0_u64;
    let mut errors = 0_u64;
    let accounts: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, storage_path FROM accounts ORDER BY id")
            .fetch_all(&state.pool)
            .await?;
    for (account_id, account_path) in accounts {
        let stages = match state.storage.commit_stages(&account_path) {
            Ok(stages) => stages,
            Err(error) => {
                errors = errors.saturating_add(1);
                tracing::warn!(account_id = %account_id, ?error, "failed to scan orphan commit staging files");
                continue;
            }
        };
        for (upload_id, staged_key) in stages {
            // Scan without blocking writers, then keep a short writer lock
            // from the current reference check through each individual unlink.
            // A new commit persists its stage key before creating the file.
            // The validated filename embeds its owning upload UUID; use that
            // primary key rather than scanning historical operation receipts.
            let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
            let referenced: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ? AND commit_staged_key = ?)",
            )
            .bind(upload_id)
            .bind(&staged_key)
            .fetch_one(&mut *transaction)
            .await?;
            if !referenced {
                match state
                    .storage
                    .remove_commit_stage(&account_path, upload_id, &staged_key)
                {
                    Ok(true) => removed_count = removed_count.saturating_add(1),
                    Ok(false) => {}
                    Err(error) => {
                        errors = errors.saturating_add(1);
                        tracing::warn!(account_id = %account_id, ?error, "failed to clean orphan commit staging file");
                    }
                }
            }
            transaction.commit().await?;
        }
    }
    Ok((removed_count, errors))
}
