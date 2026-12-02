use super::*;

#[tokio::test]
async fn timeline_paginates_live_and_trashed_assets_with_date_bounds_and_ties() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/timeline-cursor", "timeline-cursor").await;
    let (foreign_account, foreign_device) =
        seed_account(&pool, "blobs/timeline-foreign", "timeline-foreign").await;
    let token = "timeline-cursor-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();

    let mut transaction = pool.begin().await.unwrap();
    for owner in [account, foreign_account] {
        sqlx::query(
            "INSERT INTO blobs(id,account_id,plaintext_size,stored_size,storage_path,part_manifest,content_blake3,storage_encoding,created_at) \
             VALUES(?1,?1,1,1,'test-object','[]',?2,'plain-v1',datetime('now'))",
        )
        .bind(owner)
        .bind(blake3::hash(b"one fixture resource").to_hex().to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
    }
    let deleted = Some("2025-01-01 00:00:00");
    for (owner, source_device, id, time, deleted_at) in [
        (account, device, 1, 2000, None),
        (account, device, 2, 2000, None),
        (account, device, 3, 1000, None),
        (account, device, 4, 2000, deleted),
        (account, device, 5, 2000, deleted),
        (account, device, 6, 1000, deleted),
        (account, device, 7, 2000, None), // A pending asset has no resources yet.
        (foreign_account, foreign_device, 8, 2000, None),
        (foreign_account, foreign_device, 9, 2000, deleted),
        (account, device, 10, i64::MIN, None),
        (account, device, 11, i64::MAX, None),
    ] {
        let asset = Uuid::from_u128(id);
        sqlx::query(
            "INSERT INTO assets(id,account_id,device_id,source_asset_id,media_kind,source_created_at_ms,deleted_at,created_at,updated_at) \
             VALUES(?,?,?,?,'photo',?,?,datetime('now'),datetime('now'))",
        )
        .bind(asset)
        .bind(owner)
        .bind(source_device)
        .bind(asset.to_string())
        .bind(time)
        .bind(deleted_at)
        .execute(&mut *transaction)
        .await
        .unwrap();
        if id != 7 {
            sqlx::query(
                "INSERT INTO resources(id,asset_id,blob_id,source_resource_id,role,filename,mime_type,created_at) \
                 VALUES(?1,?1,?2,'source','primary','test.jpg','image/jpeg',datetime('now'))",
            )
            .bind(asset)
            .bind(owner)
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
    }
    transaction.commit().await.unwrap();

    let app = test_router(state.clone()).await;
    let cases: [(bool, &str, &[u128]); 5] = [
        (false, "", &[11, 2, 1, 3, 10]),
        (true, "", &[5, 4, 6]),
        (false, "&from_ms=2000&capture_before_ms=3000", &[2, 1]),
        (
            false,
            "&from_ms=1000&to_ms=2000&capture_before_ms=3000",
            &[3],
        ),
        (
            false,
            "&from_ms=1000&to_ms=3000&capture_before_ms=2000",
            &[3],
        ),
    ];
    for (trashed, filter, expected_pages) in cases {
        let base = format!("/v1/timeline?limit=1&trashed={trashed}{filter}");
        let mut path = base.clone();
        for (index, &expected) in expected_pages.iter().enumerate() {
            let page = get_json(&app, &path, token).await;
            let items = page["items"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["asset_id"], Uuid::from_u128(expected).to_string());
            if index + 1 == expected_pages.len() {
                assert!(page["next_cursor"].is_null());
            } else {
                path = format!("{base}&cursor={}", page["next_cursor"].as_str().unwrap());
            }
        }
    }
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn repeat_backup_does_not_resurrect_trashed_media() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/trash-repeat", "trash-repeat").await;
    let bearer = "trash-repeat-device-token";
    sqlx::query("UPDATE devices SET token_hash = ? WHERE id = ?")
        .bind(sha2::Sha256::digest(bearer.as_bytes()).to_vec())
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    let upload_id = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"original media",
        "trash-repeat",
    )
    .await;
    let committed = upload_commit::complete(&state, upload_id, account_id)
        .await
        .unwrap();
    let original_request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    send(
        &app,
        empty_action_request(
            Method::POST,
            format!("/v1/assets/{}/trash", committed.asset_id),
            bearer,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let response = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/uploads",
                original_request,
                Some(bearer),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(response["disposition"], "complete");
    assert_eq!(
        get_json(&app, "/v1/timeline", bearer).await["items"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        get_json(&app, "/v1/timeline?trashed=true", bearer).await["items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn pending_uploads_are_hidden_and_identical_resources_on_distinct_assets_do_not_merge() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/pending-gallery", "pending-gallery").await;
    let token = "token-pending-gallery";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let content = b"same resource bytes";
    let hash = blake3::hash(content).to_hex().to_string();
    let mut uploads = Vec::new();
    for source in ["first", "second"] {
        let response = json_body(
            send(
                &app,
                json_request(
                    Method::POST,
                    "/v1/uploads",
                    json!({
                        "source_asset_id": source,
                        "source_resource_id": "shared-resource-name",
                        "media_kind": "photo",
                        "role": "primary",
                        "filename": "photo.jpg",
                        "mime_type": "image/jpeg",
                        "source_created_at_ms": 1_750_000_000_000_i64,
                        "storage_encoding": "plain-v1",
                        "content_size": content.len(),
                        "content_blake3": hash,
                        "metadata": null,
                        "parts": [{"index": 0, "size": content.len(), "blake3": hash}]
                    }),
                    Some(token),
                    None,
                ),
                StatusCode::OK,
            )
            .await,
        )
        .await;
        assert_eq!(response["disposition"], "upload");
        uploads.push(Uuid::parse_str(response["upload_id"].as_str().unwrap()).unwrap());
    }
    assert_ne!(uploads[0], uploads[1]);
    assert!(
        get_json(&app, "/v1/timeline", token).await["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        get_json(&app, "/v1/library/snapshot", token).await["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let pending_asset: Uuid =
        sqlx::query_scalar("SELECT id FROM assets WHERE account_id=? AND source_asset_id='first'")
            .bind(account)
            .fetch_one(&pool)
            .await
            .unwrap();
    send(
        &app,
        authorized_request(
            Method::GET,
            format!("/v1/assets/{pending_asset}"),
            token,
            Body::empty(),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    let sync_head = get_json(&app, "/v1/sync/head", token).await;
    send(
        &app,
        json_request(
            Method::PATCH,
            format!("/v1/assets/{pending_asset}"),
            json!({"favorite": true}),
            Some(token),
            None,
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(get_json(&app, "/v1/sync/head", token).await, sync_head);
    // Give the readback a different, older album that an unscoped list would
    // otherwise return from its last row.
    sqlx::query(
        "INSERT INTO albums(id,account_id,device_id,source_album_id,name,created_at,updated_at) \
         VALUES(?,?,?,'older','Older album','2000-01-01','2000-01-01')",
    )
    .bind(Uuid::new_v4())
    .bind(account)
    .bind(device)
    .execute(&pool)
    .await
    .unwrap();
    let sync_camera = async |ids: &[&str], replace: bool| {
        json_body(
            send(
                &app,
                json_request(
                    Method::POST,
                    "/v1/albums",
                    json!({"source_album_id":"camera","name":"Camera",
                        "source_asset_ids":ids,"replace_members":replace}),
                    Some(token),
                    None,
                ),
                StatusCode::OK,
            )
            .await,
        )
        .await
    };
    let album = sync_camera(&["first", "second", "second", "missing"], true).await;
    assert_eq!(album["source_album_id"], "camera");
    assert_eq!(album["asset_count"], 0);

    let mut completed_assets = Vec::new();
    for (index, upload_id) in uploads.into_iter().enumerate() {
        send(
            &app,
            authorized_request(
                Method::PUT,
                format!("/v1/uploads/{upload_id}/parts/0"),
                token,
                Body::from(content.as_slice()),
            ),
            StatusCode::NO_CONTENT,
        )
        .await;
        let completed = json_body(
            send(
                &app,
                empty_action_request(
                    Method::POST,
                    format!("/v1/uploads/{upload_id}/complete"),
                    token,
                ),
                StatusCode::OK,
            )
            .await,
        )
        .await;
        completed_assets.push(completed["asset_id"].as_str().unwrap().to_owned());
        let timeline = get_json(&app, "/v1/timeline", token).await;
        assert_eq!(timeline["items"].as_array().unwrap().len(), index + 1);
        assert_eq!(timeline["items"][0]["favorite"], false);
        assert_eq!(
            get_json(&app, "/v1/albums", token).await[0]["asset_count"],
            index + 1
        );
    }
    assert_ne!(completed_assets[0], completed_assets[1]);
    let camera = Uuid::parse_str(album["album_id"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE album_assets SET added_at = '2000-01-01 00:00:00' WHERE album_id = ?")
        .bind(camera)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sync_camera(&["second", "missing"], true).await["asset_count"],
        1
    );
    let kept: (Uuid, String) =
        sqlx::query_as("SELECT asset_id, added_at FROM album_assets WHERE album_id = ?")
            .bind(camera)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept.0.to_string(), completed_assets[1]);
    assert_eq!(kept.1, "2000-01-01 00:00:00");
    assert_eq!(sync_camera(&["first"], false).await["asset_count"], 2);
    let snapshot = get_json(&app, "/v1/library/snapshot", token).await;
    let items = snapshot["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item["resources"].as_array().unwrap().len() == 1)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id=?")
            .bind(account)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    send(
        &app,
        empty_action_request(
            Method::POST,
            format!("/v1/assets/{}/trash", completed_assets[0]),
            token,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let albums = get_json(&app, "/v1/albums", token).await;
    assert_eq!(albums[0]["asset_count"], 1);
    assert_eq!(albums[1]["source_album_id"], "older");
    assert_eq!(albums[1]["asset_count"], 0);
    assert_eq!(
        get_json(&app, "/v1/timeline", token).await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn expanded_gallery_sync_batches_distinct_assets_and_scopes_every_summary() {
    use sha2::{Digest, Sha256};

    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/expanded-sync", "expanded-sync").await;
    let (other, other_device) = seed_account(&pool, "blobs/other-sync", "other-sync").await;
    let token = "token-expanded-sync";
    let other_token = "token-other-sync";
    for (id, token) in [(device, token), (other_device, other_token)] {
        sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let upload = seed_received_upload(&state, account, device, b"mine", "mine").await;
    let other_upload = seed_received_upload(&state, other, other_device, b"theirs", "theirs").await;
    let app = test_router(state).await;
    let mut asset_ids = Vec::new();
    for (upload, token) in [(upload, token), (other_upload, other_token)] {
        let response = send(
            &app,
            empty_action_request(
                Method::POST,
                format!("/v1/uploads/{upload}/complete"),
                token,
            ),
            StatusCode::OK,
        )
        .await;
        let body = json_body(response).await;
        asset_ids.push(Uuid::parse_str(body["asset_id"].as_str().unwrap()).unwrap());
    }
    let asset = asset_ids[0];
    let foreign = asset_ids[1];
    let head = get_json(&app, "/v1/sync/head", token).await["sequence"]
        .as_i64()
        .unwrap();
    let tag = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    crate::audit::record_change(&mut tx, account, "tag", tag, "upsert")
        .await
        .unwrap();
    for _ in 0..63 {
        crate::audit::record_change(&mut tx, account, "asset", asset, "upsert")
            .await
            .unwrap();
    }
    // Even a stray event in this account cannot disclose another account's asset.
    crate::audit::record_change(&mut tx, account, "asset", foreign, "upsert")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let first = get_json(
        &app,
        format!("/v1/sync?after={head}&limit=1000&include_assets=true"),
        token,
    )
    .await;
    assert_eq!(first["has_more"], true);
    assert_eq!(first["events"].as_array().unwrap().len(), 64);
    assert_eq!(first["events"][0]["entity_id"], tag.to_string());
    let summary = get_json(&app, format!("/v1/assets/{asset}"), token).await;
    assert_eq!(first["assets"], json!({(asset.to_string()):summary}));
    let cursor = first["next_sequence"].as_i64().unwrap();
    let second = get_json(
        &app,
        format!("/v1/sync?after={cursor}&include_assets=true"),
        token,
    )
    .await;
    assert_eq!(second["events"].as_array().unwrap().len(), 1);
    assert_eq!(second["assets"], json!({(foreign.to_string()):null}));
    assert_eq!(second["has_more"], false);
    let cursor = second["next_sequence"].as_i64().unwrap();
    send(
        &app,
        empty_action_request(Method::POST, format!("/v1/assets/{asset}/trash"), token),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        empty_action_request(Method::DELETE, format!("/v1/assets/{asset}"), token),
        StatusCode::NO_CONTENT,
    )
    .await;
    let deleted = get_json(
        &app,
        format!("/v1/sync?after={cursor}&include_assets=true"),
        token,
    )
    .await;
    assert_eq!(deleted["assets"], json!({(asset.to_string()):null}));
    assert_eq!(
        deleted["events"].as_array().unwrap().last().unwrap()["operation"],
        "delete"
    );
    let cursor = deleted["next_sequence"].as_i64().unwrap();
    let empty = get_json(
        &app,
        format!("/v1/sync?after={cursor}&include_assets=true"),
        token,
    )
    .await;
    assert_eq!(
        empty,
        json!({"events":[], "next_sequence":cursor, "has_more":false,"assets":{}})
    );
    let plain = get_json(&app, format!("/v1/sync?after={head}&limit=1000"), token).await;
    assert!(plain.get("assets").is_none());
    assert!(plain["events"].as_array().unwrap().len() > 64);
}

#[tokio::test]
async fn gallery_filters_snapshot_previews_and_streaming_preserve_account_boundaries() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/gallery", "gallery").await;
    let (_, other_device) = seed_account(&pool, "blobs/gallery-other", "gallery-other").await;
    use sha2::{Digest, Sha256};
    for (id, token) in [
        (device, "token-gallery"),
        (other_device, "token-gallery-other"),
    ] {
        sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2000, 1000)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    let upload = seed_received_upload(&state, account, device, &bytes, "gallery-photo").await;
    let video_upload =
        seed_received_upload(&state, account, device, b"0123456789", "gallery-video").await;
    let app = test_router(state).await;
    let result = json_body(
        send(
            &app,
            empty_action_request(
                Method::POST,
                format!("/v1/uploads/{upload}/complete"),
                "token-gallery",
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let video = json_body(
        send(
            &app,
            empty_action_request(
                Method::POST,
                format!("/v1/uploads/{video_upload}/complete"),
                "token-gallery",
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let resource = result["resource_id"].as_str().unwrap();
    let asset = result["asset_id"].as_str().unwrap();
    let video_id = Uuid::parse_str(video["asset_id"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE assets SET media_kind='video',source_created_at_ms=500 WHERE id=?")
        .bind(video_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE resources SET mime_type='video/mp4' WHERE id=?")
        .bind(Uuid::parse_str(video["resource_id"].as_str().unwrap()).unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let page = get_json(
        &app,
        format!("/v1/timeline?media_kind=video&from_ms=400&to_ms=600&device_id={device}&limit=1"),
        "token-gallery",
    )
    .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["asset_id"], video["asset_id"]);
    assert_eq!(
        get_json(
            &app,
            format!("/v1/timeline?device_id={other_device}"),
            "token-gallery"
        )
        .await["items"],
        json!([])
    );
    send(
        &app,
        authorized_request(
            Method::GET,
            "/v1/timeline?from_ms=5&to_ms=5",
            "token-gallery",
            Body::empty(),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let location = json!({"capture_latitude": 34.0522, "capture_longitude": -118.2437});
    sqlx::query("UPDATE resources SET metadata=? WHERE asset_id=?")
        .bind(&location)
        .bind(video_id)
        .execute(&pool)
        .await
        .unwrap();
    // Capture times are interpreted as UTC and the annual cutoff is exclusive.
    let capture = 1_731_888_000_000_i64; // 2024-11-18T00:00:00Z
    sqlx::query("UPDATE assets SET source_created_at_ms=? WHERE id=?")
        .bind(capture)
        .bind(video_id)
        .execute(&pool)
        .await
        .unwrap();
    let places = get_json(&app, "/v1/timeline?has_location=true", "token-gallery").await;
    assert_eq!(places["items"].as_array().unwrap().len(), 1);
    assert_eq!(places["items"][0]["asset_id"], video["asset_id"]);
    assert_eq!(places["items"][0]["resources"][0]["metadata"], location);
    assert_eq!(
        get_json(
            &app,
            "/v1/timeline?has_location=true",
            "token-gallery-other"
        )
        .await["items"],
        json!([])
    );
    let replay = get_json(
        &app,
        format!(
            "/v1/timeline?capture_month=11&capture_before_ms={}",
            capture + 1
        ),
        "token-gallery",
    )
    .await;
    assert_eq!(replay["items"].as_array().unwrap().len(), 1);
    assert_eq!(replay["items"][0]["asset_id"], video["asset_id"]);
    assert_eq!(
        get_json(
            &app,
            format!("/v1/timeline?capture_month=11&capture_before_ms={capture}"),
            "token-gallery"
        )
        .await["items"],
        json!([])
    );
    assert_eq!(
        get_json(&app, "/v1/timeline?capture_month=12", "token-gallery").await["items"],
        json!([])
    );
    sqlx::query("UPDATE resources SET metadata=? WHERE asset_id=?")
        .bind(json!({"capture_latitude": "34.0522", "capture_longitude": -118.2437}))
        .bind(video_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get_json(&app, "/v1/timeline?has_location=true", "token-gallery").await["items"],
        json!([])
    );
    let all = get_json(&app, "/v1/timeline", "token-gallery").await;
    let original_summary = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|summary| summary["asset_id"] == asset)
        .unwrap();
    let summarized: ana_protocol::ResourceSummary =
        serde_json::from_value(original_summary["resources"][0].clone()).unwrap();
    let content_digest = blake3::hash(&bytes).to_hex().to_string();
    assert_eq!(summarized.content_blake3, content_digest);
    let manifest = get_json(&app, &summarized.manifest_path, "token-gallery").await;
    assert_eq!(manifest["content_blake3"], content_digest);
    for summary in all["items"].as_array().unwrap() {
        assert_eq!(
            *summary,
            get_json(
                &app,
                format!("/v1/assets/{}", summary["asset_id"].as_str().unwrap()),
                "token-gallery"
            )
            .await
        );
    }
    let head = get_json(&app, "/v1/sync/head", "token-gallery").await;
    assert_eq!(head["snapshot_protocol"], "watermark-before-uuid-walk-v1");
    let first = get_json(&app, "/v1/library/snapshot?limit=1", "token-gallery").await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    // A concurrent UUID behind the walk cursor is omitted by later snapshot pages,
    // but its event after the captured watermark makes it recoverable.
    let concurrent = Uuid::nil();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO assets(id,account_id,device_id,source_asset_id,media_kind,source_created_at_ms,created_at,updated_at) VALUES (?,?,?,'concurrent','photo',0,datetime('now'),datetime('now'))")
        .bind(concurrent).bind(account).bind(device).execute(&mut *tx).await.unwrap();
    let existing_blob: Uuid = sqlx::query_scalar("SELECT blob_id FROM resources WHERE id=?")
        .bind(Uuid::parse_str(resource).unwrap())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO resources(id,asset_id,blob_id,source_resource_id,role,filename,mime_type,created_at) VALUES(?,?,?,'concurrent-resource','primary','concurrent.jpg','image/jpeg',datetime('now'))")
        .bind(Uuid::new_v4()).bind(concurrent).bind(existing_blob).execute(&mut *tx).await.unwrap();
    crate::audit::record_change(&mut tx, account, "asset", concurrent, "upsert")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let second = get_json(
        &app,
        format!(
            "/v1/library/snapshot?limit=1&cursor={}",
            first["next_cursor"].as_str().unwrap()
        ),
        "token-gallery",
    )
    .await;
    assert_ne!(
        first["items"][0]["asset_id"],
        second["items"][0]["asset_id"]
    );
    assert!(second["next_cursor"].is_null());
    send(
        &app,
        json_request(
            Method::PATCH,
            format!("/v1/assets/{asset}"),
            json!({"favorite":true}),
            Some("token-gallery"),
            None,
        ),
        StatusCode::OK,
    )
    .await;
    let delta = get_json(
        &app,
        format!("/v1/sync?after={}", head["sequence"]),
        "token-gallery",
    )
    .await;
    assert!(
        delta["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["entity_id"] == asset)
    );
    assert!(
        delta["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["entity_id"] == concurrent.to_string())
    );
    assert_eq!(
        get_json(&app, format!("/v1/assets/{concurrent}"), "token-gallery").await["source_asset_id"],
        "concurrent"
    );
    let tag = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/tags",
                json!({"name":"gallery-tag"}),
                Some("token-gallery"),
                None,
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let tag_path = format!("/v1/tags/{}/assets", tag["tag_id"].as_str().unwrap());
    send(
        &app,
        json_request(
            Method::PUT,
            &tag_path,
            json!({"asset_ids":[asset,video_id]}),
            Some("token-gallery"),
            None,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let before_tag = get_json(&app, "/v1/sync/head", "token-gallery").await;
    send(
        &app,
        json_request(
            Method::PUT,
            &tag_path,
            json!({"asset_ids":[asset]}),
            Some("token-gallery"),
            None,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let tag_events = get_json(
        &app,
        format!("/v1/sync?after={}", before_tag["sequence"]),
        "token-gallery",
    )
    .await;
    assert!(
        tag_events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["entity_id"] == video_id.to_string() && e["entity_kind"] == "asset")
    );
    assert_eq!(
        get_json(&app, format!("/v1/assets/{video_id}"), "token-gallery").await["tag_names"],
        json!([])
    );
    assert_eq!(
        get_json(&app, "/v1/devices", "token-gallery")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let path = format!("/v1/resources/{resource}/content");
    let full = send(
        &app,
        authorized_request(Method::GET, &path, "token-gallery", Body::empty()),
        StatusCode::OK,
    )
    .await;
    let full_headers = full.headers().clone();
    let etag = full_headers[header::ETAG].clone();
    assert_eq!(etag.to_str().unwrap(), format!("\"{content_digest}\""));
    assert_eq!(
        to_bytes(full.into_body(), bytes.len() + 1)
            .await
            .unwrap()
            .as_ref(),
        bytes
    );
    sqlx::query("UPDATE devices SET last_seen_at=NULL WHERE id=?")
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let mut request = authorized_request(Method::HEAD, &path, "token-gallery", Body::empty());
    request
        .headers_mut()
        .insert(header::IF_NONE_MATCH, etag.clone());
    send(&app, request, StatusCode::NOT_MODIFIED).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT last_seen_at IS NOT NULL FROM devices WHERE id=?")
            .bind(device)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let mut head = authorized_request(Method::HEAD, &path, "token-gallery", Body::empty());
    head.headers_mut()
        .insert(header::RANGE, "bytes=2-5".parse().unwrap());
    let head_response = send(&app, head, StatusCode::OK).await;
    assert!(!head_response.headers().contains_key(header::CONTENT_RANGE));
    for name in [
        "accept-ranges",
        "cache-control",
        "content-length",
        "content-type",
        "etag",
        "x-ana-server-storage-encoding",
    ] {
        assert_eq!(head_response.headers()[name], full_headers[name], "{name}");
    }
    assert_eq!(
        head_response.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap(),
        bytes.len().to_string()
    );
    assert!(
        to_bytes(head_response.into_body(), 1)
            .await
            .unwrap()
            .is_empty()
    );
    for (range, start, end) in [
        ("bytes=0-3", 0, 4),
        ("bytes=2-5", 2, 6),
        ("bytes=-4", bytes.len() - 4, bytes.len()),
        ("bytes=5-", 5, bytes.len()),
    ] {
        let mut request = authorized_request(Method::GET, &path, "token-gallery", Body::empty());
        request
            .headers_mut()
            .insert(header::RANGE, range.parse().unwrap());
        let response = send(&app, request, StatusCode::PARTIAL_CONTENT).await;
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(
            response.headers()[header::CONTENT_RANGE],
            format!("bytes {start}-{}/{}", end - 1, bytes.len())
        );
        assert_eq!(
            response.headers()[header::CONTENT_LENGTH],
            (end - start).to_string()
        );
        assert_eq!(
            to_bytes(response.into_body(), bytes.len())
                .await
                .unwrap()
                .as_ref(),
            &bytes[start..end]
        );
    }
    let mut invalid = authorized_request(Method::GET, &path, "token-gallery", Body::empty());
    invalid
        .headers_mut()
        .insert(header::RANGE, "bytes=9999999-".parse().unwrap());
    let response = send(&app, invalid, StatusCode::RANGE_NOT_SATISFIABLE).await;
    assert_eq!(
        response.headers()[header::CONTENT_RANGE].to_str().unwrap(),
        format!("bytes */{}", bytes.len())
    );
    let mut stale = authorized_request(Method::GET, &path, "token-gallery", Body::empty());
    stale
        .headers_mut()
        .insert(header::RANGE, "bytes=2-5".parse().unwrap());
    stale
        .headers_mut()
        .insert(header::IF_RANGE, "\"stale\"".parse().unwrap());
    send(&app, stale, StatusCode::OK).await;
    send(
        &app,
        authorized_request(Method::GET, &path, "token-gallery-other", Body::empty()),
        StatusCode::NOT_FOUND,
    )
    .await;
    let preview_path = format!("/v1/resources/{resource}/preview");
    send(
        &app,
        authorized_request(
            Method::GET,
            &preview_path,
            "token-gallery-other",
            Body::empty(),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    let response = send(
        &app,
        authorized_request(Method::GET, &preview_path, "token-gallery", Body::empty()),
        StatusCode::OK,
    )
    .await;
    let derived_etag = response.headers()[header::ETAG].clone();
    assert_ne!(derived_etag, etag);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, max-age=0, must-revalidate"
    );
    let preview_bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    let preview = image::load_from_memory(&preview_bytes).unwrap();
    assert_eq!((preview.width(), preview.height()), (1600, 800));

    // Leave no decoder permit available while serving the already-warm preview.
    let decoders = crate::media_delivery::reserve_preview_workers_for_test().await;
    let cached = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        send(
            &app,
            authorized_request(Method::GET, &preview_path, "token-gallery", Body::empty()),
            StatusCode::OK,
        ),
    )
    .await
    .expect("a cached preview must not wait for a decoder");
    assert_eq!(cached.headers()[header::ETAG], derived_etag);
    assert_eq!(cached.headers()[header::CONTENT_TYPE], "image/jpeg");
    let cached_bytes = to_bytes(cached.into_body(), 8 * 1024 * 1024).await.unwrap();
    assert_eq!(cached_bytes, preview_bytes);
    drop(decoders);

    let mut conditional =
        authorized_request(Method::GET, &preview_path, "token-gallery", Body::empty());
    conditional
        .headers_mut()
        .insert(header::IF_NONE_MATCH, "\"stale\"".parse().unwrap());
    conditional.headers_mut().append(
        header::IF_NONE_MATCH,
        format!("W/{}", derived_etag.to_str().unwrap())
            .parse()
            .unwrap(),
    );
    send(&app, conditional, StatusCode::NOT_MODIFIED).await;
    send(
        &app,
        authorized_request(
            Method::GET,
            format!(
                "/v1/resources/{}/preview",
                video["resource_id"].as_str().unwrap()
            ),
            "token-gallery",
            Body::empty(),
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
    )
    .await;
    let original = send(
        &app,
        authorized_request(Method::GET, &path, "token-gallery", Body::empty()),
        StatusCode::OK,
    )
    .await;
    assert_eq!(original.headers()[header::ETAG], etag);
    assert_eq!(
        to_bytes(original.into_body(), bytes.len() + 1)
            .await
            .unwrap()
            .as_ref(),
        bytes
    );

    let blob_path: String = sqlx::query_scalar("SELECT storage_path FROM blobs WHERE id=?")
        .bind(existing_blob)
        .fetch_one(&pool)
        .await
        .unwrap();
    tokio::fs::write(workspace.data().join(blob_path), b"truncated")
        .await
        .unwrap();
    for method in [Method::GET, Method::HEAD] {
        send(
            &app,
            authorized_request(method.clone(), &path, "token-gallery", Body::empty()),
            StatusCode::CONFLICT,
        )
        .await;
        let mut conditional = authorized_request(method, &path, "token-gallery", Body::empty());
        conditional
            .headers_mut()
            .insert(header::IF_NONE_MATCH, etag.clone());
        send(&app, conditional, StatusCode::CONFLICT).await;
    }
}
