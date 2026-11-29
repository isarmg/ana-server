use super::*;

#[tokio::test]
async fn permanent_delete_reclaims_current_and_historical_bytes_only_for_the_deleted_asset() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let account_path = "blobs/targeted-delete";
    let (account_id, device_id) = seed_account(&pool, account_path, "targeted-delete").await;
    let token = "targeted-delete-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    let first = seed_received_upload(&state, account_id, device_id, b"old", "to-delete").await;
    let target = upload_commit::complete(&state, first, account_id)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let mut manifest: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(first)
        .fetch_one(&pool)
        .await
        .unwrap();
    let latest = b"new version";
    let latest_hash = blake3::hash(latest).to_hex().to_string();
    manifest["content_blake3"] = json!(latest_hash);
    manifest["content_size"] = json!(latest.len());
    manifest["parts"] = json!([{"index":0,"size":latest.len(),"blake3":latest_hash}]);
    let created = json_body(
        send(
            &app,
            json_request(Method::POST, "/v1/uploads", manifest, Some(token), None),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let upload = created["upload_id"].as_str().unwrap();
    send(
        &app,
        authorized_request(
            Method::PUT,
            format!("/v1/uploads/{upload}/parts/0"),
            token,
            Body::from(&latest[..]),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let completed = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                format!("/v1/uploads/{upload}/complete"),
                json!({}),
                Some(token),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(completed["asset_id"], target.asset_id.to_string());
    let target_keys: Vec<String> = sqlx::query_scalar("SELECT b.storage_path FROM blobs b JOIN uploads u ON u.commit_blob_id = b.id WHERE u.asset_id = ?")
        .bind(target.asset_id)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(target_keys.len(), 2);
    assert!(
        target_keys
            .iter()
            .all(|key| workspace.data().join(key).is_file())
    );

    let unrelated =
        seed_received_upload(&state, account_id, device_id, b"orphan", "unrelated").await;
    let unrelated_asset = upload_commit::complete(&state, unrelated, account_id)
        .await
        .unwrap()
        .asset_id;
    let unrelated_key: String =
        sqlx::query_scalar("SELECT commit_final_key FROM uploads WHERE id = ?")
            .bind(unrelated)
            .fetch_one(&pool)
            .await
            .unwrap();
    let unrelated_path = workspace.data().join(unrelated_key);
    sqlx::query("DELETE FROM assets WHERE id = ?")
        .bind(unrelated_asset)
        .execute(&pool)
        .await
        .unwrap();
    std::fs::remove_file(&unrelated_path).unwrap();
    std::fs::create_dir(&unrelated_path).unwrap();

    send(
        &app,
        json_request(
            Method::POST,
            format!("/v1/assets/{}/trash", target.asset_id),
            json!({}),
            Some(token),
            None,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        json_request(
            Method::DELETE,
            format!("/v1/assets/{}", target.asset_id),
            json!({}),
            Some(token),
            None,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(
        target_keys
            .iter()
            .all(|key| !workspace.data().join(key).exists())
    );
    assert!(unrelated_path.is_dir());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );

    std::fs::remove_dir(&unrelated_path).unwrap();
    std::fs::write(&unrelated_path, b"orphan").unwrap();
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!((report.orphan_blobs_removed, report.errors), (1, 0));
    assert!(!unrelated_path.exists());
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn periodic_orphan_reclamation_advances_past_failed_rows_and_page_boundaries() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let account_path = "blobs/reclaim-pages";
    let (account_id, _) = seed_account(&pool, account_path, "reclaim-pages").await;
    let mut tx = pool.begin().await.unwrap();
    for index in 1_u128..=257 {
        sqlx::query("INSERT INTO blobs (id,account_id,plaintext_size,stored_size,storage_path,part_manifest,content_blake3,storage_encoding,created_at) VALUES (?,?,0,0,?,'[]',?,'plain-v1',datetime('now'))")
            .bind(Uuid::from_u128(index))
            .bind(account_id)
            .bind(format!("{account_path}/{index}"))
            .bind(format!("{index:064x}"))
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let failed = workspace.data().join(account_path).join("1");
    let later = workspace.data().join(account_path).join("257");
    std::fs::create_dir_all(&failed).unwrap();
    std::fs::write(&later, b"").unwrap();
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!((report.orphan_blobs_removed, report.errors), (256, 1));
    let remaining: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM blobs WHERE account_id = ?")
        .bind(account_id)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, vec![Uuid::from_u128(1)]);
    assert!(failed.is_dir());
    assert!(!later.exists());
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn asset_reclamation_preserves_the_shared_path_of_a_pending_upload() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/shared-path", "shared-path").await;
    let content = b"two publications of one content path";
    let pending = seed_received_upload(&state, account_id, device_id, content, "pending").await;
    upload_commit::complete_with_failpoint(&state, pending, account_id, CommitFailpoint::Published)
        .await
        .expect_err("interrupt the first commit after publication and before metadata");

    let other = seed_received_upload(&state, account_id, device_id, content, "other").await;
    let committed = upload_commit::complete(&state, other, account_id)
        .await
        .expect("another upload commits metadata for the same physical path");
    let (object_key, distinct_ids): (String, bool) = sqlx::query_as(
        "SELECT b.storage_path, u.commit_blob_id <> b.id FROM uploads u JOIN blobs b \
         ON b.account_id = u.account_id AND b.storage_path = u.commit_final_key \
         WHERE u.id = ? AND u.commit_state = 'finalizing'",
    )
    .bind(pending)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(distinct_ids, "pending upload only pins the matching path");
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE id = ?")
        .bind(committed.asset_id)
        .execute(&pool)
        .await
        .unwrap();

    let status = library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(AuthContext {
            account_id,
            device_id,
            actor_kind: "device".into(),
            actor_id: device_id,
            credential_hash: vec![],
        }),
        crate::platform::server_http::ContractPath(committed.asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .expect("delete the committed asset without unlinking the pending upload's bytes");
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read(workspace.data().join(object_key)).unwrap(),
        content
    );
    let recovered = upload_commit::complete(&state, pending, account_id)
        .await
        .expect("the first upload can complete with the retained object");
    assert!(recovered.deduplicated);
    assert_ne!(recovered.asset_id, committed.asset_id);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn instance_deletion_preserves_pending_blob_reclamation() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) =
        seed_account(&pool, "blobs/delete-instance", "delete-instance").await;
    let content = b"pending blob reclamation";
    let upload_id =
        seed_received_upload(&state, account_id, device_id, content, "delete-instance").await;
    let committed = upload_commit::complete(&state, upload_id, account_id)
        .await
        .unwrap();
    let object_key: String =
        sqlx::query_scalar("SELECT storage_path FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let object_path = workspace.data().join(object_key);
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE id = ?")
        .bind(committed.asset_id)
        .execute(&pool)
        .await
        .unwrap();
    std::fs::remove_file(&object_path).unwrap();
    std::fs::create_dir(&object_path).unwrap();
    let status = library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(AuthContext {
            account_id,
            device_id,
            actor_kind: "device".into(),
            actor_id: device_id,
            credential_hash: vec![],
        }),
        crate::platform::server_http::ContractPath(committed.asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .expect("asset deletion remains durable while cleanup is pending");
    assert_eq!(status, StatusCode::ACCEPTED);
    admin::revoke_instance(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(device_id),
    )
    .await
    .expect("revoke instance");
    admin::remove_instance(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(device_id),
    )
    .await
    .expect("deleting a revoked device leaves its account and pending reclamation rows");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    std::fs::remove_dir(&object_path).unwrap();
    std::fs::write(&object_path, content).unwrap();
    let report = library::reclamation::reconcile_orphan_blobs(&state, Some(account_id))
        .await
        .unwrap();
    assert_eq!(report.removed, 1);
    assert!(!object_path.exists());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts WHERE id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn instance_revocation_retries_never_permanently_delete_accounts() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    {
        let (account_id, device_id) =
            seed_account(&pool, "blobs/retry-device", "retry-device").await;
        let error = admin::remove_instance(
            axum::extract::State(state.clone()),
            crate::platform::server_http::ContractPath(device_id),
        )
        .await
        .expect_err("permanent deletion must not implicitly revoke an active instance");
        assert_eq!(error.status, StatusCode::CONFLICT);
        for _ in 0..2 {
            assert_eq!(
                admin::revoke_instance(
                    axum::extract::State(state.clone()),
                    crate::platform::server_http::ContractPath(device_id),
                )
                .await
                .expect("revocation and its retry succeed without deleting history"),
                StatusCode::NO_CONTENT
            );
            let status: String = sqlx::query_scalar("SELECT status FROM devices WHERE id = ?")
                .bind(device_id)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(status, "revoked");
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts WHERE id = ?")
                    .bind(account_id)
                    .fetch_one(&pool)
                    .await
                    .unwrap(),
                1
            );
        }
        admin::remove_instance(
            axum::extract::State(state.clone()),
            crate::platform::server_http::ContractPath(device_id),
        )
        .await
        .expect("only a distinct permanent-delete action removes the device");
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts WHERE id = ?")
                .bind(account_id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
    }
    close_test_state(state, pool).await;
}
