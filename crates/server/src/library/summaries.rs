//! Project account-scoped assets, resources, and tags onto API summaries.

use std::collections::HashMap;

use ana_protocol::{API_BASE_PATH, AssetSummary, MediaKind, ResourceSummary, StorageEncoding};
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection};
use uuid::Uuid;

use crate::error::AppError;

pub(super) async fn load_asset_summary(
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
pub(super) async fn load_asset_summaries(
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

fn parse_media_kind(value: String) -> MediaKind {
    match value.as_str() {
        "photo" => MediaKind::Photo,
        "video" => MediaKind::Video,
        _ => MediaKind::Other,
    }
}
