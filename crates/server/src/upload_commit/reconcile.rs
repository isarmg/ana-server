//! Restart recovery and cleanup of storage referenced by persisted receipts.

use std::{collections::HashSet, time::Duration};

use axum::http::StatusCode;
use tokio::{sync::watch, time};
use uuid::Uuid;

use crate::{error::AppError, library::reclamation::reconcile_orphan_blobs, routes::AppState};

use super::{
    COMMITTED, FAILED, UNKNOWN, cleanup_committed_stage, complete_inner, load_commit, ready_commit,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ReconcileReport {
    pub recovered: u64,
    pub marked_unknown: u64,
    pub orphan_stages_removed: u64,
    pub upload_parts_removed: u64,
    pub orphan_blobs_removed: u64,
    pub errors: u64,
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
    let receipt: Option<(String, bool)> = sqlx::query_as(
        "SELECT commit_state, commit_staged_key IS NOT NULL FROM uploads WHERE id = ?",
    )
    .bind(upload_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some((phase, has_stage_reference)) = receipt {
        match phase.as_str() {
            COMMITTED if !has_stage_reference => {
                let record = load_commit(&state.pool, upload_id, None).await?;
                let ready = ready_commit(&record).map_err(AppError::conflict)?;
                confirm_committed_media(state, &ready).await?;
            }
            FAILED => {}
            // A pending stage reference means reconciliation has not yet
            // approved cleanup, possibly because the final object is damaged.
            _ => return Ok(0),
        }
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

async fn confirm_committed_media(
    state: &AppState,
    ready: &super::ReadyCommit<'_>,
) -> Result<(), AppError> {
    use crate::storage::ObjectState;
    let final_state = state
        .storage
        .inspect_durable_object(
            ready.account_path,
            ready.final_key,
            ready.request.content_size,
            &ready.request.content_blake3,
        )
        .await?;
    if final_state != ObjectState::Matches {
        return Err(AppError::conflict(
            "committed blob missing or corrupt; recovery files retained",
        ));
    }
    Ok(())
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
        confirm_committed_media(state, &ready).await?;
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
            let stage_reference = || {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM uploads WHERE id = ? AND commit_staged_key = ?)",
                )
                .bind(upload_id)
                .bind(&staged_key)
            };
            if stage_reference().fetch_one(&state.pool).await? {
                continue;
            }
            // A commit persists its reference before creating the stage. Hold
            // the writer from the fresh reference check through the unlink.
            let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
            if !stage_reference().fetch_one(&mut *transaction).await? {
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
