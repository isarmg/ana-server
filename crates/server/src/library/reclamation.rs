//! Reclaim unreferenced SQLite blob rows and their descriptor-rooted objects.

use sqlx::{QueryBuilder, Sqlite};
use uuid::Uuid;

use crate::{error::AppError, routes::AppState};

/// Result of draining blob rows that no resource references. The blob row is
/// the durable deletion intent: it is removed in the same SQLite transaction
/// that unlinks the object, so a filesystem failure never creates an
/// untracked object outside the database.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OrphanBlobReconcileReport {
    pub removed: u64,
    pub errors: u64,
}

// An unresolved receipt can pin a path under a different proposed blob ID.
const ORPHAN_BLOB_FILTER: &str = "NOT EXISTS (SELECT 1 FROM resources r WHERE r.blob_id = b.id) \
    AND NOT EXISTS (SELECT 1 FROM uploads u WHERE u.commit_blob_id = b.id) \
    AND NOT EXISTS (SELECT 1 FROM uploads u \
                    WHERE u.commit_state IN ('commit_started', 'finalizing', 'unknown') \
                      AND u.account_id = b.account_id AND u.commit_final_key = b.storage_path)";

pub(crate) async fn reconcile_orphan_blobs(
    state: &AppState,
    account_filter: Option<Uuid>,
) -> Result<OrphanBlobReconcileReport, AppError> {
    const BATCH_SIZE: i64 = 256;
    let mut after = None::<Uuid>;
    let mut report = OrphanBlobReconcileReport::default();
    loop {
        // Bound each page before checking references. Advance over pinned and
        // failed rows as well so they cannot prevent later rows being reclaimed.
        let mut query = QueryBuilder::<Sqlite>::new(
            "WITH batch AS MATERIALIZED (SELECT id, account_id, storage_path FROM blobs WHERE 1=1",
        );
        if let Some(account_id) = account_filter {
            query.push(" AND account_id = ").push_bind(account_id);
        }
        if let Some(id) = after {
            query.push(" AND id > ").push_bind(id);
        }
        query
            .push(" ORDER BY id LIMIT ")
            .push_bind(BATCH_SIZE)
            .push(") SELECT b.id, b.account_id, ")
            .push(ORPHAN_BLOB_FILTER)
            .push(" AS is_orphan FROM batch b ORDER BY b.id");
        let page: Vec<(Uuid, Uuid, bool)> = query.build_query_as().fetch_all(&state.pool).await?;
        after = page.last().map(|(id, _, _)| *id);
        let end = page.len() < BATCH_SIZE as usize;
        reclaim_blob_candidates(
            state,
            page.into_iter()
                .filter_map(|(id, account_id, is_orphan)| is_orphan.then_some((id, account_id))),
            &mut report,
        )
        .await?;
        if end {
            return Ok(report);
        }
        tokio::task::yield_now().await;
    }
}

/// Remove unreferenced blob objects without ever losing their durable lookup
/// row first. `DELETE ... RETURNING` obtains SQLite's write lock and makes the
/// row unavailable to concurrent deduplication while the rooted unlink runs.
/// On unlink failure the transaction rolls back, leaving both row and file for
/// the next startup/periodic reconciliation pass. If commit fails after
/// unlink, the restored row points to a missing unreferenced file and the next
/// pass safely finishes the metadata deletion.
pub(super) async fn reclaim_blob_candidates(
    state: &AppState,
    candidates: impl IntoIterator<Item = (Uuid, Uuid)>,
    report: &mut OrphanBlobReconcileReport,
) -> Result<(), AppError> {
    for (blob_id, account_id) in candidates {
        let mut transaction = state.pool.begin().await?;
        let mut query = QueryBuilder::<Sqlite>::new("DELETE FROM blobs AS b WHERE b.id = ");
        query
            .push_bind(blob_id)
            .push(" AND b.account_id = ")
            .push_bind(account_id)
            .push(" AND ")
            .push(ORPHAN_BLOB_FILTER)
            .push(" RETURNING storage_path");
        let orphan: Option<String> = query
            .build_query_scalar()
            .fetch_optional(&mut *transaction)
            .await?;
        let Some(object_path) = orphan else {
            transaction.rollback().await?;
            continue;
        };
        let account_path: String =
            sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id = ?")
                .bind(account_id)
                .fetch_one(&mut *transaction)
                .await?;
        match state.storage.remove_blob(&account_path, &object_path).await {
            Ok(()) => {
                transaction.commit().await?;
                report.removed = report.removed.saturating_add(1);
            }
            Err(error) => {
                transaction.rollback().await?;
                report.errors = report.errors.saturating_add(1);
                tracing::warn!(
                    blob_id = %blob_id,
                    account_id = %account_id,
                    ?error,
                    "orphan blob reclamation will be retried"
                );
            }
        }
    }
    Ok(())
}
