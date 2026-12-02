use axum::{
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::Response,
};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use std::time::Instant;
use tracing::Instrument;
use uuid::Uuid;

use crate::{error::AppError, routes::AppState};

#[derive(Clone, Copy)]
pub(crate) enum Credential {
    Device,
    ApiKey(Uuid),
}

#[derive(Clone)]
pub struct AuthContext {
    pub account_id: Uuid,
    pub device_id: Uuid,
    credential: Credential,
    credential_hash: [u8; 32],
}

impl AuthContext {
    pub(crate) fn audit_actor(&self) -> (&'static str, Option<Uuid>) {
        match self.credential {
            Credential::Device => ("device", Some(self.device_id)),
            Credential::ApiKey(id) => ("api_key", Some(id)),
        }
    }

    /// Recheck the authenticated token in the transaction changing credentials.
    pub(crate) async fn require_current(
        &self,
        connection: &mut SqliteConnection,
    ) -> Result<(), AppError> {
        let key_id = match self.credential {
            Credential::Device => None,
            Credential::ApiKey(id) => Some(id),
        };
        let valid: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM devices d
                WHERE d.id = ?1 AND d.account_id = ?2 AND d.status = 'active'
                  AND ((?3 IS NULL AND d.token_hash = ?4) OR EXISTS (
                      SELECT 1 FROM api_keys k
                      WHERE k.id = ?3 AND k.device_id = d.id
                        AND k.account_id = d.account_id
                        AND k.token_hash = ?4 AND k.revoked_at IS NULL
                  ))
            )
            "#,
        )
        .bind(self.device_id)
        .bind(self.account_id)
        .bind(key_id)
        .bind(self.credential_hash.as_slice())
        .fetch_one(connection)
        .await?;
        if !valid {
            return Err(AppError::unauthorized());
        }
        Ok(())
    }

    pub(crate) async fn logout_device(&self, pool: &SqlitePool) -> Result<(), AppError> {
        if !matches!(self.credential, Credential::Device) {
            return Err(AppError::unauthorized());
        }
        sqlx::query(
            "UPDATE devices SET token_hash=NULL WHERE id=? AND account_id=? AND token_hash=?",
        )
        .bind(self.device_id)
        .bind(self.account_id)
        .bind(self.credential_hash.as_slice())
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn record_use(&self, pool: &SqlitePool) -> Result<(), sqlx::Error> {
        let (statement, id) = match self.credential {
            Credential::Device => (
                "UPDATE devices SET last_seen_at = datetime('now') \
                 WHERE id = ? AND token_hash = ? AND status = 'active' \
                   AND (last_seen_at IS NULL OR last_seen_at <= datetime('now', '-300 seconds'))",
                self.device_id,
            ),
            Credential::ApiKey(id) => (
                "UPDATE api_keys SET last_used_at = datetime('now') \
                 WHERE id = ? AND token_hash = ? AND revoked_at IS NULL \
                   AND (last_used_at IS NULL OR last_used_at <= datetime('now', '-300 seconds'))",
                id,
            ),
        };
        sqlx::query(statement)
            .bind(id)
            .bind(self.credential_hash.as_slice())
            .execute(pool)
            .await?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_device(account_id: Uuid, device_id: Uuid) -> Self {
        Self {
            account_id,
            device_id,
            credential: Credential::Device,
            credential_hash: [0; 32],
        }
    }

    #[cfg(test)]
    pub(crate) fn test_credential(
        account_id: Uuid,
        device_id: Uuid,
        credential: Credential,
        token: &str,
    ) -> Self {
        Self {
            account_id,
            device_id,
            credential,
            credential_hash: Sha256::digest(token.as_bytes()).into(),
        }
    }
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
    let auth = AuthContext {
        account_id,
        device_id,
        credential: if is_api_key {
            Credential::ApiKey(actor_id)
        } else {
            Credential::Device
        },
        credential_hash: token_hash,
    };
    request.extensions_mut().insert(auth.clone());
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
    if request_succeeded
        && usage_is_due
        && let Err(error) = auth.record_use(&state.pool).await
    {
        tracing::warn!(event = "ana-server.instance.authentication_usage_write_failed", instance_id = %device_id, instance_type = "device", ?error, "failed to record successful API authentication use");
    }
    Ok(response)
}
