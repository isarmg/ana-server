use ana_protocol::{AssetSummary, EmptyRequest, UpdateAssetRequest};
use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
};
use uuid::Uuid;

use crate::{
    audit,
    auth::AuthContext,
    error::AppError,
    platform::server_http::{ContractJson, ContractPath},
    routes::AppState,
};

use super::{
    reclamation::{OrphanBlobReconcileReport, reclaim_blob_candidates},
    summaries::load_asset_summary,
};

pub(super) async fn update_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<UpdateAssetRequest>,
) -> Result<Json<AssetSummary>, AppError> {
    if request.favorite.is_none() && request.archived.is_none() {
        return Err(AppError::bad_request("no asset state was supplied"));
    }
    let mut transaction = state.pool.begin().await?;
    let updated: Option<Uuid> = sqlx::query_scalar(
        r#"
        UPDATE assets SET
            favorite = COALESCE(?1, favorite),
            archived = COALESCE(?2, archived),
            updated_at = datetime('now')
        WHERE id = ?3 AND account_id = ?4
        RETURNING id
        "#,
    )
    .bind(request.favorite)
    .bind(request.archived)
    .bind(asset_id)
    .bind(auth.account_id)
    .fetch_optional(&mut *transaction)
    .await?;
    updated.ok_or_else(|| AppError::not_found("asset not found"))?;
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
        "asset.update",
        Some("asset"),
        Some(asset_id),
    )
    .await?;
    let asset = load_asset_summary(&mut transaction, auth.account_id, asset_id).await?;
    transaction.commit().await?;
    Ok(Json(asset))
}

pub(super) async fn get_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
) -> Result<Json<AssetSummary>, AppError> {
    let mut transaction = state.pool.begin().await?;
    let asset = load_asset_summary(&mut transaction, auth.account_id, asset_id).await?;
    transaction.commit().await?;
    Ok(Json(asset))
}

pub(super) async fn trash_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    set_trashed(&state, &auth, asset_id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn restore_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    set_trashed(&state, &auth, asset_id, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_trashed(
    state: &AppState,
    auth: &AuthContext,
    asset_id: Uuid,
    trashed: bool,
) -> Result<(), AppError> {
    let mut transaction = state.pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE assets \
         SET deleted_at = CASE WHEN ?1 THEN datetime('now') ELSE NULL END, \
             updated_at = datetime('now') \
         WHERE id = ?2 AND account_id = ?3",
    )
    .bind(trashed)
    .bind(asset_id)
    .bind(auth.account_id)
    .execute(&mut *transaction)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::not_found("asset not found"));
    }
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
        auth,
        if trashed {
            "asset.trash"
        } else {
            "asset.restore"
        },
        Some("asset"),
        Some(asset_id),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub(crate) async fn delete_asset_permanently(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    // The receipt is the only recovery authority for a published object whose
    // metadata transaction has not completed. Preserve it until reconciliation
    // establishes a terminal state; receiving uploads own only disposable parts.
    let related_uploads: Vec<(Uuid, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, commit_state IN ('commit_started','finalizing','unknown'), commit_blob_id \
         FROM uploads WHERE asset_id = ? AND account_id = ?",
    )
    .bind(asset_id)
    .bind(auth.account_id)
    .fetch_all(&mut *transaction)
    .await?;
    if related_uploads.iter().any(|(_, unresolved, _)| *unresolved) {
        return Err(AppError::conflict(
            "asset contains an unresolved upload commit; review or reconcile it before deletion",
        ));
    }
    let mut blob_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT r.blob_id FROM resources r JOIN assets a ON a.id = r.asset_id \
         WHERE a.id = ? AND a.account_id = ? AND a.deleted_at IS NOT NULL",
    )
    .bind(asset_id)
    .bind(auth.account_id)
    .fetch_all(&mut *transaction)
    .await?;
    // The cascade can also release blobs pinned by historical upload receipts.
    blob_ids.extend(
        related_uploads
            .iter()
            .filter_map(|(_, _, blob_id)| *blob_id),
    );
    blob_ids.sort_unstable();
    blob_ids.dedup();

    let deleted = sqlx::query(
        "DELETE FROM assets WHERE id = ? AND account_id = ? AND deleted_at IS NOT NULL",
    )
    .bind(asset_id)
    .bind(auth.account_id)
    .execute(&mut *transaction)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::not_found("trashed asset not found"));
    }
    audit::record_change(
        &mut transaction,
        auth.account_id,
        "asset",
        asset_id,
        "delete",
    )
    .await?;
    audit::record_in_transaction(
        &mut transaction,
        &auth,
        "asset.delete",
        Some("asset"),
        Some(asset_id),
    )
    .await?;
    transaction.commit().await?;

    // The asset deletion is already durable. Physical reclamation is a
    // separate, retryable close-out step; never return 500 after committing
    // the user-visible delete because that would invite an unsafe replay.
    let mut parts_pending = false;
    for (upload_id, _, _) in related_uploads {
        if let Err(error) =
            crate::upload_commit::reclaim_disposable_upload_parts(&state, upload_id).await
        {
            tracing::warn!(%upload_id, ?error, "deleted upload parts await reconciliation");
            parts_pending = true;
        }
    }
    let mut report = OrphanBlobReconcileReport::default();
    let candidates = blob_ids.into_iter().map(|id| (id, auth.account_id));
    match reclaim_blob_candidates(&state, candidates, &mut report).await {
        Ok(()) if report.errors == 0 && !parts_pending => Ok(StatusCode::NO_CONTENT),
        Ok(()) => {
            tracing::warn!(
                account_id = %auth.account_id,
                blob_errors = report.errors,
                parts_pending,
                "asset metadata was deleted; physical reclamation remains queued"
            );
            Ok(StatusCode::ACCEPTED)
        }
        Err(error) => {
            tracing::error!(
                account_id = %auth.account_id,
                ?error,
                "asset metadata was deleted; blob reclamation remains queued"
            );
            Ok(StatusCode::ACCEPTED)
        }
    }
}
