use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use sqlx::Row;

use crate::{error::AppError, routes::AppState};

pub async fn prometheus(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let expected = state
        .config
        .metrics_token
        .as_deref()
        .ok_or_else(|| AppError::not_found("metrics endpoint is disabled"))?;
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if supplied != Some(expected) {
        return Err(AppError::unauthorized());
    }
    let row = sqlx::query(
        r#"
        SELECT
          (SELECT COUNT(*) FROM accounts) AS accounts,
          (SELECT COUNT(*) FROM devices) AS devices,
          (SELECT COUNT(*) FROM assets WHERE deleted_at IS NULL) AS assets,
          (SELECT COUNT(*) FROM assets WHERE deleted_at IS NOT NULL) AS trashed_assets,
          (SELECT COUNT(*) FROM uploads WHERE commit_state IN ('receiving', 'commit_started', 'finalizing')) AS active_uploads,
          (SELECT COALESCE(SUM(stored_size), 0) FROM blobs) AS stored_bytes,
          (SELECT COUNT(*) FROM api_keys WHERE revoked_at IS NULL) AS api_keys
        "#,
    )
    .fetch_one(&state.pool)
    .await?;
    let body = format!(
        concat!(
            "# HELP ana_server_accounts Backup accounts.\n",
            "# TYPE ana_server_accounts gauge\nana_server_accounts {}\n",
            "# TYPE ana_server_devices gauge\nana_server_devices {}\n",
            "# TYPE ana_server_assets gauge\nana_server_assets {}\n",
            "# TYPE ana_server_trashed_assets gauge\nana_server_trashed_assets {}\n",
            "# TYPE ana_server_active_uploads gauge\nana_server_active_uploads {}\n",
            "# TYPE ana_server_stored_bytes gauge\nana_server_stored_bytes {}\n",
            "# TYPE ana_server_api_keys gauge\nana_server_api_keys {}\n"
        ),
        row.get::<i64, _>("accounts"),
        row.get::<i64, _>("devices"),
        row.get::<i64, _>("assets"),
        row.get::<i64, _>("trashed_assets"),
        row.get::<i64, _>("active_uploads"),
        row.get::<i64, _>("stored_bytes"),
        row.get::<i64, _>("api_keys"),
    );
    let mut response = (StatusCode::OK, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    Ok(response)
}
