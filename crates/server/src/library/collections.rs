use ana_protocol::{
    AlbumRecord, CreateTagRequest, EmptyRequest, SetTagAssetsRequest, SyncAlbumRequest, TagRecord,
};
use axum::{
    Json,
    extract::{Extension, State},
    http::StatusCode,
};
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use crate::{
    audit,
    auth::AuthContext,
    error::AppError,
    platform::server_http::{ContractJson, ContractPath},
    routes::AppState,
};

const MAX_TAGS_PER_ASSET: i64 = 16;

pub(super) async fn list_albums(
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
    let mut query = QueryBuilder::<Sqlite>::new(
        r#"
        SELECT a.id, a.source_album_id, a.name,
               COUNT(visible.id) AS asset_count,
               (CAST(strftime('%s', a.updated_at) AS INTEGER) * 1000) AS updated_at_ms
        FROM albums a LEFT JOIN album_assets aa ON aa.album_id = a.id
        LEFT JOIN assets visible ON visible.id = aa.asset_id
          AND visible.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = visible.id)
        WHERE a.account_id = "#,
    );
    query.push_bind(account_id);
    if let Some(album_id) = album_id {
        query.push(" AND a.id = ").push_bind(album_id);
    }
    query.push(" GROUP BY a.id ORDER BY a.updated_at DESC, a.id");
    let rows = query.build().fetch_all(executor).await?;
    Ok(rows.into_iter().map(album_from_row).collect())
}

pub(super) async fn sync_album(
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
    let members = serde_json::to_string(&request.source_asset_ids)?;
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
    let membership = |statement| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"
            WITH requested AS (
                SELECT a.id AS asset_id
                FROM json_each(?1) AS member
                CROSS JOIN assets a
                WHERE a.account_id = ?2 AND a.device_id = ?3 AND a.source_asset_id = member.value
            )
            {statement}
            "#
        )))
        .bind(&members)
        .bind(auth.account_id)
        .bind(auth.device_id)
        .bind(album_id)
    };
    if request.replace_members {
        membership(
            "DELETE FROM album_assets WHERE album_id = ?4 AND asset_id NOT IN (SELECT asset_id FROM requested)",
        )
        .execute(&mut *transaction)
        .await?;
    }
    if !request.source_asset_ids.is_empty() {
        membership(
            r#"
            INSERT INTO album_assets(album_id, asset_id, added_at)
            SELECT ?4, asset_id, datetime('now') FROM requested WHERE TRUE
            ON CONFLICT(album_id, asset_id) DO NOTHING
            "#,
        )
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

pub(super) async fn list_tags(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<TagRecord>>, AppError> {
    Ok(Json(load_tags(&state.pool, auth.account_id, None).await?))
}

async fn load_tags<'e>(
    executor: impl SqliteExecutor<'e>,
    account_id: Uuid,
    name: Option<&str>,
) -> Result<Vec<TagRecord>, AppError> {
    let mut query = QueryBuilder::<Sqlite>::new(
        r#"
        SELECT t.id, t.name, COUNT(visible.id) AS asset_count,
               (CAST(strftime('%s', t.updated_at) AS INTEGER) * 1000) AS updated_at_ms
        FROM tags t LEFT JOIN tag_assets ta ON ta.tag_id = t.id
        LEFT JOIN assets visible ON visible.id = ta.asset_id
          AND visible.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM resources r WHERE r.asset_id = visible.id)
        WHERE t.account_id = "#,
    );
    query.push_bind(account_id);
    if let Some(name) = name {
        query.push(" AND t.name = ").push_bind(name);
    }
    query.push(" GROUP BY t.id ORDER BY t.updated_at DESC, t.id");
    let rows = query.build().fetch_all(executor).await?;
    Ok(rows.into_iter().map(tag_from_row).collect())
}

pub(super) async fn create_tag(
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
        let tag = load_tags(&mut *transaction, auth.account_id, Some(&request.name))
            .await?
            .pop()
            .ok_or_else(|| AppError::not_found("tag not found"))?;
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

pub(super) async fn set_tag_assets(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath(tag_id): ContractPath<Uuid>,
    ContractJson(request): ContractJson<SetTagAssetsRequest>,
) -> Result<StatusCode, AppError> {
    if request.asset_ids.len() > 10_000 {
        return Err(AppError::bad_request("too many tag assets in one request"));
    }
    let members = serde_json::to_string(&request.asset_ids)?;
    // SQLite stores SQLx UUID binds as 16-byte blobs. One JSON parameter keeps
    // large requests within SQLite's bound-parameter limit.
    let replacement = |statement| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"
            WITH requested AS (
                SELECT DISTINCT a.id AS asset_id
                FROM json_each(?1) AS member
                CROSS JOIN assets a
                WHERE a.id = unhex(replace(member.value, '-', '')) AND a.account_id = ?2
            ), added AS (
                SELECT r.asset_id FROM requested r
                WHERE NOT EXISTS(SELECT 1 FROM tag_assets WHERE tag_id = ?3 AND asset_id = r.asset_id)
            ), removed AS (
                SELECT asset_id FROM tag_assets
                WHERE tag_id = ?3 AND asset_id NOT IN (SELECT asset_id FROM requested)
            )
            {statement}
            "#
        )))
        .bind(&members)
        .bind(auth.account_id)
        .bind(tag_id)
    };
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
    // Existing members may predate the limit. Keeping one adds no tag.
    let exceeds_limit: bool = replacement(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM added a
            WHERE (SELECT COUNT(*) FROM tag_assets WHERE asset_id = a.asset_id) >= ?4
        )
        "#,
    )
    .bind(MAX_TAGS_PER_ASSET)
    .fetch_one(&mut *transaction)
    .await?
    .try_get(0)?;
    if exceeds_limit {
        return Err(tag_capacity_error());
    }
    let changes = replacement(
        r#"
        INSERT INTO account_changes(account_id, entity_kind, entity_id, operation, changed_at)
        SELECT ?2, 'asset', asset_id, 'upsert', datetime('now')
        FROM (
            SELECT asset_id FROM removed
            UNION ALL SELECT asset_id FROM added
        )
        "#,
    )
    .execute(&mut *transaction)
    .await?;
    if changes.rows_affected() != 0 {
        replacement(
            "DELETE FROM tag_assets WHERE tag_id = ?3 AND asset_id IN (SELECT asset_id FROM removed)",
        )
        .execute(&mut *transaction)
        .await?;
        replacement(
            r#"
            INSERT INTO tag_assets(tag_id, asset_id, added_at)
            SELECT ?3, asset_id, datetime('now') FROM added
            "#,
        )
        .execute(&mut *transaction)
        .await?;
        audit::record_change(&mut transaction, auth.account_id, "tag", tag_id, "upsert").await?;
    }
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

pub(super) async fn add_tag_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    ContractPath((tag_id, asset_id)): ContractPath<(Uuid, Uuid)>,
    ContractJson(_request): ContractJson<EmptyRequest>,
) -> Result<StatusCode, AppError> {
    change_tag_asset(&state, &auth, tag_id, asset_id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove_tag_asset(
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
    let result = if add {
        ensure_tag_capacity(&mut transaction, tag_id, asset_id).await?;
        sqlx::query(
            "INSERT INTO tag_assets(tag_id, asset_id, added_at) \
             VALUES (?, ?, datetime('now')) ON CONFLICT DO NOTHING",
        )
        .bind(tag_id)
        .bind(asset_id)
        .execute(&mut *transaction)
        .await?
    } else {
        sqlx::query("DELETE FROM tag_assets WHERE tag_id = ? AND asset_id = ?")
            .bind(tag_id)
            .bind(asset_id)
            .execute(&mut *transaction)
            .await?
    };
    if result.rows_affected() != 0 {
        audit::record_change(
            &mut transaction,
            auth.account_id,
            "asset",
            asset_id,
            "upsert",
        )
        .await?;
    }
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
        return Err(tag_capacity_error());
    }
    Ok(())
}

fn tag_capacity_error() -> AppError {
    AppError::bad_request(format!(
        "asset cannot have more than {MAX_TAGS_PER_ASSET} tags"
    ))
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
