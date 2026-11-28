use axum::{
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::Response,
};
use sha2::{Digest, Sha256};
use std::time::Instant;
use tracing::Instrument;
use uuid::Uuid;

use crate::{error::AppError, routes::AppState};

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub account_id: Uuid,
    pub device_id: Uuid,
    pub actor_kind: String,
    pub actor_id: Uuid,
    pub credential_hash: Vec<u8>,
}

pub async fn require_auth(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let header = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(AppError::unauthorized)?;
    let token = header
        .strip_prefix("Bearer ")
        .ok_or_else(AppError::unauthorized)?;
    let token_hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let observed_at = Instant::now();
    let credential: Option<(Uuid, Uuid, Uuid, bool, i64)> = sqlx::query_as(
        r#"
        SELECT d.account_id, d.id, d.id, 0 AS is_api_key,
               COALESCE(MAX(0, unixepoch(d.last_seen_at) + 300 - unixepoch('now')), 0)
        FROM devices d
        WHERE d.token_hash = ?1 AND d.status = 'active'
        UNION ALL
        SELECT k.account_id, k.device_id, k.id, 1,
               COALESCE(MAX(0, unixepoch(k.last_used_at) + 300 - unixepoch('now')), 0)
        FROM api_keys k
        JOIN devices d ON d.id = k.device_id AND d.account_id = k.account_id
        WHERE k.token_hash = ?1 AND k.revoked_at IS NULL AND d.status = 'active'
        ORDER BY is_api_key
        LIMIT 1
        "#,
    )
    .bind(token_hash.as_slice())
    .fetch_optional(&state.pool)
    .await?;
    let (account_id, device_id, actor_id, is_api_key, usage_delay) =
        credential.ok_or_else(AppError::unauthorized)?;
    let actor_kind = if is_api_key { "api_key" } else { "device" };
    request.extensions_mut().insert(AuthContext {
        account_id,
        device_id,
        actor_kind: actor_kind.into(),
        actor_id,
        credential_hash: token_hash.to_vec(),
    });
    let started = Instant::now();
    let span = tracing::info_span!("ana-server.instance.request", instance_id = %device_id,
        instance_type = "device", account_id = %account_id);
    let response = next.run(request).instrument(span).await;
    tracing::info!(event = "ana-server.instance.request_completed", instance_id = %device_id,
        instance_type = "device", status = response.status().as_u16(),
        duration_ms = started.elapsed().as_millis() as u64);
    // Skip the SQLite writer for fresh usage. The one-second margin covers the
    // subsecond portion of the whole-second timestamp returned by SQLite.
    let usage_is_due = u64::try_from(usage_delay)
        .is_ok_and(|seconds| observed_at.elapsed().as_secs().saturating_add(1) >= seconds);
    let request_succeeded =
        response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED;
    if request_succeeded && usage_is_due {
        let update = if is_api_key {
            sqlx::query(
                "UPDATE api_keys SET last_used_at = datetime('now') \
                 WHERE id = ? AND token_hash = ? AND revoked_at IS NULL \
                   AND (last_used_at IS NULL OR last_used_at <= datetime('now', '-300 seconds'))",
            )
        } else {
            sqlx::query(
                "UPDATE devices SET last_seen_at = datetime('now') \
                 WHERE id = ? AND token_hash = ? AND status = 'active' \
                   AND (last_seen_at IS NULL OR last_seen_at <= datetime('now', '-300 seconds'))",
            )
        };
        if let Err(error) = update
            .bind(actor_id)
            .bind(token_hash.as_slice())
            .execute(&state.pool)
            .await
        {
            tracing::warn!(event = "ana-server.instance.authentication_usage_write_failed", instance_id = %device_id, instance_type = "device", ?error, "failed to record successful API authentication use");
        }
    }
    Ok(response)
}
