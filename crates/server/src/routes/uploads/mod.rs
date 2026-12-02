mod operation;
mod parts;

use ana_protocol::{CompleteUploadResponse, EmptyRequest, UploadStatusResponse};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Extension, State},
    routing::{get, post, put},
};
use uuid::Uuid;

use crate::{
    auth::AuthContext,
    error::AppError,
    platform::server_http::{ContractJson, ContractPath},
    upload_commit,
    upload_records::{is_superseded, missing_parts},
};

use super::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/uploads",
            post(operation::create_upload)
                .layer(DefaultBodyLimit::max(operation::UPLOAD_MANIFEST_BODY_LIMIT)),
        )
        .route("/uploads/{id}", get(upload_status))
        .route("/uploads/{id}/parts/{index}", put(parts::put_part))
        .route("/uploads/{id}/complete", post(complete_upload))
}

async fn upload_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(upload_id): ContractPath<Uuid>,
) -> Result<Json<UploadStatusResponse>, AppError> {
    let mut transaction = state.pool.begin().await?;
    let state_value: String =
        sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ? AND account_id = ?")
            .bind(upload_id)
            .bind(auth.account_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or_else(|| AppError::not_found("upload not found"))?;
    let missing_parts = missing_parts(&mut *transaction, upload_id).await?;
    transaction.commit().await?;
    Ok(Json(UploadStatusResponse {
        upload_id,
        state: state_value,
        missing_parts,
    }))
}

async fn complete_upload(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(upload_id): ContractPath<Uuid>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<Json<CompleteUploadResponse>, AppError> {
    let outcome = upload_commit::complete(&state, upload_id, auth.account_id).await?;
    // A historical receipt can verify its own blob, but the reply's resource
    // ID resolves to the latest version. Check after verification completes.
    if is_superseded(&state.pool, upload_id).await? {
        return Err(AppError::upload_superseded());
    }
    Ok(Json(CompleteUploadResponse {
        resource_id: outcome.resource_id,
        asset_id: outcome.asset_id,
        deduplicated: outcome.deduplicated,
    }))
}
