use super::*;

#[tokio::test]
async fn repeated_and_concurrent_tag_creates_reuse_identity_without_duplicate_events() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/tag-reuse", "tag-reuse").await;
    let token = "tag-reuse-device-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let post = |name: &str| {
        json_request(
            Method::POST,
            "/v1/tags",
            json!({"name":name}),
            Some(token),
            None,
        )
    };
    let first = json_body(send(&app, post("Holiday"), StatusCode::CREATED).await).await;
    let repeated = json_body(send(&app, post("Holiday"), StatusCode::OK).await).await;
    assert_eq!(first["tag_id"], repeated["tag_id"]);
    let (left, right) = tokio::join!(
        app.clone().oneshot(post("Concurrent")),
        app.clone().oneshot(post("Concurrent"))
    );
    let left = left.unwrap();
    let right = right.unwrap();
    assert!(matches!(
        (left.status(), right.status()),
        (StatusCode::CREATED, StatusCode::OK) | (StatusCode::OK, StatusCode::CREATED)
    ));
    assert_eq!(
        json_body(left).await["tag_id"],
        json_body(right).await["tag_id"]
    );
    let counts:(i64,i64,i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM tags WHERE account_id=?1), (SELECT COUNT(*) FROM account_changes WHERE account_id=?1 AND entity_kind='tag'), (SELECT COUNT(*) FROM audit_events WHERE account_id=?1 AND action='tag.create')")
        .bind(account).fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (2, 2, 2));
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn duplicate_groups_return_each_asset_once_when_primary_resources_share_a_blob() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) =
        seed_account(&pool, "blobs/duplicate-members", "duplicate-members").await;
    let token = "duplicate-members-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let mut assets = Vec::new();
    for suffix in ["first", "second"] {
        let upload = seed_received_upload(&state, account, device, b"same content", suffix).await;
        assets.push(
            upload_commit::complete(&state, upload, account)
                .await
                .unwrap()
                .asset_id,
        );
    }
    // Exercise the public upload contract instead of inventing an invalid stored row.
    let mut manifest: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE asset_id=?")
        .bind(assets[0])
        .fetch_one(&pool)
        .await
        .unwrap();
    manifest["source_resource_id"] = json!("additional-primary");
    let app = test_router(state).await;
    let added = json_body(
        send(
            &app,
            json_request(Method::POST, "/v1/uploads", manifest, Some(token), None),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(added["disposition"], "complete");
    let primary_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM resources WHERE asset_id=? AND role='primary'")
            .bind(assets[0])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(primary_count, 2);
    let groups = get_json(&app, "/v1/duplicates", token).await;
    let groups = groups.as_array().unwrap();
    assert_eq!(groups.len(), 1);
    let members = groups[0]["assets"].as_array().unwrap();
    assert_eq!(
        members.len(),
        2,
        "a duplicate group lists assets, not resource references"
    );
    for asset in assets {
        assert_eq!(
            members
                .iter()
                .filter(|member| member["asset_id"] == asset.to_string())
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn duplicate_groups_keep_group_and_member_order_with_a_shared_asset() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/group-order", "group-order").await;
    let token = "group-order-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let mut assets = Vec::new();
    let mut uploads = Vec::new();
    for (suffix, bytes, created_at) in [
        ("shared", b"group-a", "2020-01-03"),
        ("first-a", b"group-a", "2020-01-01"),
        ("second-a", b"group-a", "2020-01-02"),
        ("first-b", b"group-b", "2020-01-02"),
        ("trashed-b", b"group-b", "2020-01-01"),
    ] {
        let upload = seed_received_upload(&state, account, device, bytes, suffix).await;
        let asset = upload_commit::complete(&state, upload, account)
            .await
            .unwrap()
            .asset_id;
        sqlx::query("UPDATE assets SET created_at = ? WHERE id = ?")
            .bind(created_at)
            .bind(asset)
            .execute(&pool)
            .await
            .unwrap();
        uploads.push(upload);
        assets.push(asset.to_string());
    }
    let mut manifest: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id=?")
        .bind(uploads[3])
        .fetch_one(&pool)
        .await
        .unwrap();
    manifest["source_asset_id"] = json!("commit-asset-shared");
    manifest["source_resource_id"] = json!("shared-second-blob");
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE source_asset_id = ?")
        .bind("commit-asset-trashed-b")
        .execute(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let response = json_body(
        send(
            &app,
            json_request(Method::POST, "/v1/uploads", manifest, Some(token), None),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(response["disposition"], "complete");
    let groups = get_json(&app, "/v1/duplicates", token).await;
    let member_ids = |group: &Value| -> Vec<String> {
        group["assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["asset_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(groups.as_array().unwrap().len(), 2);
    assert_eq!(
        groups[0]["content_blake3"],
        blake3::hash(b"group-a").to_hex().as_str()
    );
    assert_eq!(
        groups[1]["content_blake3"],
        blake3::hash(b"group-b").to_hex().as_str()
    );
    assert_eq!(
        member_ids(&groups[0]),
        [assets[1].clone(), assets[2].clone(), assets[0].clone()]
    );
    assert_eq!(
        member_ids(&groups[1]),
        [assets[3].clone(), assets[0].clone()]
    );
    assert_eq!(groups[0]["assets"][2], groups[1]["assets"][1]);
    let limited = get_json(&app, "/v1/duplicates?limit=1", token).await;
    assert_eq!(limited, json!([groups[0]]));
    drop(app);
    close_test_state(state, pool).await;
}
