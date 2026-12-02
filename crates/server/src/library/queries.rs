use std::collections::{HashMap, HashSet};

use ana_protocol::{DuplicateGroup, MediaKind, TimelinePage};
use axum::{
    Json,
    extract::{Extension, State},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite};
use uuid::Uuid;

use crate::{
    auth::AuthContext, error::AppError, platform::server_http::ContractQuery, routes::AppState,
};

use super::summaries::load_asset_summaries;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TimelineQuery {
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

#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
struct TimelineCursor {
    created_at_ms: i64,
    asset_id: Uuid,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DuplicateQuery {
    limit: Option<u32>,
}

fn timeline_page_sql(trashed: bool, has_cursor: bool) -> String {
    // The literal live predicate matches the partial timeline index. The tuple
    // comparison lets a later page seek within that index at the exact tie-breaker.
    let visibility = if trashed {
        "deleted_at IS NOT NULL"
    } else {
        "deleted_at IS NULL"
    };
    let cursor_range = if has_cursor {
        "AND (source_created_at_ms, id) < (?13, ?14)"
    } else {
        ""
    };
    format!(
        r#"
        SELECT id AS asset_id, source_created_at_ms AS created_at_ms
        FROM assets
        WHERE account_id = ?1
          AND {visibility}
          {cursor_range}
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = assets.id)
          AND (?2 IS NULL OR favorite = ?2)
          AND (?3 IS NULL OR archived = ?3)
          AND (?4 IS NULL OR EXISTS (
              SELECT 1 FROM album_assets aa WHERE aa.album_id = ?4 AND aa.asset_id = assets.id
          ))
          AND (?5 IS NULL OR EXISTS (
              SELECT 1 FROM tag_assets ta WHERE ta.tag_id = ?5 AND ta.asset_id = assets.id
          ))
          AND (?6 IS NULL OR media_kind = ?6)
          -- Use indexable comparisons with fallbacks bracketing all signed
          -- 64-bit timestamps. The exclusive upper fallback is exactly 2^63.
          AND source_created_at_ms >= COALESCE(?7, -9223372036854775808)
          AND source_created_at_ms < COALESCE(?8, 9223372036854775808)
          AND (?9 IS NULL OR device_id = ?9)
          AND (?10 IS NULL OR (
              source_created_at_ms >= unixepoch('1800-01-01') * 1000
              AND CAST(strftime('%m', source_created_at_ms / 1000.0, 'unixepoch') AS INTEGER) = ?10
          ))
          AND (?11 IS NULL OR ?11 = EXISTS (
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
        LIMIT ?12
        "#
    )
}

pub(super) async fn timeline(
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
    let limit = query.limit.unwrap_or(100).clamp(1, 250) as usize;
    let before_ms = query.to_ms.into_iter().chain(query.capture_before_ms).min();
    let cursor = query.cursor.as_deref().map(decode_cursor).transpose()?;
    let sql = timeline_page_sql(query.trashed, cursor.is_some());
    let mut statement = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(auth.account_id)
        .bind(query.favorite)
        .bind(query.archived)
        .bind(query.album_id)
        .bind(query.tag_id)
        .bind(kind)
        .bind(query.from_ms)
        .bind(before_ms)
        .bind(query.device_id)
        .bind(query.capture_month)
        .bind(query.has_location)
        .bind(limit as i64 + 1);
    if let Some(cursor) = cursor {
        statement = statement.bind(cursor.created_at_ms).bind(cursor.asset_id);
    }
    let mut transaction = state.pool.begin().await?;
    let mut rows: Vec<TimelineCursor> = statement.fetch_all(&mut *transaction).await?;
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let ids = rows.iter().map(|row| row.asset_id).collect::<Vec<_>>();
    let items = load_asset_summaries(&mut transaction, auth.account_id, &ids).await?;
    transaction.commit().await?;
    let next_cursor = if has_more {
        rows.last().map(encode_cursor)
    } else {
        None
    };
    Ok(Json(TimelinePage { items, next_cursor }))
}

pub(super) async fn duplicate_groups(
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

pub(super) async fn devices(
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
    use sqlx::{Connection, SqliteConnection};

    #[tokio::test]
    async fn live_timeline_seeks_to_time_bounds_and_keeps_the_cursor_tie_breaker() {
        let mut connection = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../schema/generated/current_schema.sql"
        ))
        .execute(&mut connection)
        .await
        .unwrap();

        for has_cursor in [false, true] {
            let sql = format!(
                "EXPLAIN QUERY PLAN {}",
                timeline_page_sql(false, has_cursor)
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(&mut connection)
                .await
                .unwrap();
            let details = rows
                .iter()
                .map(|row| row.get::<String, _>("detail"))
                .collect::<Vec<_>>();
            let upper_bound = if has_cursor {
                "(source_created_at_ms,id)<(?,?)"
            } else {
                "source_created_at_ms<?"
            };
            assert!(
                details.iter().any(|detail| {
                    detail.contains("assets_timeline_idx (account_id=? AND source_created_at_ms>?")
                        && detail.contains(upper_bound)
                }),
                "expected an account-scoped seek through the timeline time range: {details:?}"
            );
            assert!(
                !details.iter().any(|detail| detail.contains("TEMP B-TREE")),
                "timeline should read in index order: {details:?}"
            );
        }
    }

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
}
