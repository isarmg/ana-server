use crate::platform::server_http::{ContractJson, ContractPath, ContractQuery};
use ana_protocol::{
    API_BASE_PATH, AlbumRecord, AssetSummary, CreateTagRequest, DuplicateGroup, EmptyRequest,
    MediaKind, ResourceSummary, SetTagAssetsRequest, StorageEncoding, SyncAlbumRequest, SyncEvent,
    SyncPage, TagRecord, TimelinePage, UpdateAssetRequest,
};
use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection, SqliteExecutor};
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use uuid::Uuid;

use crate::{audit, auth::AuthContext, error::AppError, routes::AppState};

const MAX_TAGS_PER_ASSET: i64 = 16;
const MAX_EXPANDED_SYNC_EVENTS: u32 = 64;
// Reserve room below the mobile bridge's 16 MiB input limit for event records,
// map keys and the bridge command wrapper.
const MAX_EXPANDED_SYNC_ASSET_BYTES: usize = 14 * 1024 * 1024;
type SyncAssets = BTreeMap<String, Option<AssetSummary>>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimelineQuery {
    cursor: Option<String>,
    limit: Option<u32>,
    #[serde(default)]
    trashed: bool,
    favorite: Option<bool>,
    archived: Option<bool>,
    album_id: Option<Uuid>,
    tag_id: Option<Uuid>,
    media_kind: Option<MediaKind>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    device_id: Option<Uuid>,
    capture_month: Option<u8>,
    capture_before_ms: Option<i64>,
    has_location: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimelineCursor {
    created_at_ms: i64,
    asset_id: Uuid,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncQuery {
    #[serde(default)]
    after: i64,
    limit: Option<u32>,
    #[serde(default)]
    include_assets: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateQuery {
    limit: Option<u32>,
}

/// Result of draining blob rows that no resource references. The blob row is
/// the durable deletion intent: it is removed in the same SQLite transaction
/// that unlinks the object, so a filesystem failure never creates an
/// untracked object outside the database.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OrphanBlobReconcileReport {
    pub removed: u64,
    pub errors: u64,
}

pub async fn timeline(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractQuery(query): ContractQuery<TimelineQuery>,
) -> Result<Json<TimelinePage>, AppError> {
    if query
        .from_ms
        .zip(query.to_ms)
        .is_some_and(|(start, end)| start >= end)
    {
        return Err(AppError::bad_request("from_ms must be before to_ms"));
    }
    if query
        .capture_month
        .is_some_and(|month| !(1..=12).contains(&month))
    {
        return Err(AppError::bad_request(
            "capture_month must be between 1 and 12",
        ));
    }
    let kind = query.media_kind.map(MediaKind::as_str);
    let limit = query.limit.unwrap_or(100).clamp(1, 250) as i64;
    let cursor = query.cursor.as_deref().map(decode_cursor).transpose()?;
    let before_ms = cursor.as_ref().map(|value| value.created_at_ms);
    let before_id = cursor.as_ref().map(|value| value.asset_id);
    let mut transaction = state.pool.begin().await?;
    let rows = sqlx::query(
        r#"
        SELECT id, source_created_at_ms
        FROM assets
        WHERE account_id = ?1
          AND ((?2 AND deleted_at IS NOT NULL) OR (NOT ?2 AND deleted_at IS NULL))
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = assets.id)
          AND (?3 IS NULL OR source_created_at_ms < ?3 OR (source_created_at_ms = ?3 AND id < ?4))
          AND (?5 IS NULL OR favorite = ?5)
          AND (?6 IS NULL OR archived = ?6)
          AND (?7 IS NULL OR EXISTS (
              SELECT 1 FROM album_assets aa WHERE aa.album_id = ?7 AND aa.asset_id = assets.id
          ))
          AND (?8 IS NULL OR EXISTS (
              SELECT 1 FROM tag_assets ta WHERE ta.tag_id = ?8 AND ta.asset_id = assets.id
          ))
          AND (?9 IS NULL OR media_kind = ?9)
          AND (?10 IS NULL OR source_created_at_ms >= ?10)
          AND (?11 IS NULL OR source_created_at_ms < ?11)
          AND (?12 IS NULL OR device_id = ?12)
          AND (?13 IS NULL OR (
              source_created_at_ms >= unixepoch('1800-01-01') * 1000
              AND CAST(strftime('%m', source_created_at_ms / 1000.0, 'unixepoch') AS INTEGER) = ?13
          ))
          AND (?14 IS NULL OR source_created_at_ms < ?14)
          AND (?15 IS NULL OR ?15 = EXISTS (
              SELECT 1 FROM resources r
              WHERE r.asset_id = assets.id AND r.role != 'thumbnail'
                AND CASE WHEN json_valid(r.metadata) THEN
                    json_type(r.metadata, '$.capture_latitude') IN ('real', 'integer')
                    AND json_type(r.metadata, '$.capture_longitude') IN ('real', 'integer')
                    AND json_extract(r.metadata, '$.capture_latitude') BETWEEN -90 AND 90
                    AND json_extract(r.metadata, '$.capture_longitude') BETWEEN -180 AND 180
                ELSE 0 END
          ))
        ORDER BY source_created_at_ms DESC, id DESC
        LIMIT ?16
        "#,
    )
    .bind(auth.account_id)
    .bind(query.trashed)
    .bind(before_ms)
    .bind(before_id)
    .bind(query.favorite)
    .bind(query.archived)
    .bind(query.album_id)
    .bind(query.tag_id)
    .bind(kind)
    .bind(query.from_ms)
    .bind(query.to_ms)
    .bind(query.device_id)
    .bind(query.capture_month)
    .bind(query.capture_before_ms)
    .bind(query.has_location)
    .bind(limit + 1)
    .fetch_all(&mut *transaction)
    .await?;
    let has_more = rows.len() as i64 > limit;
    let selected = rows.into_iter().take(limit as usize).collect::<Vec<_>>();
    let ids = selected
        .iter()
        .map(|row| row.get("id"))
        .collect::<Vec<Uuid>>();
    let items = load_asset_summaries(&mut transaction, auth.account_id, &ids).await?;
    transaction.commit().await?;
    let next_cursor = if has_more {
        selected.last().map(|row| {
            encode_cursor(&TimelineCursor {
                created_at_ms: row.get("source_created_at_ms"),
                asset_id: row.get("id"),
            })
        })
    } else {
        None
    };
    Ok(Json(TimelinePage { items, next_cursor }))
}

pub async fn sync_changes(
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

pub async fn update_asset(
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

pub async fn get_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
) -> Result<Json<AssetSummary>, AppError> {
    let mut transaction = state.pool.begin().await?;
    let asset = load_asset_summary(&mut transaction, auth.account_id, asset_id).await?;
    transaction.commit().await?;
    Ok(Json(asset))
}

pub async fn trash_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(asset_id): ContractPath<Uuid>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    set_trashed(&state, &auth, asset_id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn restore_asset(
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

pub async fn delete_asset_permanently(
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
async fn reclaim_blob_candidates(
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

pub async fn list_albums(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<AlbumRecord>>, AppError> {
    Ok(Json(load_albums(&state.pool, auth.account_id, None).await?))
}

async fn load_albums<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: Uuid,
    album_id: Option<Uuid>,
) -> Result<Vec<AlbumRecord>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT a.id, a.source_album_id, a.name,
               COUNT(visible.id) AS asset_count,
               (CAST(strftime('%s', a.updated_at) AS INTEGER) * 1000) AS updated_at_ms
        FROM albums a LEFT JOIN album_assets aa ON aa.album_id = a.id
        LEFT JOIN assets visible ON visible.id = aa.asset_id
          AND visible.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = visible.id)
        WHERE a.account_id = ?1 AND (?2 IS NULL OR a.id = ?2)
        GROUP BY a.id ORDER BY a.updated_at DESC, a.id
        "#,
    )
    .bind(account_id)
    .bind(album_id)
    .fetch_all(executor)
    .await?;
    Ok(rows.into_iter().map(album_from_row).collect())
}

pub async fn sync_album(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractJson(request): ContractJson<SyncAlbumRequest>,
) -> Result<Json<AlbumRecord>, AppError> {
    validate_name(&request.source_album_id, &request.name)?;
    if request.source_asset_ids.len() > 10_000 {
        return Err(AppError::bad_request(
            "album contains too many assets in one request",
        ));
    }
    let mut transaction = state.pool.begin().await?;
    let album_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO albums(
            id, account_id, device_id, source_album_id, name, created_at, updated_at
        )
        VALUES (?, ?, ?, ?, ?, datetime('now'), datetime('now'))
        ON CONFLICT(account_id, device_id, source_album_id) DO UPDATE SET
            name = excluded.name,
            updated_at = datetime('now')
        RETURNING id
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(auth.account_id)
    .bind(auth.device_id)
    .bind(&request.source_album_id)
    .bind(&request.name)
    .fetch_one(&mut *transaction)
    .await?;
    if request.replace_members {
        sqlx::query("DELETE FROM album_assets WHERE album_id = ?")
            .bind(album_id)
            .execute(&mut *transaction)
            .await?;
    }
    if !request.source_asset_ids.is_empty() {
        sqlx::query(
            r#"
            INSERT INTO album_assets(album_id, asset_id, added_at)
            SELECT ?, a.id, datetime('now')
            FROM json_each(?) AS member
            CROSS JOIN assets a
            WHERE a.account_id = ? AND a.device_id = ? AND a.source_asset_id = member.value
            ON CONFLICT(album_id, asset_id) DO NOTHING
            "#,
        )
        .bind(album_id)
        .bind(serde_json::to_string(&request.source_asset_ids)?)
        .bind(auth.account_id)
        .bind(auth.device_id)
        .execute(&mut *transaction)
        .await?;
    }
    audit::record_change(
        &mut transaction,
        auth.account_id,
        "album",
        album_id,
        "upsert",
    )
    .await?;
    audit::record_in_transaction(
        &mut transaction,
        &auth,
        "album.sync",
        Some("album"),
        Some(album_id),
    )
    .await?;
    let album = load_albums(&mut *transaction, auth.account_id, Some(album_id))
        .await?
        .pop()
        .ok_or_else(|| AppError::not_found("album not found"))?;
    transaction.commit().await?;
    Ok(Json(album))
}

pub async fn list_tags(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<TagRecord>>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT t.id, t.name, COUNT(visible.id) AS asset_count,
               (CAST(strftime('%s', t.updated_at) AS INTEGER) * 1000) AS updated_at_ms
        FROM tags t LEFT JOIN tag_assets ta ON ta.tag_id = t.id
        LEFT JOIN assets visible ON visible.id = ta.asset_id
          AND visible.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = visible.id)
        WHERE t.account_id = ? GROUP BY t.id ORDER BY t.updated_at DESC
        "#,
    )
    .bind(auth.account_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows.into_iter().map(tag_from_row).collect()))
}

pub async fn create_tag(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractJson(request): ContractJson<CreateTagRequest>,
) -> Result<(StatusCode, Json<TagRecord>), AppError> {
    validate_name("tag", &request.name)?;
    let mut transaction = state.pool.begin().await?;
    let created = sqlx::query(
        r#"
        INSERT INTO tags(id, account_id, name, created_at, updated_at)
        VALUES (?, ?, ?, datetime('now'), datetime('now'))
        ON CONFLICT(account_id, name) DO NOTHING
        RETURNING id, name, 0 AS asset_count,
                  (CAST(strftime('%s', updated_at) AS INTEGER) * 1000) AS updated_at_ms
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(auth.account_id)
    .bind(&request.name)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(row) = created else {
        // A concurrent creator or a repeated add reuses the same account tag.
        // Do not emit a second create event or pretend the name was invalid.
        let row = sqlx::query(
            "SELECT t.id,t.name,COUNT(a.id) AS asset_count, \
             CAST(strftime('%s',t.updated_at) AS INTEGER)*1000 AS updated_at_ms \
             FROM tags t LEFT JOIN tag_assets ta ON ta.tag_id=t.id \
             LEFT JOIN assets a ON a.id=ta.asset_id AND a.deleted_at IS NULL \
             AND EXISTS(SELECT 1 FROM resources r WHERE r.asset_id=a.id) \
             WHERE t.account_id=? AND t.name=? GROUP BY t.id",
        )
        .bind(auth.account_id)
        .bind(&request.name)
        .fetch_one(&mut *transaction)
        .await?;
        let tag = tag_from_row(row);
        transaction.commit().await?;
        return Ok((StatusCode::OK, Json(tag)));
    };
    let tag = tag_from_row(row);
    audit::record_change(
        &mut transaction,
        auth.account_id,
        "tag",
        tag.tag_id,
        "upsert",
    )
    .await?;
    audit::record_in_transaction(
        &mut transaction,
        &auth,
        "tag.create",
        Some("tag"),
        Some(tag.tag_id),
    )
    .await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(tag)))
}

pub async fn set_tag_assets(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(tag_id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<SetTagAssetsRequest>,
) -> Result<StatusCode, AppError> {
    if request.asset_ids.len() > 10_000 {
        return Err(AppError::bad_request("too many tag assets in one request"));
    }
    // Serialize the capacity check with every tag association write.
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tags WHERE id = ? AND account_id = ?)")
            .bind(tag_id)
            .bind(auth.account_id)
            .fetch_one(&mut *transaction)
            .await?;
    if !exists {
        return Err(AppError::not_found("tag not found"));
    }
    let mut affected: std::collections::HashSet<Uuid> =
        sqlx::query_scalar("SELECT asset_id FROM tag_assets WHERE tag_id = ?")
            .bind(tag_id)
            .fetch_all(&mut *transaction)
            .await?
            .into_iter()
            .collect();
    sqlx::query("DELETE FROM tag_assets WHERE tag_id = ?")
        .bind(tag_id)
        .execute(&mut *transaction)
        .await?;
    for asset_id in &request.asset_ids {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM assets WHERE account_id = ? AND id = ?)",
        )
        .bind(auth.account_id)
        .bind(asset_id)
        .fetch_one(&mut *transaction)
        .await?;
        if exists {
            // Existing members may predate the limit. Retaining one does not
            // add a tag; repeated IDs in this request do not add one either.
            if !affected.contains(asset_id) {
                ensure_tag_capacity(&mut transaction, tag_id, *asset_id).await?;
            }
            affected.insert(*asset_id);
            sqlx::query(
                "INSERT INTO tag_assets(tag_id, asset_id, added_at) \
                 VALUES(?, ?, datetime('now')) \
                 ON CONFLICT(tag_id, asset_id) DO NOTHING",
            )
            .bind(tag_id)
            .bind(asset_id)
            .execute(&mut *transaction)
            .await?;
        }
    }
    for asset_id in affected {
        audit::record_change(
            &mut transaction,
            auth.account_id,
            "asset",
            asset_id,
            "upsert",
        )
        .await?;
    }
    audit::record_change(&mut transaction, auth.account_id, "tag", tag_id, "upsert").await?;
    audit::record_in_transaction(
        &mut transaction,
        &auth,
        "tag.assets.set",
        Some("tag"),
        Some(tag_id),
    )
    .await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_tag_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath((tag_id, asset_id)): ContractPath<(Uuid, Uuid)>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    change_tag_asset(&state, &auth, tag_id, asset_id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_tag_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath((tag_id, asset_id)): ContractPath<(Uuid, Uuid)>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    change_tag_asset(&state, &auth, tag_id, asset_id, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn change_tag_asset(
    state: &AppState,
    auth: &AuthContext,
    tag_id: Uuid,
    asset_id: Uuid,
    add: bool,
) -> Result<(), AppError> {
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let valid: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM tags t, assets a
            WHERE t.id = ?1 AND t.account_id = ?2
              AND a.id = ?3 AND a.account_id = ?2
        )
        "#,
    )
    .bind(tag_id)
    .bind(auth.account_id)
    .bind(asset_id)
    .fetch_one(&mut *transaction)
    .await?;
    if !valid {
        return Err(AppError::not_found("tag or asset not found"));
    }
    if add {
        ensure_tag_capacity(&mut transaction, tag_id, asset_id).await?;
        sqlx::query(
            "INSERT INTO tag_assets(tag_id, asset_id, added_at) \
             VALUES (?, ?, datetime('now')) ON CONFLICT DO NOTHING",
        )
        .bind(tag_id)
        .bind(asset_id)
        .execute(&mut *transaction)
        .await?;
    } else {
        sqlx::query("DELETE FROM tag_assets WHERE tag_id = ? AND asset_id = ?")
            .bind(tag_id)
            .bind(asset_id)
            .execute(&mut *transaction)
            .await?;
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
        if add {
            "tag.asset.add"
        } else {
            "tag.asset.remove"
        },
        Some("asset"),
        Some(asset_id),
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

async fn ensure_tag_capacity(
    connection: &mut SqliteConnection,
    tag_id: Uuid,
    asset_id: Uuid,
) -> Result<(), AppError> {
    let exceeds_limit: bool = sqlx::query_scalar(
        r#"
        SELECT NOT EXISTS(SELECT 1 FROM tag_assets WHERE tag_id = ?1 AND asset_id = ?2)
           AND (SELECT COUNT(*) FROM tag_assets WHERE asset_id = ?2) >= ?3
        "#,
    )
    .bind(tag_id)
    .bind(asset_id)
    .bind(MAX_TAGS_PER_ASSET)
    .fetch_one(connection)
    .await?;
    if exceeds_limit {
        return Err(AppError::bad_request(format!(
            "asset cannot have more than {MAX_TAGS_PER_ASSET} tags"
        )));
    }
    Ok(())
}

pub async fn duplicate_groups(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractQuery(query): ContractQuery<DuplicateQuery>,
) -> Result<Json<Vec<DuplicateGroup>>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200) as i64;
    // Keep grouping, membership, and summaries on the same read snapshot.
    let mut transaction = state.pool.begin().await?;
    let blobs: Vec<(Uuid, String, i64)> = sqlx::query_as(
        r#"
        SELECT b.id, b.content_blake3, b.plaintext_size
        FROM blobs b
        JOIN resources r ON r.blob_id = b.id
        JOIN assets a ON a.id = r.asset_id
        WHERE b.account_id = ?1 AND a.account_id = ?1 AND a.deleted_at IS NULL AND r.role = 'primary'
        GROUP BY b.id, b.content_blake3, b.plaintext_size
        HAVING COUNT(DISTINCT a.id) > 1
        ORDER BY COUNT(DISTINCT a.id) DESC, b.created_at, b.id
        LIMIT ?2
        "#,
    )
    .bind(auth.account_id)
    .bind(limit)
    .fetch_all(&mut *transaction)
    .await?;
    if blobs.is_empty() {
        transaction.commit().await?;
        return Ok(Json(Vec::new()));
    }

    let mut members = QueryBuilder::<Sqlite>::new(
        "SELECT DISTINCT r.blob_id, a.id FROM resources r JOIN assets a ON a.id = r.asset_id \
         WHERE a.deleted_at IS NULL AND r.role = 'primary' AND a.account_id = ",
    );
    members
        .push_bind(auth.account_id)
        .push(" AND r.blob_id IN (");
    let mut blob_ids = members.separated(",");
    for (id, _, _) in &blobs {
        blob_ids.push_bind(*id);
    }
    blob_ids.push_unseparated(") ORDER BY r.blob_id, a.created_at, a.id");
    let members: Vec<(Uuid, Uuid)> = members
        .build_query_as()
        .fetch_all(&mut *transaction)
        .await?;
    let mut members_by_blob = HashMap::<Uuid, Vec<Uuid>>::new();
    let mut unique_assets = HashSet::new();
    for (blob_id, asset_id) in members {
        members_by_blob.entry(blob_id).or_default().push(asset_id);
        unique_assets.insert(asset_id);
    }
    let unique_assets: Vec<_> = unique_assets.into_iter().collect();
    let mut summaries = HashMap::with_capacity(unique_assets.len());
    for batch in unique_assets.chunks(250) {
        for asset in load_asset_summaries(&mut transaction, auth.account_id, batch).await? {
            summaries.insert(asset.asset_id, asset);
        }
    }
    transaction.commit().await?;
    let groups = blobs
        .into_iter()
        .map(|(blob_id, content_blake3, content_size)| DuplicateGroup {
            content_blake3,
            content_size: content_size as u64,
            assets: members_by_blob
                .remove(&blob_id)
                .into_iter()
                .flatten()
                .filter_map(|id| summaries.get(&id).cloned())
                .collect(),
        })
        .collect();
    Ok(Json(groups))
}

async fn load_asset_summary(
    connection: &mut SqliteConnection,
    account_id: Uuid,
    asset_id: Uuid,
) -> Result<AssetSummary, AppError> {
    load_asset_summaries(connection, account_id, &[asset_id])
        .await?
        .pop()
        .ok_or_else(|| AppError::not_found("asset not found"))
}

/// A page always needs three bulk reads, regardless of asset count; callers hold a read snapshot.
async fn load_asset_summaries(
    connection: &mut SqliteConnection,
    account: Uuid,
    ids: &[Uuid],
) -> Result<Vec<AssetSummary>, AppError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    fn selected(sql: &'static str, account: Uuid, ids: &[Uuid]) -> QueryBuilder<Sqlite> {
        let mut q = QueryBuilder::new(sql);
        q.push_bind(account).push(" AND a.id IN (");
        let mut values = q.separated(",");
        for id in ids {
            values.push_bind(*id);
        }
        values.push_unseparated(")");
        q
    }
    let mut asset_query = selected("SELECT a.id,a.source_asset_id,a.media_kind,a.source_created_at_ms,a.favorite,a.archived,
        CASE WHEN a.deleted_at IS NULL THEN NULL ELSE CAST(strftime('%s',a.deleted_at) AS INTEGER)*1000 END AS trashed_at_ms
        FROM assets a WHERE a.account_id=", account, ids);
    let rows = asset_query.build().fetch_all(&mut *connection).await?;
    let mut resource_query = selected("SELECT r.asset_id,r.id,r.role,r.filename,r.mime_type,r.metadata,b.plaintext_size,b.content_blake3
        FROM resources r JOIN blobs b ON b.id=r.blob_id JOIN assets a ON a.id=r.asset_id WHERE a.account_id=", account, ids);
    resource_query.push(" ORDER BY r.created_at,r.id");
    let resources = resource_query.build().fetch_all(&mut *connection).await?;
    let mut resource_map: HashMap<Uuid, Vec<ResourceSummary>> = HashMap::new();
    for r in resources {
        let id: Uuid = r.get("id");
        resource_map
            .entry(r.get("asset_id"))
            .or_default()
            .push(ResourceSummary {
                resource_id: id,
                role: r.get("role"),
                filename: r.get("filename"),
                mime_type: r.get("mime_type"),
                content_size: r.get::<i64, _>("plaintext_size") as u64,
                content_blake3: Some(r.get("content_blake3")),
                storage_encoding: StorageEncoding::PlainV1,
                metadata: r.get("metadata"),
                manifest_path: format!("{API_BASE_PATH}/resources/{id}"),
                content_path: format!("{API_BASE_PATH}/resources/{id}/content"),
            });
    }
    let mut tag_query = selected(
        "SELECT ta.asset_id,t.name FROM tags t JOIN tag_assets ta ON ta.tag_id=t.id
        JOIN assets a ON a.id=ta.asset_id WHERE a.account_id=",
        account,
        ids,
    );
    tag_query.push(" ORDER BY lower(t.name),t.id");
    let tags = tag_query.build().fetch_all(&mut *connection).await?;
    let mut tag_map: HashMap<Uuid, Vec<String>> = HashMap::new();
    for r in tags {
        tag_map
            .entry(r.get("asset_id"))
            .or_default()
            .push(r.get("name"));
    }
    let mut assets: HashMap<Uuid, AssetSummary> = rows
        .into_iter()
        .filter_map(|r| {
            let id: Uuid = r.get("id");
            let resources = resource_map.remove(&id)?;
            Some((
                id,
                AssetSummary {
                    asset_id: id,
                    source_asset_id: r.get("source_asset_id"),
                    media_kind: parse_media_kind(r.get("media_kind")),
                    source_created_at_ms: r.get("source_created_at_ms"),
                    favorite: r.get("favorite"),
                    archived: r.get("archived"),
                    trashed_at_ms: r.get("trashed_at_ms"),
                    resources,
                    tag_names: tag_map.remove(&id).unwrap_or_default(),
                },
            ))
        })
        .collect();
    Ok(ids.iter().filter_map(|id| assets.remove(id)).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotQuery {
    cursor: Option<Uuid>,
    limit: Option<u32>,
}

/// Capture this watermark BEFORE walking snapshot pages. Replaying all later events repairs
/// inserts/deletes concurrent with the walk; UUID ordering is independent of edited dates.
pub async fn sync_head(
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

pub async fn snapshot(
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

pub async fn devices(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<serde_json::Value>, AppError> {
    let rows =
        sqlx::query("SELECT id,name,platform FROM devices WHERE account_id=? ORDER BY name,id")
            .bind(auth.account_id)
            .fetch_all(&state.pool)
            .await?;
    Ok(Json(serde_json::Value::Array(rows.into_iter().map(|r| serde_json::json!({"device_id":r.get::<Uuid,_>("id"),"name":r.get::<String,_>("name"),"platform":r.get::<String,_>("platform")})).collect())))
}

fn parse_media_kind(value: String) -> MediaKind {
    match value.as_str() {
        "photo" => MediaKind::Photo,
        "video" => MediaKind::Video,
        _ => MediaKind::Other,
    }
}

fn album_from_row(row: sqlx::sqlite::SqliteRow) -> AlbumRecord {
    AlbumRecord {
        album_id: row.get("id"),
        source_album_id: row.get("source_album_id"),
        name: row.get("name"),
        asset_count: row.get::<i64, _>("asset_count") as u64,
        updated_at_ms: row.get("updated_at_ms"),
    }
}

fn tag_from_row(row: sqlx::sqlite::SqliteRow) -> TagRecord {
    TagRecord {
        tag_id: row.get("id"),
        name: row.get("name"),
        asset_count: row.get::<i64, _>("asset_count") as u64,
        updated_at_ms: row.get("updated_at_ms"),
    }
}

fn validate_name(source_id: &str, name: &str) -> Result<(), AppError> {
    if source_id.trim().is_empty()
        || source_id.len() > 1024
        || name.trim().is_empty()
        || name.len() > 512
    {
        return Err(AppError::bad_request("invalid name"));
    }
    Ok(())
}

fn encode_cursor(cursor: &TimelineCursor) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(cursor).expect("timeline cursor is serializable"))
}

fn decode_cursor(value: &str) -> Result<TimelineCursor, AppError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| AppError::bad_request("invalid timeline cursor"))?;
    serde_json::from_slice(&bytes).map_err(|_| AppError::bad_request("invalid timeline cursor"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_cursor_round_trips() {
        let value = TimelineCursor {
            created_at_ms: 1_725_000_000_000,
            asset_id: Uuid::new_v4(),
        };
        assert_eq!(
            decode_cursor(&encode_cursor(&value)).unwrap().asset_id,
            value.asset_id
        );
    }

    #[test]
    fn timeline_cursor_rejects_invalid_input() {
        assert!(decode_cursor("not-a-cursor").is_err());
    }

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
