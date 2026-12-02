use super::*;

#[tokio::test]
async fn periodic_reconciliation_continues_after_a_failed_phase() {
    use std::time::Duration;

    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    seed_account(&pool, "blobs/periodic-recovery", "periodic-recovery").await;
    let uploads = workspace.data().join("uploads");
    let unavailable = workspace.data().join("uploads-unavailable");
    std::fs::rename(&uploads, &unavailable).unwrap();
    let orphan_upload_directory = unavailable.join(Uuid::new_v4().to_string());
    std::fs::create_dir(&orphan_upload_directory).unwrap();
    let part_name = "00000000.part";
    std::fs::write(orphan_upload_directory.join(part_name), b"orphan part").unwrap();
    let keys = state
        .storage
        .commit_keys("blobs/periodic-recovery", Uuid::new_v4(), &"a".repeat(64))
        .unwrap();
    let stage = workspace.data().join(keys.staged);
    std::fs::create_dir_all(stage.parent().unwrap()).unwrap();
    std::fs::write(&stage, b"orphan stage").unwrap();

    let (shutdown, receiver) = tokio::sync::watch::channel(false);
    let worker_state = state.clone();
    let worker = tokio::spawn(async move {
        upload_commit::reconcile_periodically(&worker_state, receiver, Duration::from_millis(20))
            .await;
    });
    let wait_for_removal = |path: PathBuf| async move {
        tokio::time::timeout(Duration::from_secs(5), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("reconciliation did not remove {}", path.display()));
    };
    wait_for_removal(stage).await;
    assert!(!worker.is_finished());
    assert!(orphan_upload_directory.join(part_name).is_file());

    let part = uploads
        .join(orphan_upload_directory.file_name().unwrap())
        .join(part_name);
    std::fs::rename(&unavailable, &uploads).unwrap();
    wait_for_removal(part).await;

    shutdown.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap();
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn startup_cleans_abandoned_part_temporaries_without_touching_live_upload_data() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/startup-parts", "startup-parts").await;
    let upload = seed_received_upload(&state, account, device, b"received", "startup-parts").await;
    drop(state.storage.lock_upload_commit(upload).await.unwrap());
    let directory = workspace.data().join("uploads").join(upload.to_string());
    let abandoned = directory.join(format!(".00000000.{}.tmp", Uuid::new_v4()));
    let unrelated = directory.join(".00000000.unrelated.tmp");
    let link = directory.join(format!(".00000000.{}.tmp", Uuid::new_v4()));
    let link_target = workspace.root.join("outside-data");
    std::fs::write(&abandoned, b"interrupted request body").unwrap();
    std::fs::write(&unrelated, b"unrecognized filename").unwrap();
    std::fs::write(&link_target, b"untouched").unwrap();
    std::os::unix::fs::symlink(&link_target, &link).unwrap();

    upload_commit::reconcile_all(&state).await.unwrap();
    assert!(
        abandoned.is_file(),
        "ordinary reconciliation can run during a live PUT"
    );
    let lock = crate::runtime_lock::RuntimeLock::acquire(&workspace.database(), &workspace.data())
        .unwrap();
    crate::startup::reconcile_at_startup(&state, &lock)
        .await
        .unwrap();
    assert!(!abandoned.exists());
    assert!(unrelated.is_file());
    assert!(link.is_symlink());
    assert_eq!(std::fs::read(link_target).unwrap(), b"untouched");
    assert!(directory.join("00000000.part").is_file());
    assert!(directory.join("commit.lock").is_file());
    upload_commit::complete(&state, upload, account)
        .await
        .unwrap();
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn terminal_uploads_reclaim_parts_and_unknown_uploads_keep_their_evidence() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/terminal-parts", "terminal-parts").await;
    let part = |upload: Uuid| {
        workspace
            .data()
            .join(format!("uploads/{upload}/00000000.part"))
    };
    let failed = seed_received_upload(&state, account, device, b"expected", "corrupt-part").await;
    std::fs::write(part(failed), b"modified").unwrap();
    let error = upload_commit::complete(&state, failed, account)
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert!(!part(failed).exists());

    let unknown = seed_received_upload(&state, account, device, b"expected", "unknown-part").await;
    upload_commit::complete_with_failpoint(&state, unknown, account, CommitFailpoint::Published)
        .await
        .unwrap_err();
    let final_key: String = sqlx::query_scalar("SELECT commit_final_key FROM uploads WHERE id=?")
        .bind(unknown)
        .fetch_one(&pool)
        .await
        .unwrap();
    std::fs::write(workspace.data().join(final_key), b"modified").unwrap();
    let error = upload_commit::complete(&state, unknown, account)
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);

    let token = "terminal-parts-token";
    operation_token(&pool, device, token).await;
    let app = test_router(state.clone()).await;
    let older = Uuid::new_v4();
    let original = b"older bytes";
    send(
        &app,
        operation_request(older, operation_manifest(original), token),
        StatusCode::OK,
    )
    .await;
    let midpoint = original.len() / 2;
    operation_part(&app, older, 0, &original[..midpoint], token).await;
    operation_part(&app, older, 1, &original[midpoint..], token).await;
    operation_upload(&app, Uuid::new_v4(), b"newer bytes", token).await;
    let error = upload_commit::complete(&state, older, account)
        .await
        .unwrap_err();
    assert_eq!(
        json_body(error.into_response()).await["code"],
        "upload_superseded"
    );
    assert!(!part(older).exists());

    // Simulate a crash immediately after persisting the terminal receipts.
    std::fs::write(part(failed), b"residual failed bytes").unwrap();
    std::fs::write(part(older), b"residual superseded bytes").unwrap();
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!((report.upload_parts_removed, report.errors), (2, 0));
    assert!(!part(failed).exists());
    assert!(!part(older).exists());
    assert_eq!(std::fs::read(part(unknown)).unwrap(), b"expected");
    let status = get_json(&app, format!("/v1/uploads/{unknown}"), token).await;
    assert_eq!(status["state"], "unknown");
    let error = upload_commit::complete(&state, older, account)
        .await
        .unwrap_err();
    assert_eq!(
        json_body(error.into_response()).await["code"],
        "upload_superseded"
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn committed_part_cleanup_does_not_republish_a_late_put() {
    use std::{io, time::Duration};
    use tokio::sync::oneshot;

    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/late-part", "late-part").await;
    let token = "token-late-part";
    operation_token(&pool, device, token).await;
    let content = b"already received";
    let upload = seed_received_upload(&state, account, device, content, "late-part").await;
    let app = test_router(state.clone()).await;
    let directory = workspace.data().join(format!("uploads/{upload}"));
    let part = directory.join("00000000.part");

    let request = |body| {
        authorized_request(
            Method::PUT,
            format!("/v1/uploads/{upload}/parts/0"),
            token,
            body,
        )
    };
    let (started, receiving) = oneshot::channel();
    let (resume, delayed_body) = oneshot::channel();
    let body = Body::from_stream(futures_util::stream::once(async move {
        started.send(()).unwrap();
        delayed_body.await.unwrap();
        Ok::<_, io::Error>(axum::body::Bytes::from_static(content))
    }));
    let put = tokio::spawn(app.clone().oneshot(request(body)));
    tokio::time::timeout(Duration::from_secs(5), receiving)
        .await
        .expect("retry starts streaming")
        .unwrap();
    assert!(part.is_file());

    let committed = tokio::time::timeout(
        Duration::from_secs(5),
        upload_commit::complete(&state, upload, account),
    )
    .await
    .expect("commit does not wait for the retry's incoming body")
    .unwrap();
    assert!(!part.exists(), "commit reclaims numbered parts");
    resume.send(()).unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), put)
        .await
        .expect("late PUT returns after its body resumes")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        !part.exists(),
        "late PUT must not republish a committed part"
    );

    send(&app, request(Body::empty()), StatusCode::NO_CONTENT).await;
    let response = get_json(&app, format!("/v1/uploads/{upload}"), token).await;
    assert_eq!(response["state"], "committed");
    assert_eq!(response["missing_parts"], json!([]));
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
    assert!(directory.join("commit.lock").is_file());
    assert_eq!(
        upload_commit::complete(&state, upload, account)
            .await
            .unwrap(),
        committed
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn metrics_count_uploads_by_commit_phase() {
    let workspace = TestWorkspace::new();
    let (mut state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    std::sync::Arc::make_mut(&mut state.config).metrics_token = Some("test-metrics-token".into());
    let (account, device) = seed_account(&pool, "blobs/phase-metrics", "phase-metrics").await;
    for phase in [
        "receiving",
        "commit_started",
        "finalizing",
        "failed",
        "unknown",
    ] {
        let upload = seed_received_upload(&state, account, device, phase.as_bytes(), phase).await;
        sqlx::query("UPDATE uploads SET commit_state = ? WHERE id = ?")
            .bind(phase)
            .bind(upload)
            .execute(&pool)
            .await
            .unwrap();
    }
    let app = test_router(state.clone()).await;
    let response = send(
        &app,
        authorized_request(Method::GET, "/metrics", "test-metrics-token", Body::empty()),
        StatusCode::OK,
    )
    .await;
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .lines()
            .any(|line| line == "ana_server_active_uploads 3")
    );
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn published_upload_retries_after_real_metadata_transaction_failure() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/sql-failure", "sql-failure").await;
    // Fail at each publication step. A failure in the audit insert must also
    // roll back the preceding asset and change-feed writes.
    for (index, trigger) in [
        "CREATE TRIGGER reject_commit BEFORE INSERT ON resources BEGIN SELECT RAISE(ABORT, 'test metadata unavailable'); END",
        "CREATE TRIGGER reject_commit BEFORE UPDATE OF commit_state ON uploads WHEN NEW.commit_state = 'committed' BEGIN SELECT RAISE(ABORT, 'test metadata unavailable'); END",
        "CREATE TRIGGER reject_commit BEFORE INSERT ON audit_events WHEN NEW.action = 'upload.commit' BEGIN SELECT RAISE(ABORT, 'test audit unavailable'); END",
    ].into_iter().enumerate() {
        let content = format!("published-but-not-indexed-{index}");
        let upload = seed_received_upload(&state, account, device, content.as_bytes(), &format!("sql-{index}")).await;
        let tables = ["resources", "blobs", "account_changes", "audit_events"];
        let before = table_counts(&pool, &tables).await;
        sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(&pool).await.unwrap();
        let error = upload_commit::complete(&state, upload, account).await.unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        let (status, final_key): (String, String) = sqlx::query_as("SELECT commit_state, commit_final_key FROM uploads WHERE id = ?")
            .bind(upload).fetch_one(&pool).await.unwrap();
        assert_eq!(status, "finalizing");
        assert_eq!(std::fs::read(workspace.data().join(&final_key)).unwrap(), content.as_bytes());
        let counts: (i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM resources r JOIN uploads u ON r.asset_id=u.asset_id WHERE u.id=?1), (SELECT COUNT(*) FROM blobs b JOIN uploads u ON b.id=u.commit_blob_id WHERE u.id=?1)")
            .bind(upload).fetch_one(&pool).await.unwrap();
        assert_eq!(counts, (0, 0));
        assert_eq!(table_counts(&pool, &tables).await, before);
        sqlx::query("DROP TRIGGER reject_commit").execute(&pool).await.unwrap();
        let committed = upload_commit::complete(&state, upload, account).await.unwrap();
        assert_eq!(upload_commit::complete(&state, upload, account).await.unwrap(), committed);
        let commits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action='upload.commit' AND entity_id=?")
            .bind(committed.resource_id).fetch_one(&pool).await.unwrap();
        assert_eq!(commits, 1);
        let resources: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM resources WHERE asset_id=?")
            .bind(committed.asset_id).fetch_one(&pool).await.unwrap();
        assert_eq!(resources, 1);
    }
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn cancelled_complete_finishes_and_repeated_complete_preserves_receipt() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/cancel-complete", "cancel-complete").await;
    let upload = seed_received_upload(
        &state,
        account,
        device,
        b"request disconnected",
        "cancel-complete",
    )
    .await;
    let guard = state.storage.lock_upload_commit(upload).await.unwrap();
    let caller_state = state.clone();
    let caller =
        tokio::spawn(async move { upload_commit::complete(&caller_state, upload, account).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match state.completion_admission.try_acquire(device) {
                Ok(permit) => drop(permit),
                Err(_) => break,
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("completion acquired its owned work permit");
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    drop(guard);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id=?")
                .bind(upload)
                .fetch_one(&pool)
                .await
                .unwrap();
            if status == "committed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("detached completion survives request cancellation");
    // Wait for cleanup to release admission before imitating a later retry.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(permit) = state.completion_admission.try_acquire(device) {
                drop(permit);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let first = upload_commit::complete(&state, upload, account)
        .await
        .unwrap();
    assert_eq!(
        upload_commit::complete(&state, upload, account)
            .await
            .unwrap(),
        first
    );
    close_test_state(state, pool).await;
}

fn operation_request(operation: Uuid, manifest: Value, token: &str) -> Request<Body> {
    let mut request = json_request(Method::POST, "/v1/uploads", manifest, Some(token), None);
    request
        .headers_mut()
        .insert("x-upload-operation", operation.to_string().parse().unwrap());
    request
}

fn operation_manifest(bytes: &[u8]) -> Value {
    let hash = blake3::hash(bytes).to_hex().to_string();
    let midpoint = bytes.len() / 2;
    json!({"source_asset_id":"retry-photo","source_resource_id":"original",
        "media_kind":"photo","role":"primary","filename":"photo.jpg",
        "mime_type":"image/jpeg","source_created_at_ms":1,"storage_encoding":"plain-v1",
        "content_size":bytes.len(),"content_blake3":hash,"metadata":null,
        "parts":[{"index":0,"size":midpoint,"blake3":blake3::hash(&bytes[..midpoint]).to_hex().to_string()},
                 {"index":1,"size":bytes.len()-midpoint,"blake3":blake3::hash(&bytes[midpoint..]).to_hex().to_string()}]})
}

#[tokio::test]
async fn upload_metadata_becomes_visible_with_its_commit() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (_, device) = seed_account(&pool, "blobs/metadata-order", "metadata-order").await;
    let token = "metadata-order-token";
    operation_token(&pool, device, token).await;
    let app = test_router(state.clone()).await;

    operation_upload(&app, Uuid::new_v4(), b"original bytes", token).await;
    let before = get_json(&app, "/v1/timeline", token).await;
    let sync_head = get_json(&app, "/v1/sync/head", token).await;
    let replacement = Uuid::new_v4();
    let bytes = b"replacement bytes";
    let mut manifest = operation_manifest(bytes);
    manifest["media_kind"] = json!("video");
    manifest["source_created_at_ms"] = json!(2);
    send(
        &app,
        operation_request(replacement, manifest.clone(), token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(get_json(&app, "/v1/timeline", token).await, before);
    assert_eq!(get_json(&app, "/v1/sync/head", token).await, sync_head);

    let midpoint = bytes.len() / 2;
    operation_part(&app, replacement, 0, &bytes[..midpoint], token).await;
    operation_part(&app, replacement, 1, &bytes[midpoint..], token).await;
    operation_complete(&app, replacement, token).await;
    let after = get_json(&app, "/v1/timeline", token).await;
    assert_eq!(after["items"][0]["media_kind"], "video");
    assert_eq!(after["items"][0]["source_created_at_ms"], 2);
    assert_ne!(get_json(&app, "/v1/sync/head", token).await, sync_head);

    let older_pending = Uuid::new_v4();
    let older_bytes = b"older pending bytes";
    let mut older_manifest = operation_manifest(older_bytes);
    older_manifest["source_resource_id"] = json!("older");
    send(
        &app,
        operation_request(older_pending, older_manifest, token),
        StatusCode::OK,
    )
    .await;

    // A newer deduplicated resource publishes metadata before the older upload finishes.
    manifest["source_resource_id"] = json!("secondary");
    manifest["source_created_at_ms"] = json!(3);
    let deduplicated = json_body(
        send(
            &app,
            operation_request(Uuid::new_v4(), manifest, token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(deduplicated["disposition"], "complete");
    let midpoint = older_bytes.len() / 2;
    operation_part(&app, older_pending, 0, &older_bytes[..midpoint], token).await;
    operation_part(&app, older_pending, 1, &older_bytes[midpoint..], token).await;
    operation_complete(&app, older_pending, token).await;
    let after = get_json(&app, "/v1/timeline", token).await;
    assert_eq!(after["items"][0]["media_kind"], "video");
    assert_eq!(after["items"][0]["source_created_at_ms"], 3);
    assert_eq!(after["items"][0]["resources"].as_array().unwrap().len(), 3);

    drop(app);
    close_test_state(state, pool).await;
}

async fn operation_token(pool: &SqlitePool, device: Uuid, token: &str) {
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(pool)
        .await
        .unwrap();
}

async fn operation_part(app: &Router, operation: Uuid, index: u32, bytes: &[u8], token: &str) {
    let request = Request::builder()
        .method(Method::PUT)
        .uri(format!("/v1/uploads/{operation}/parts/{index}"))
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::from(bytes.to_vec()))
        .unwrap();
    send(app, request, StatusCode::NO_CONTENT).await;
}

async fn operation_complete(app: &Router, operation: Uuid, token: &str) -> Value {
    json_body(
        send(
            app,
            json_request(
                Method::POST,
                format!("/v1/uploads/{operation}/complete"),
                json!({}),
                Some(token),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await
}

async fn operation_upload(app: &Router, operation: Uuid, bytes: &[u8], token: &str) -> Value {
    let created = json_body(
        send(
            app,
            operation_request(operation, operation_manifest(bytes), token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    if created["disposition"] == "complete" {
        return created;
    }
    assert_eq!(created["upload_id"], operation.to_string());
    let midpoint = bytes.len() / 2;
    operation_part(app, operation, 0, &bytes[..midpoint], token).await;
    operation_part(app, operation, 1, &bytes[midpoint..], token).await;
    operation_complete(app, operation, token).await
}

#[tokio::test]
async fn retries_cannot_restore_old_bytes_but_new_operations_can_revert_and_update_metadata() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (_, device) = seed_account(&pool, "blobs/operation-order", "operation-order").await;
    let token = "operation-order-token";
    operation_token(&pool, device, token).await;
    let app = test_router(state.clone()).await;
    let old_operation = Uuid::new_v4();
    let old = operation_manifest(b"old bytes");
    operation_upload(&app, old_operation, b"old bytes", token).await;
    let original = get_json(&app, "/v1/timeline", token).await;
    let newer = operation_upload(&app, Uuid::new_v4(), b"new bytes", token).await;
    let refreshed = get_json(&app, "/v1/timeline", token).await;
    let original = &original["items"][0]["resources"][0];
    let refreshed = &refreshed["items"][0]["resources"][0];
    assert_eq!(original["resource_id"], refreshed["resource_id"]);
    assert_eq!(original["content_size"], refreshed["content_size"]);
    assert_eq!(original["content_blake3"], old["content_blake3"]);
    assert_eq!(
        refreshed["content_blake3"],
        operation_manifest(b"new bytes")["content_blake3"]
    );
    let rejected = json_body(
        send(
            &app,
            operation_request(old_operation, old.clone(), token),
            StatusCode::CONFLICT,
        )
        .await,
    )
    .await;
    assert_eq!(rejected["code"], "upload_superseded");
    let rejected = json_body(
        send(
            &app,
            empty_action_request(
                Method::POST,
                format!("/v1/uploads/{old_operation}/complete"),
                token,
            ),
            StatusCode::CONFLICT,
        )
        .await,
    )
    .await;
    assert_eq!(rejected["code"], "upload_superseded");
    let visible = get_json(
        &app,
        &format!("/v1/resources/{}", newer["resource_id"].as_str().unwrap()),
        token,
    )
    .await;
    assert_eq!(
        visible["content_blake3"],
        operation_manifest(b"new bytes")["content_blake3"]
    );
    // A real user edit back to A has a new preparation identity and is allowed.
    let reverted = operation_upload(&app, Uuid::new_v4(), b"old bytes", token).await;
    assert_eq!(reverted["disposition"], "complete");
    let visible = get_json(
        &app,
        &format!(
            "/v1/resources/{}",
            reverted["resource_id"].as_str().unwrap()
        ),
        token,
    )
    .await;
    assert_eq!(visible["content_blake3"], old["content_blake3"]);
    let metadata_operation = Uuid::new_v4();
    let mut metadata = old.clone();
    metadata["filename"] = json!("renamed.jpg");
    metadata["metadata"] = json!({"caption":"updated"});
    let updated = json_body(
        send(
            &app,
            operation_request(metadata_operation, metadata.clone(), token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let visible = get_json(
        &app,
        &format!("/v1/resources/{}", updated["resource_id"].as_str().unwrap()),
        token,
    )
    .await;
    assert_eq!(visible["filename"], "renamed.jpg");
    assert_eq!(visible["metadata"], metadata["metadata"]);
    send(
        &app,
        operation_request(metadata_operation, old, token),
        StatusCode::CONFLICT,
    )
    .await;
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn create_operation_resumes_parts_after_restart_and_replays_committed_and_dedup_receipts() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (_, device) = seed_account(&pool, "blobs/operation-restart", "operation-restart").await;
    let token = "operation-restart-token";
    operation_token(&pool, device, token).await;
    let app = test_router(state.clone()).await;
    let operation = Uuid::new_v4();
    let bytes = b"restart bytes";
    let manifest = operation_manifest(bytes);
    let mut uppercase = manifest.clone();
    uppercase["content_blake3"] = json!(
        manifest["content_blake3"]
            .as_str()
            .unwrap()
            .to_ascii_uppercase()
    );
    for part in uppercase["parts"].as_array_mut().unwrap() {
        part["blake3"] = json!(part["blake3"].as_str().unwrap().to_ascii_uppercase());
    }
    let first = json_body(
        send(
            &app,
            operation_request(operation, uppercase, token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(first["missing_parts"], json!([0, 1]));
    operation_part(&app, operation, 0, &bytes[..bytes.len() / 2], token).await;
    drop(app);
    close_test_state(state, pool).await;
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state.clone()).await;
    let resumed = json_body(
        send(
            &app,
            operation_request(operation, manifest.clone(), token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(resumed["upload_id"], operation.to_string());
    assert_eq!(resumed["missing_parts"], json!([1]));
    operation_part(&app, operation, 1, &bytes[bytes.len() / 2..], token).await;
    let completed = operation_complete(&app, operation, token).await;
    let resource_id = completed["resource_id"].as_str().unwrap();
    let resource = get_json(&app, &format!("/v1/resources/{resource_id}"), token).await;
    assert_eq!(resource["parts"], manifest["parts"]);
    assert_eq!(
        get_json(&app, "/v1/resources", token).await,
        json!([resource])
    );
    let replay = json_body(
        send(
            &app,
            operation_request(operation, manifest.clone(), token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(replay["disposition"], "complete");
    assert_eq!(replay["resource_id"], completed["resource_id"]);
    // A deduplicated first response can also be lost. Concurrent retries must
    // share one durable operation rather than appending duplicate receipts.
    let dedup = Uuid::new_v4();
    sqlx::query(
        "CREATE TRIGGER reject_dedup BEFORE INSERT ON audit_events WHEN NEW.action = 'resource.deduplicate' BEGIN SELECT RAISE(ABORT, 'test audit unavailable'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let tables = [
        "uploads",
        "upload_parts",
        "resources",
        "blobs",
        "account_changes",
        "audit_events",
    ];
    let before = table_counts(&pool, &tables).await;
    send(
        &app,
        operation_request(dedup, manifest.clone(), token),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert_eq!(table_counts(&pool, &tables).await, before);
    sqlx::query("DROP TRIGGER reject_dedup")
        .execute(&pool)
        .await
        .unwrap();
    let (one, two) = tokio::join!(
        send(
            &app,
            operation_request(dedup, manifest.clone(), token),
            StatusCode::OK
        ),
        send(
            &app,
            operation_request(dedup, manifest.clone(), token),
            StatusCode::OK
        )
    );
    assert_eq!(json_body(one).await, json_body(two).await);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM uploads WHERE id=?")
        .bind(dedup)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action='resource.deduplicate'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_count, 1);
    #[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
    struct PublishedProof {
        asset_id: Uuid,
        commit_blob_id: Uuid,
        commit_resource_id: Uuid,
        commit_account_path: String,
        commit_final_key: String,
        commit_expected_size: i64,
        commit_expected_blake3: String,
    }
    let proof = async |id| {
        sqlx::query_as::<_, PublishedProof>(
            "SELECT asset_id, commit_blob_id, commit_resource_id, commit_account_path, \
                    commit_final_key, commit_expected_size, commit_expected_blake3 \
             FROM uploads WHERE id=? AND state='complete' AND commit_state='committed' AND completed_at IS NOT NULL",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(proof(operation).await, proof(dedup).await);
    let part_and_origin = async |id| {
        sqlx::query_as::<_, (bool, i64)>(
            "SELECT commit_deduplicated, (SELECT COUNT(*) FROM upload_parts WHERE upload_id=?1) FROM uploads WHERE id=?1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(part_and_origin(operation).await, (false, 2));
    assert_eq!(part_and_origin(dedup).await, (true, 0));
    let audit: Vec<(String, String, Option<Uuid>)> =
        sqlx::query_as("SELECT action, actor_kind, actor_id FROM audit_events ORDER BY sequence")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audit,
        [
            ("upload.commit".into(), "system".into(), None),
            ("resource.deduplicate".into(), "device".into(), Some(device)),
        ]
    );
    drop(app);
    close_test_state(state, pool).await;
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state.clone()).await;
    let replay = json_body(
        send(
            &app,
            operation_request(dedup, manifest, token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(replay["resource_id"], completed["resource_id"]);
    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action='resource.deduplicate'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_count, 1);
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn create_operation_validates_identity_scope_and_does_not_coalesce_new_generations() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (_, device) = seed_account(&pool, "blobs/operation-scope", "operation-scope").await;
    let (_, foreign_device) =
        seed_account(&pool, "blobs/foreign-operation", "foreign-operation").await;
    operation_token(&pool, device, "operation-owner").await;
    operation_token(&pool, foreign_device, "operation-foreign").await;
    let app = test_router(state.clone()).await;
    let manifest = operation_manifest(b"same bytes");
    for header in [
        None,
        Some("not-a-uuid"),
        Some("00000000-0000-0000-0000-000000000000"),
    ] {
        let mut request = json_request(
            Method::POST,
            "/v1/uploads",
            manifest.clone(),
            Some("operation-owner"),
            None,
        );
        request.headers_mut().remove("x-upload-operation");
        if let Some(header) = header {
            request
                .headers_mut()
                .insert("x-upload-operation", header.parse().unwrap());
        }
        send(&app, request, StatusCode::BAD_REQUEST).await;
    }
    let first = Uuid::new_v4();
    let (one, two) = tokio::join!(
        send(
            &app,
            operation_request(first, manifest.clone(), "operation-owner"),
            StatusCode::OK
        ),
        send(
            &app,
            operation_request(first, manifest.clone(), "operation-owner"),
            StatusCode::OK
        )
    );
    assert_eq!(json_body(one).await, json_body(two).await);
    send(
        &app,
        operation_request(first, manifest.clone(), "operation-foreign"),
        StatusCode::CONFLICT,
    )
    .await;
    let second = Uuid::new_v4();
    let mut changed = manifest.clone();
    changed["filename"] = json!("new metadata.jpg");
    let new = json_body(
        send(
            &app,
            operation_request(second, changed.clone(), "operation-owner"),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(new["upload_id"], second.to_string());
    assert_ne!(new["upload_id"], first.to_string());
    let saved: Value = sqlx::query_scalar("SELECT request FROM uploads WHERE id=?")
        .bind(second)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, changed);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM uploads")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn committed_create_replay_rejects_missing_and_corrupt_blob_bytes() {
    for missing in [true, false] {
        let workspace = TestWorkspace::new();
        let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
        let (_, device) = seed_account(&pool, "blobs/replay-integrity", "replay-integrity").await;
        let token = "replay-integrity-token";
        operation_token(&pool, device, token).await;
        let app = test_router(state.clone()).await;
        let operation = Uuid::new_v4();
        operation_upload(&app, operation, b"original bytes", token).await;
        let key: String = sqlx::query_scalar("SELECT commit_final_key FROM uploads WHERE id=?")
            .bind(operation)
            .fetch_one(&pool)
            .await
            .unwrap();
        if missing {
            std::fs::remove_file(workspace.data().join(key)).unwrap();
        } else {
            std::fs::write(workspace.data().join(key), b"modified bytes").unwrap();
        }
        send(
            &app,
            operation_request(operation, operation_manifest(b"original bytes"), token),
            StatusCode::CONFLICT,
        )
        .await;
        drop(app);
        close_test_state(state, pool).await;
    }
}

#[tokio::test]
async fn committed_create_replay_rechecks_supersession_after_unlocked_validation() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/replay-race", "replay-race").await;
    let token = "replay-race-token";
    operation_token(&pool, device, token).await;
    let app = test_router(state.clone()).await;
    let operation = Uuid::new_v4();
    operation_upload(&app, operation, b"old bytes", token).await;
    // New content exists for an unrelated resource, so the later operation can
    // deduplicate while the old operation holds completion admission.
    let unrelated = seed_received_upload(&state, account, device, b"new bytes", "unrelated").await;
    upload_commit::complete(&state, unrelated, account)
        .await
        .unwrap();
    let guard = state.storage.lock_upload_commit(operation).await.unwrap();
    let caller_app = app.clone();
    let caller = tokio::spawn(async move {
        send(
            &caller_app,
            operation_request(operation, operation_manifest(b"old bytes"), token),
            StatusCode::CONFLICT,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match state.completion_admission.try_acquire(device) {
                Ok(permit) => drop(permit),
                Err(_) => break,
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let newer = json_body(
        send(
            &app,
            operation_request(Uuid::new_v4(), operation_manifest(b"new bytes"), token),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(newer["disposition"], "complete");
    drop(guard);
    assert_eq!(
        json_body(caller.await.unwrap()).await["code"],
        "upload_superseded"
    );
    drop(app);
    close_test_state(state, pool).await;
}
