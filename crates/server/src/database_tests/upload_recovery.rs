use super::*;

#[tokio::test]
async fn corrupt_deduplicated_blob_does_not_create_or_rewrite_asset_metadata() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/corrupt-dedup", "corrupt-dedup").await;
    let bearer = "corrupt-dedup-device-token";
    sqlx::query("UPDATE devices SET token_hash = ? WHERE id = ?")
        .bind(sha2::Sha256::digest(bearer.as_bytes()).to_vec())
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    let content = b"original valid media";
    let upload_id =
        seed_received_upload(&state, account_id, device_id, content, "corrupt-dedup").await;
    let committed = upload_commit::complete(&state, upload_id, account_id)
        .await
        .unwrap();
    let request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let object_path: String = sqlx::query_scalar(
        "SELECT b.storage_path FROM blobs b JOIN resources r ON r.blob_id = b.id WHERE r.id = ?",
    )
    .bind(committed.resource_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    std::fs::write(workspace.data().join(object_path), b"corrupt  valid media")
        .expect("replace blob with same-size different content");
    assert_eq!(content.len(), b"corrupt  valid media".len());
    let app = test_router(state.clone()).await;

    let mut changed = request.clone();
    changed["source_created_at_ms"] = json!(2_i64);
    send(
        &app,
        json_request(
            Method::POST,
            "/v1/uploads",
            changed.clone(),
            Some(bearer),
            None,
        ),
        StatusCode::CONFLICT,
    )
    .await;
    let stored_date: i64 =
        sqlx::query_scalar("SELECT source_created_at_ms FROM assets WHERE id = ?")
            .bind(committed.asset_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_date, 1);

    changed["source_asset_id"] = json!("another-asset-with-bad-blob");
    send(
        &app,
        json_request(Method::POST, "/v1/uploads", changed, Some(bearer), None),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn upload_commit_recovers_every_durable_crash_boundary_after_restart() {
    let workspace = TestWorkspace::new();
    let (mut state, mut pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/recovery", "recovery").await;

    for (index, failpoint) in [
        CommitFailpoint::CommitStarted,
        CommitFailpoint::StageFsync,
        CommitFailpoint::Finalizing,
        CommitFailpoint::Published,
        CommitFailpoint::MetadataCommitted,
    ]
    .into_iter()
    .enumerate()
    {
        let content = format!("restart-safe-upload-{index}-{}", "x".repeat(128 * 1024));
        let upload_id = seed_received_upload(
            &state,
            account_id,
            device_id,
            content.as_bytes(),
            &format!("restart-{index}"),
        )
        .await;
        let part_file = workspace
            .data()
            .join(format!("uploads/{upload_id}/00000000.part"));
        let error =
            upload_commit::complete_with_failpoint(&state, upload_id, account_id, failpoint)
                .await
                .expect_err("failpoint simulates process death");
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(part_file.is_file());
        let resources_before: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM resources r JOIN uploads u ON u.asset_id = r.asset_id WHERE u.id = ?",
        )
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("count pre-recovery resources");
        let blobs_before: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM blobs b JOIN uploads u ON u.account_id = b.account_id AND u.commit_blob_id = b.id WHERE u.id = ?",
        )
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("count pre-recovery blobs");
        let expected_metadata = i64::from(failpoint == CommitFailpoint::MetadataCommitted);
        assert_eq!(
            resources_before, expected_metadata,
            "resource must appear exactly with the proven metadata transaction"
        );
        assert_eq!(
            blobs_before, expected_metadata,
            "quota-bearing blob must appear exactly with the proven metadata transaction"
        );
        close_test_state(state, pool).await;
        (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
        let commit_state: String =
            sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
                .bind(upload_id)
                .fetch_one(&pool)
                .await
                .expect("read recovered commit state");
        assert_eq!(commit_state, "committed");
        let counts: (i64, i64) = sqlx::query_as(
            r#"
            SELECT
                (SELECT COUNT(*) FROM blobs b JOIN uploads u ON u.commit_blob_id = b.id WHERE u.id = ?1),
                (SELECT COUNT(*) FROM resources r JOIN uploads u ON u.commit_resource_id = r.id WHERE u.id = ?1)
            "#,
        )
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("count recovered metadata");
        assert_eq!(counts, (1, 1));
        let (staged_key, final_key): (Option<String>, String) =
            sqlx::query_as("SELECT commit_staged_key, commit_final_key FROM uploads WHERE id = ?")
                .bind(upload_id)
                .fetch_one(&pool)
                .await
                .expect("read recovered object keys");
        if let Some(staged_key) = staged_key {
            assert!(!workspace.data().join(staged_key).exists());
        }
        assert!(workspace.data().join(final_key).is_file());
        assert!(!part_file.exists(), "restart reclaims committed bytes");
        let receipt_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM upload_parts WHERE upload_id = ? AND received_at IS NOT NULL",
        )
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(receipt_count, 1, "restart keeps the part receipt");
    }
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn committed_upload_replay_succeeds_while_stage_cleanup_is_blocked() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/stage-replay", "stage-replay").await;
    let upload =
        seed_received_upload(&state, account, device, b"committed bytes", "stage-replay").await;
    upload_commit::complete_with_failpoint(
        &state,
        upload,
        account,
        CommitFailpoint::MetadataCommitted,
    )
    .await
    .expect_err("stop immediately after committing metadata");
    let (staged_key, resource_id): (String, Uuid) =
        sqlx::query_as("SELECT commit_staged_key, commit_resource_id FROM uploads WHERE id = ?")
            .bind(upload)
            .fetch_one(&pool)
            .await
            .unwrap();
    let stage = workspace.data().join(&staged_key);
    // A directory at the stage path blocks unlink. The final object is separate.
    std::fs::remove_file(&stage).unwrap();
    std::fs::create_dir(&stage).unwrap();

    let replay = upload_commit::complete(&state, upload, account)
        .await
        .expect("stage cleanup must not block the verified receipt");
    assert_eq!(replay.resource_id, resource_id);
    assert_eq!(
        upload_commit::reconcile_all(&state).await.unwrap().errors,
        1
    );
    let read_stage_key = || {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT commit_staged_key FROM uploads WHERE id = ?",
        )
        .bind(upload)
        .fetch_one(&pool)
    };
    assert_eq!(read_stage_key().await.unwrap(), Some(staged_key));
    std::fs::remove_dir(stage).unwrap();
    assert_eq!(
        upload_commit::reconcile_all(&state).await.unwrap().errors,
        0
    );
    assert_eq!(read_stage_key().await.unwrap(), None);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn upload_commit_serializes_retries_and_deduplicates_concurrent_uploads() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/concurrent", "concurrent").await;
    let content = vec![91_u8; 256 * 1024 + 17];
    let upload_id =
        seed_received_upload(&state, account_id, device_id, &content, "same-upload").await;
    let first_state = state.clone();
    let second_state = state.clone();
    let (first, second) = tokio::join!(
        upload_commit::complete(&first_state, upload_id, account_id),
        upload_commit::complete(&second_state, upload_id, account_id),
    );
    let first = match first {
        Ok(value) => value,
        Err(error) => {
            assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
            upload_commit::complete(&state, upload_id, account_id)
                .await
                .unwrap()
        }
    };
    let second = match second {
        Ok(value) => value,
        Err(error) => {
            assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
            upload_commit::complete(&state, upload_id, account_id)
                .await
                .unwrap()
        }
    };
    assert_eq!(first.resource_id, second.resource_id);

    let upload_two =
        seed_received_upload(&state, account_id, device_id, &content, "same-content-two").await;
    let upload_three = seed_received_upload(
        &state,
        account_id,
        device_id,
        &content,
        "same-content-three",
    )
    .await;
    let state_two = state.clone();
    let state_three = state.clone();
    let (two, three) = tokio::join!(
        upload_commit::complete(&state_two, upload_two, account_id),
        upload_commit::complete(&state_three, upload_three, account_id),
    );
    if let Err(error) = two {
        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
        upload_commit::complete(&state, upload_two, account_id)
            .await
            .unwrap();
    }
    if let Err(error) = three {
        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
        upload_commit::complete(&state, upload_three, account_id)
            .await
            .unwrap();
    }
    let blob_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM blobs WHERE account_id = ? AND content_blake3 = ?",
    )
    .bind(account_id)
    .bind(blake3::hash(&content).to_hex().to_string())
    .fetch_one(&pool)
    .await
    .expect("count deduplicated blobs");
    let resource_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM resources WHERE asset_id IN (SELECT asset_id FROM uploads WHERE id IN (?1, ?2, ?3))",
    )
    .bind(upload_id)
    .bind(upload_two)
    .bind(upload_three)
    .fetch_one(&pool)
    .await
    .expect("count independently committed resources");
    assert_eq!(blob_count, 1);
    assert_eq!(resource_count, 3);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn committed_history_survives_resource_updates_and_is_not_a_recovery_scan() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/history", "history").await;

    let first_upload =
        seed_received_upload(&state, account_id, device_id, b"version-a", "history-a").await;
    let first = upload_commit::complete(&state, first_upload, account_id)
        .await
        .expect("commit first resource version");
    let (asset_id, mut first_request): (Uuid, Value) =
        sqlx::query_as("SELECT asset_id, request FROM uploads WHERE id = ?")
            .bind(first_upload)
            .fetch_one(&pool)
            .await
            .unwrap();

    let second_upload =
        seed_received_upload(&state, account_id, device_id, b"version-b", "history-b").await;
    let mut second_request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(second_upload)
        .fetch_one(&pool)
        .await
        .unwrap();
    second_request["source_asset_id"] = first_request["source_asset_id"].take();
    second_request["source_resource_id"] = first_request["source_resource_id"].take();
    let source_resource_id = second_request["source_resource_id"]
        .as_str()
        .unwrap()
        .to_owned();
    sqlx::query(
        "UPDATE uploads SET asset_id = ?, source_resource_id = ?, request = ? WHERE id = ?",
    )
    .bind(asset_id)
    .bind(source_resource_id)
    .bind(second_request)
    .bind(second_upload)
    .execute(&pool)
    .await
    .unwrap();

    let second = upload_commit::complete(&state, second_upload, account_id)
        .await
        .expect("commit replacement resource version");
    assert_eq!(first.resource_id, second.resource_id);
    let retried = upload_commit::complete(&state, first_upload, account_id)
        .await
        .expect("historical receipt remains independently verifiable");
    assert_eq!(retried.resource_id, first.resource_id);
    close_test_state(state, pool).await;
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;

    let first_object: String =
        sqlx::query_scalar("SELECT commit_final_key FROM uploads WHERE id = ?")
            .bind(first_upload)
            .fetch_one(&pool)
            .await
            .unwrap();
    std::fs::write(
        workspace.data().join(first_object),
        b"corrupt only for scan detection",
    )
    .unwrap();
    let report = upload_commit::reconcile_all(&state)
        .await
        .expect("crash recovery excludes terminal uploads");
    assert_eq!(report.recovered, 0);
    assert_eq!(report.marked_unknown, 0);
    let states: Vec<String> =
        sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id IN (?1, ?2) ORDER BY id")
            .bind(first_upload)
            .bind(second_upload)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(states, vec!["committed", "committed"]);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn late_older_upload_cannot_replace_a_newer_deduplicated_resource() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/ordered-dedup", "ordered-dedup").await;
    let bearer = "ordered-dedup-token";
    sqlx::query("UPDATE devices SET token_hash = ? WHERE id = ?")
        .bind(sha2::Sha256::digest(bearer.as_bytes()).to_vec())
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    // The newest content already exists under a different source resource.
    let existing =
        seed_received_upload(&state, account_id, device_id, b"newer", "dedup-source").await;
    upload_commit::complete(&state, existing, account_id)
        .await
        .unwrap();
    let older = seed_received_upload(&state, account_id, device_id, b"older", "dedup-target").await;
    let old_request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(older)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut newest_request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
        .bind(existing)
        .fetch_one(&pool)
        .await
        .unwrap();
    newest_request["source_asset_id"] = old_request["source_asset_id"].clone();
    newest_request["source_resource_id"] = old_request["source_resource_id"].clone();
    let app = test_router(state.clone()).await;
    let response = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/uploads",
                newest_request,
                Some(bearer),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(response["disposition"], "complete");
    let rejected = upload_commit::complete(&state, older, account_id)
        .await
        .expect_err("the newer deduplicated backup must supersede the old upload");
    assert_eq!(
        json_body(rejected.into_response()).await["code"],
        "upload_superseded"
    );
    let resource_id = Uuid::parse_str(response["resource_id"].as_str().unwrap()).unwrap();
    let visible_hash: String = sqlx::query_scalar(
        "SELECT b.content_blake3 FROM resources r JOIN blobs b ON b.id = r.blob_id WHERE r.id = ?",
    )
    .bind(resource_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(visible_hash, blake3::hash(b"newer").to_hex().to_string());
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn late_older_upload_cannot_replace_a_newer_committed_resource() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) =
        seed_account(&pool, "blobs/ordered-commits", "ordered-commits").await;
    let older = seed_received_upload(&state, account_id, device_id, b"older", "ordered-old").await;
    let pending =
        seed_received_upload(&state, account_id, device_id, b"older", "ordered-pending").await;
    let newer = seed_received_upload(&state, account_id, device_id, b"newer", "ordered-new").await;
    let (asset_id, old_request): (Uuid, Value) =
        sqlx::query_as("SELECT asset_id, request FROM uploads WHERE id = ?")
            .bind(older)
            .fetch_one(&pool)
            .await
            .unwrap();
    for upload_id in [pending, newer] {
        let mut request: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        request["source_asset_id"] = old_request["source_asset_id"].clone();
        request["source_resource_id"] = old_request["source_resource_id"].clone();
        sqlx::query(
            "UPDATE uploads SET asset_id = ?, source_resource_id = ?, request = ? WHERE id = ?",
        )
        .bind(asset_id)
        .bind(old_request["source_resource_id"].as_str().unwrap())
        .bind(request)
        .bind(upload_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    let unrelated =
        seed_received_upload(&state, account_id, device_id, b"unrelated", "unrelated").await;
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
    // Simulate a crash after deleting the asset but before reclaiming its blob.
    sqlx::query("DELETE FROM assets WHERE id = ?")
        .bind(unrelated_asset)
        .execute(&pool)
        .await
        .unwrap();
    let unrelated_path = workspace.data().join(unrelated_key);

    for upload_id in [older, pending] {
        upload_commit::complete_with_failpoint(
            &state,
            upload_id,
            account_id,
            CommitFailpoint::Finalizing,
        )
        .await
        .expect_err("stop before either receipt publishes the shared blob");
    }
    let claims: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT commit_blob_id, commit_final_key FROM uploads \
         WHERE id IN (?, ?) AND commit_state = 'finalizing' ORDER BY rowid",
    )
    .bind(older)
    .bind(pending)
    .fetch_all(&pool)
    .await
    .unwrap();
    let [(older_blob, final_key), (pending_blob, pending_key)] = claims.as_slice() else {
        panic!("expected two pending receipts");
    };
    assert_ne!(older_blob, pending_blob);
    assert_eq!(final_key, pending_key);
    let old_object = workspace.data().join(final_key);

    let newest = upload_commit::complete(&state, newer, account_id)
        .await
        .expect("newer upload commits first");
    let rejected = upload_commit::complete(&state, older, account_id)
        .await
        .expect_err("older upload must be superseded");
    assert_eq!(rejected.status, StatusCode::CONFLICT);
    assert!(rejected.message().contains("superseded"));
    assert_eq!(
        json_body(rejected.into_response()).await["code"],
        "upload_superseded"
    );
    let retry = upload_commit::complete(&state, older, account_id)
        .await
        .expect_err("retry keeps the terminal superseded outcome");
    assert_eq!(
        json_body(retry.into_response()).await["code"],
        "upload_superseded"
    );
    let installed_blob: Uuid =
        sqlx::query_scalar("SELECT id FROM blobs WHERE account_id = ? AND storage_path = ?")
            .bind(account_id)
            .bind(final_key)
            .fetch_one(&pool)
            .await
            .expect("the other pending receipt pins this path even with a different blob ID");
    assert_eq!(installed_blob, *older_blob);
    assert_eq!(std::fs::read(&old_object).unwrap(), b"older");
    let rejected = upload_commit::complete(&state, pending, account_id)
        .await
        .expect_err("the second older receipt must also be superseded");
    assert_eq!(
        json_body(rejected.into_response()).await["code"],
        "upload_superseded"
    );
    assert!(
        !old_object.exists(),
        "unpinning must reclaim the installed blob, which has a different ID than the last receipt"
    );
    assert_eq!(std::fs::read(&unrelated_path).unwrap(), b"unrelated");
    let visible_hash: String = sqlx::query_scalar(
        "SELECT b.content_blake3 FROM resources r JOIN blobs b ON b.id = r.blob_id WHERE r.id = ?",
    )
    .bind(newest.resource_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(visible_hash, blake3::hash(b"newer").to_hex().to_string());
    let states: Vec<String> =
        sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id IN (?, ?, ?) ORDER BY rowid")
            .bind(older)
            .bind(pending)
            .bind(newer)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(states, ["failed", "failed", "committed"]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        2,
        "superseded upload cleanup should leave the unrelated orphan and the visible version"
    );
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!(report.orphan_blobs_removed, 1);
    assert!(
        !unrelated_path.exists(),
        "periodic reconciliation still reclaims unrelated orphans"
    );
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn reconciler_never_accepts_same_size_different_content() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/conflict", "conflict").await;
    let expected = vec![17_u8; 128 * 1024 + 9];
    let conflicting = vec![23_u8; expected.len()];
    let upload_id =
        seed_received_upload(&state, account_id, device_id, &expected, "hash-conflict").await;
    upload_commit::complete_with_failpoint(
        &state,
        upload_id,
        account_id,
        CommitFailpoint::Finalizing,
    )
    .await
    .expect_err("stop before publication");
    let final_key: String = sqlx::query_scalar("SELECT commit_final_key FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("read final key");
    let final_path = workspace.data().join(&final_key);
    std::fs::create_dir_all(final_path.parent().expect("final parent"))
        .expect("create conflicting final parent");
    std::fs::write(&final_path, &conflicting).expect("write conflicting final blob");

    close_test_state(state, pool).await;
    let (restarted, restarted_pool) = test_state(&workspace.database(), &workspace.data()).await;
    let commit_state: String = sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&restarted_pool)
        .await
        .expect("read conflicted commit state");
    assert_eq!(commit_state, "unknown");
    let metadata_counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM blobs WHERE account_id = ?1), (SELECT COUNT(*) FROM resources r JOIN uploads u ON u.asset_id = r.asset_id WHERE u.id = ?2)",
    )
    .bind(account_id)
    .bind(upload_id)
    .fetch_one(&restarted_pool)
    .await
    .expect("count conflicted metadata");
    assert_eq!(metadata_counts, (0, 0));
    assert_eq!(
        std::fs::read(final_path).expect("read preserved conflict"),
        conflicting
    );
    close_test_state(restarted, restarted_pool).await;
}
