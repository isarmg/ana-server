use super::*;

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

    let status = library::delete_asset_permanently(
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
    let status = library::delete_asset_permanently(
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
    let report = library::reconcile_orphan_blobs(&state, Some(account_id))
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
