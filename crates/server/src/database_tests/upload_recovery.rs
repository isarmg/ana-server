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

#[derive(sqlx::FromRow)]
struct UploadAtBoundary {
    commit_state: String,
    staged_key: Option<String>,
    final_key: String,
    blobs: i64,
    visible_resources: i64,
    linked_resources: i64,
    received_parts: i64,
}

impl UploadAtBoundary {
    async fn load(pool: &SqlitePool, upload_id: Uuid) -> Self {
        sqlx::query_as(
            r#"
            SELECT u.commit_state, u.commit_staged_key AS staged_key, u.commit_final_key AS final_key,
                (SELECT COUNT(*) FROM blobs b WHERE b.account_id = u.account_id AND b.id = u.commit_blob_id) AS blobs,
                (SELECT COUNT(*) FROM resources r WHERE r.asset_id = u.asset_id) AS visible_resources,
                (SELECT COUNT(*) FROM resources r WHERE r.id = u.commit_resource_id) AS linked_resources,
                (SELECT COUNT(*) FROM upload_parts p WHERE p.upload_id = u.id AND p.received_at IS NOT NULL) AS received_parts
            FROM uploads u WHERE u.id = ?
            "#,
        )
        .bind(upload_id)
        .fetch_one(pool)
        .await
        .expect("read upload receipt and referenced rows")
    }
}

#[tokio::test]
async fn upload_commit_recovers_every_durable_crash_boundary_after_restart() {
    use CommitFailpoint::{CommitStarted, Finalizing, MetadataCommitted, Published, StageFsync};

    for (boundary, phase, stage_exists, final_exists) in [
        (CommitStarted, "commit_started", false, false),
        (StageFsync, "commit_started", true, false),
        (Finalizing, "finalizing", true, false),
        (Published, "finalizing", false, true),
        (MetadataCommitted, "committed", false, true),
    ] {
        let workspace = TestWorkspace::new();
        let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
        let (account_id, device_id) = seed_account(&pool, "blobs/recovery", "recovery").await;
        let content = vec![91_u8; 128 * 1024 + 17];
        let upload_id =
            seed_received_upload(&state, account_id, device_id, &content, "restart").await;
        let part_file = workspace
            .data()
            .join(format!("uploads/{upload_id}/00000000.part"));
        let error = upload_commit::complete_with_failpoint(&state, upload_id, account_id, boundary)
            .await
            .expect_err("failpoint simulates process death");
        assert_eq!(
            error.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{boundary:?}"
        );
        assert!(part_file.is_file(), "{boundary:?}");
        let before = UploadAtBoundary::load(&pool, upload_id).await;
        assert_eq!(before.commit_state, phase, "{boundary:?}");
        let stage = workspace
            .data()
            .join(before.staged_key.expect("receipt allocates a stage"));
        let final_object = workspace.data().join(before.final_key);
        assert_eq!(stage.is_file(), stage_exists, "{boundary:?}");
        assert_eq!(final_object.is_file(), final_exists, "{boundary:?}");
        let expected_metadata = i64::from(boundary == MetadataCommitted);
        assert_eq!(before.visible_resources, expected_metadata, "{boundary:?}");
        assert_eq!(before.blobs, expected_metadata, "{boundary:?}");

        close_test_state(state, pool).await;
        let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
        let recovered = UploadAtBoundary::load(&pool, upload_id).await;
        assert_eq!(recovered.commit_state, "committed", "{boundary:?}");
        assert_eq!(
            (recovered.blobs, recovered.linked_resources),
            (1, 1),
            "{boundary:?}"
        );
        assert_eq!(recovered.staged_key, None, "{boundary:?}");
        assert!(!stage.exists(), "{boundary:?}");
        assert_eq!(
            std::fs::read(final_object).unwrap(),
            content,
            "{boundary:?}"
        );
        assert!(
            !part_file.exists(),
            "restart reclaims committed bytes at {boundary:?}"
        );
        assert_eq!(
            recovered.received_parts, 1,
            "restart keeps receipt at {boundary:?}"
        );
        close_test_state(state, pool).await;
    }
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
    // Rename consumes the stage. A new directory there still blocks orphan cleanup.
    assert!(!stage.exists());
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
async fn completion_rejects_a_simultaneous_retry_then_replays_the_receipt() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/concurrent", "concurrent").await;
    let upload_id =
        seed_received_upload(&state, account_id, device_id, b"retry me", "same-upload").await;
    let guard = state.storage.lock_upload_commit(upload_id).await.unwrap();
    let worker_state = state.clone();
    let first =
        tokio::spawn(
            async move { upload_commit::complete(&worker_state, upload_id, account_id).await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.completion_admission.try_acquire(device_id).is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first request holds the completion permit while waiting for its commit lock");
    let concurrent = upload_commit::complete(&state, upload_id, account_id)
        .await
        .expect_err("same device already has active completion work");
    assert_eq!(concurrent.status, StatusCode::TOO_MANY_REQUESTS);
    drop(guard);
    let outcome = first.await.unwrap().unwrap();
    let retry = upload_commit::complete(&state, upload_id, account_id)
        .await
        .unwrap();
    assert_eq!(outcome, retry);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn finalizing_rebuilds_when_neither_publication_name_survives() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/lost-stage", "lost-stage").await;
    let content = b"verified parts survive";
    let upload = seed_received_upload(&state, account, device, content, "lost-stage").await;
    upload_commit::complete_with_failpoint(&state, upload, account, CommitFailpoint::Finalizing)
        .await
        .unwrap_err();
    let before = UploadAtBoundary::load(&pool, upload).await;
    assert_eq!(before.commit_state, "finalizing");
    let stage = workspace.data().join(before.staged_key.unwrap());
    std::fs::remove_file(&stage).unwrap();
    // A second interruption left only an incomplete private assembly.
    let interrupted = stage.with_extension("assembling");
    std::fs::write(&interrupted, b"partial").unwrap();
    let final_object = workspace.data().join(before.final_key);
    assert!(!final_object.exists());
    close_test_state(state, pool).await;

    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    assert_eq!(
        UploadAtBoundary::load(&pool, upload).await.commit_state,
        "committed"
    );
    assert_eq!(std::fs::read(final_object).unwrap(), content);
    assert!(!interrupted.exists());
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn committed_recovery_keeps_parts_when_final_object_is_missing_or_corrupt() {
    for corrupt in [false, true] {
        let workspace = TestWorkspace::new();
        let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
        let (account, device) = seed_account(&pool, "blobs/keep-media", "keep-media").await;
        let content = b"preserve original";
        let upload = seed_received_upload(&state, account, device, content, "keep-media").await;
        upload_commit::complete_with_failpoint(
            &state,
            upload,
            account,
            CommitFailpoint::MetadataCommitted,
        )
        .await
        .unwrap_err();
        let before = UploadAtBoundary::load(&pool, upload).await;
        let object = workspace.data().join(before.final_key);
        let part = workspace
            .data()
            .join(format!("uploads/{upload}/00000000.part"));
        if corrupt {
            std::fs::write(&object, vec![b'x'; content.len()]).unwrap();
        } else {
            std::fs::remove_file(&object).unwrap();
        }
        let report = upload_commit::reconcile_all(&state).await.unwrap();
        assert_eq!(report.errors, 1);
        assert_eq!(std::fs::read(&part).unwrap(), content);
        let retained = UploadAtBoundary::load(&pool, upload).await;
        assert_eq!(retained.commit_state, "committed");
        assert_eq!(retained.staged_key, before.staged_key);
        std::fs::write(object, content).unwrap();
        assert_eq!(
            upload_commit::reconcile_all(&state).await.unwrap().errors,
            0
        );
        assert!(!part.exists());
        close_test_state(state, pool).await;
    }
}

#[tokio::test]
async fn transient_storage_obstacle_keeps_finalizing_upload_retriable() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/retry-io", "retry-io").await;
    let content = b"retry the complete object";
    let upload = seed_received_upload(&state, account, device, content, "retry-io").await;
    upload_commit::complete_with_failpoint(&state, upload, account, CommitFailpoint::Finalizing)
        .await
        .unwrap_err();
    let before = UploadAtBoundary::load(&pool, upload).await;
    let object = workspace.data().join(before.final_key);
    let parent = object.parent().unwrap();
    std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
    std::fs::write(parent, b"temporary obstruction").unwrap();
    assert!(
        upload_commit::complete(&state, upload, account)
            .await
            .is_err()
    );
    assert_eq!(
        UploadAtBoundary::load(&pool, upload).await.commit_state,
        "finalizing"
    );
    std::fs::remove_file(parent).unwrap();
    assert_eq!(
        upload_commit::reconcile_all(&state)
            .await
            .unwrap()
            .recovered,
        1
    );
    assert_eq!(std::fs::read(object).unwrap(), content);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn different_devices_can_publish_equal_staged_uploads_concurrently() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, first_device) = seed_account(&pool, "blobs/dedup-race", "dedup-race").await;
    let second_device = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO devices(id, account_id, name, platform, created_at) VALUES(?, ?, 'Second device', 'test', datetime('now'))",
    )
    .bind(second_device)
    .bind(account_id)
    .execute(&pool)
    .await
    .unwrap();
    let content = vec![91_u8; 256 * 1024 + 17];
    let mut uploads = Vec::new();
    for (device, source) in [(first_device, "first"), (second_device, "second")] {
        let id = seed_received_upload(&state, account_id, device, &content, source).await;
        upload_commit::complete_with_failpoint(&state, id, account_id, CommitFailpoint::StageFsync)
            .await
            .expect_err("leave each upload with a durable stage before publishing either");
        let staged = UploadAtBoundary::load(&pool, id).await;
        assert_eq!(staged.commit_state, "commit_started");
        assert!(workspace.data().join(staged.staged_key.unwrap()).is_file());
        assert!(!workspace.data().join(staged.final_key).exists());
        uploads.push(id);
    }
    let (one, two) = tokio::join!(
        upload_commit::complete(&state, uploads[0], account_id),
        upload_commit::complete(&state, uploads[1], account_id),
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_ne!(one.resource_id, two.resource_id);
    assert_ne!(one.deduplicated, two.deduplicated);
    let later = seed_received_upload(&state, account_id, first_device, &content, "third").await;
    let existing = upload_commit::complete(&state, later, account_id)
        .await
        .unwrap();
    assert!(existing.deduplicated);
    assert_ne!(existing.resource_id, one.resource_id);
    assert_ne!(existing.resource_id, two.resource_id);
    let (blobs, resources): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM blobs WHERE account_id = ?1), \
                (SELECT COUNT(*) FROM resources r JOIN assets a ON a.id = r.asset_id WHERE a.account_id = ?1)",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((blobs, resources), (1, 3));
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
