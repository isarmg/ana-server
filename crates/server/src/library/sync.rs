use std::collections::{BTreeMap, HashMap, btree_map::Entry};

use ana_protocol::{AssetSummary, SyncEvent, SyncPage, TimelinePage};
use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
};
use serde::Deserialize;
use sqlx::Row;
use uuid::Uuid;

use crate::{
    auth::AuthContext, error::AppError, platform::server_http::ContractQuery, routes::AppState,
};

use super::summaries::load_asset_summaries;

const MAX_EXPANDED_SYNC_EVENTS: u32 = 64;
// Reserve room below the mobile bridge's 16 MiB input limit for event records,
// map keys and the bridge command wrapper.
const MAX_EXPANDED_SYNC_ASSET_BYTES: usize = 14 * 1024 * 1024;
type SyncAssets = BTreeMap<String, Option<AssetSummary>>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncQuery {
    #[serde(default)]
    after: i64,
    limit: Option<u32>,
    #[serde(default)]
    include_assets: bool,
}

pub(super) async fn sync_changes(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractQuery(query): ContractQuery<SyncQuery>,
) -> Result<Json<SyncPage>, AppError> {
    if query.after < 0 {
        return Err(AppError::bad_request("sync cursor cannot be negative"));
    }
    let maximum = if query.include_assets {
        MAX_EXPANDED_SYNC_EVENTS
    } else {
        1000
    };
    let limit = query.limit.unwrap_or(250).clamp(1, maximum) as usize;
    let mut transaction = state.pool.begin().await?;
    let rows = sqlx::query(
        r#"
        SELECT sequence, entity_kind, entity_id, operation,
               (CAST(strftime('%s', changed_at) AS INTEGER) * 1000) AS changed_at_ms
        FROM account_changes
        WHERE account_id = ? AND sequence > ?
        ORDER BY sequence
        LIMIT ?
        "#,
    )
    .bind(auth.account_id)
    .bind(query.after)
    .bind(limit as i64 + 1)
    .fetch_all(&mut *transaction)
    .await?;
    let mut has_more = rows.len() > limit;
    let mut events = rows
        .into_iter()
        .take(limit)
        .map(|row| SyncEvent {
            sequence: row.get("sequence"),
            entity_kind: row.get("entity_kind"),
            entity_id: row.get("entity_id"),
            operation: row.get("operation"),
            changed_at_ms: row.get("changed_at_ms"),
        })
        .collect::<Vec<_>>();
    let assets = if query.include_assets {
        let mut ids = events
            .iter()
            .filter(|event| event.entity_kind == "asset")
            .map(|event| event.entity_id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        let summaries = load_asset_summaries(&mut transaction, auth.account_id, &ids).await?;
        let (assets, returned) =
            fit_sync_assets(&events, summaries, MAX_EXPANDED_SYNC_ASSET_BYTES)?;
        has_more |= returned < events.len();
        events.truncate(returned);
        Some(assets)
    } else {
        None
    };
    transaction.commit().await?;
    let next_sequence = events
        .last()
        .map(|event| event.sequence)
        .unwrap_or(query.after);
    Ok(Json(SyncPage {
        events,
        next_sequence,
        has_more,
        assets,
    }))
}

fn fit_sync_assets(
    events: &[SyncEvent],
    summaries: Vec<AssetSummary>,
    byte_limit: usize,
) -> Result<(SyncAssets, usize), AppError> {
    let mut summaries = summaries
        .into_iter()
        .map(|summary| (summary.asset_id, summary))
        .collect::<HashMap<_, _>>();
    let mut assets = BTreeMap::new();
    let mut remaining = byte_limit;
    for (index, event) in events.iter().enumerate() {
        if event.entity_kind != "asset" {
            continue;
        }
        if let Entry::Vacant(entry) = assets.entry(event.entity_id.to_string()) {
            let summary = summaries.remove(&event.entity_id);
            let bytes = serde_json::to_vec(&summary)?.len();
            if bytes > remaining {
                if index == 0 {
                    return Err(AppError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "asset summary exceeds the expanded sync page limit",
                    ));
                }
                return Ok((assets, index));
            }
            remaining -= bytes;
            entry.insert(summary);
        }
    }
    Ok((assets, events.len()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SnapshotQuery {
    cursor: Option<Uuid>,
    limit: Option<u32>,
}

/// Capture this watermark BEFORE walking snapshot pages. Replaying all later events repairs
/// inserts/deletes concurrent with the walk; UUID ordering is independent of edited dates.
pub(super) async fn sync_head(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<serde_json::Value>, AppError> {
    let sequence: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sequence),0) FROM account_changes WHERE account_id=?",
    )
    .bind(auth.account_id)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(
        serde_json::json!({"sequence":sequence,"snapshot_protocol":"watermark-before-uuid-walk-v1"}),
    ))
}

pub(super) async fn snapshot(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractQuery(query): ContractQuery<SnapshotQuery>,
) -> Result<Json<TimelinePage>, AppError> {
    let limit = query.limit.unwrap_or(100).clamp(1, 250) as usize;
    let mut tx = state.pool.begin().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM assets WHERE account_id=? AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = assets.id) AND (? IS NULL OR id>?) ORDER BY id LIMIT ?",
    )
    .bind(auth.account_id)
    .bind(query.cursor)
    .bind(query.cursor)
    .bind((limit + 1) as i64)
    .fetch_all(&mut *tx)
    .await?;
    let next_cursor = (ids.len() > limit).then(|| ids[limit - 1].to_string());
    let items =
        load_asset_summaries(&mut tx, auth.account_id, &ids[..ids.len().min(limit)]).await?;
    tx.commit().await?;
    Ok(Json(TimelinePage { items, next_cursor }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_sync_byte_budget_stops_before_the_first_unrepresented_event() {
        let event = |sequence, entity_kind: &str, id| SyncEvent {
            sequence,
            entity_kind: entity_kind.into(),
            entity_id: Uuid::from_u128(id),
            operation: "delete".into(),
            changed_at_ms: 0,
        };
        let events = [
            event(1, "asset", 1),
            event(2, "tag", 2),
            event(3, "asset", 1),
            event(4, "asset", 2),
        ];
        // Each missing summary contributes four bytes (null), once per ID.
        let (assets, returned) = fit_sync_assets(&events, Vec::new(), 4).unwrap();
        assert_eq!(returned, 3);
        assert_eq!(assets.len(), 1);
        assert!(assets[&events[0].entity_id.to_string()].is_none());
        assert_eq!(
            fit_sync_assets(&events[3..], Vec::new(), 3)
                .unwrap_err()
                .status,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
}
