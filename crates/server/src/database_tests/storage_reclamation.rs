use super::*;

#[tokio::test]
async fn trashed_unfinished_upload_asset_can_be_deleted() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) =
        seed_account(&pool, "blobs/unfinished-delete", "unfinished-delete").await;
    let upload_id = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"unfinished",
        "unfinished-delete",
    )
    .await;
    let asset_id: Uuid = sqlx::query_scalar("SELECT asset_id FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE id = ?")
        .bind(asset_id)
        .execute(&pool)
        .await
        .unwrap();
    let auth = AuthContext {
        account_id,
        device_id,
        actor_kind: "device".into(),
        actor_id: device_id,
        credential_hash: vec![],
    };
    let response = library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(auth),
        crate::platform::server_http::ContractPath(asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .expect("a trashed asset does not need a completed resource to be deleted");
    assert_eq!(response, StatusCode::NO_CONTENT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE id = ?")
            .bind(asset_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn deleting_completed_asset_reclaims_orphan_upload_parts() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/deleted-parts", "deleted-parts").await;
    let upload_id = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"delete media",
        "deleted-parts",
    )
    .await;
    let completed = upload_commit::complete(&state, upload_id, account_id)
        .await
        .unwrap();
    // Older installs could leave a numbered part alongside this committed receipt.
    let part_path = workspace
        .data()
        .join(format!("uploads/{upload_id}/00000000.part"));
    std::fs::write(&part_path, b"delete media").unwrap();
    let unrelated_directory = workspace
        .data()
        .join("uploads")
        .join(Uuid::new_v4().to_string());
    std::fs::create_dir(&unrelated_directory).unwrap();
    let unrelated_part = unrelated_directory.join("00000000.part");
    std::fs::write(&unrelated_part, b"another asset's orphan").unwrap();
    let retained = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"retain media",
        "retained-parts",
    )
    .await;
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE id = ?")
        .bind(completed.asset_id)
        .execute(&pool)
        .await
        .unwrap();
    let auth = AuthContext {
        account_id,
        device_id,
        actor_kind: "device".into(),
        actor_id: device_id,
        credential_hash: vec![],
    };
    library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(auth),
        crate::platform::server_http::ContractPath(completed.asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .unwrap();
    assert!(
        !part_path.exists(),
        "asset deletion must not leave untracked upload bytes"
    );
    assert!(
        unrelated_part.is_file(),
        "deletion must not scan unrelated upload directories"
    );
    assert!(
        workspace
            .data()
            .join(format!("uploads/{retained}/00000000.part"))
            .exists()
    );
    // Simulate a crash after metadata deletion, before local part cleanup.
    sqlx::query("DELETE FROM assets WHERE id = (SELECT asset_id FROM uploads WHERE id = ?)")
        .bind(retained)
        .execute(&pool)
        .await
        .unwrap();
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!(report.upload_parts_removed, 2);
    assert!(
        !unrelated_part.exists(),
        "periodic reconciliation still sweeps orphans"
    );
    assert!(
        !workspace
            .data()
            .join(format!("uploads/{retained}/00000000.part"))
            .exists()
    );
    assert!(
        workspace
            .data()
            .join(format!("uploads/{upload_id}/commit.lock"))
            .exists(),
        "cleanup must preserve the existing commit lock inode"
    );
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn asset_deletion_preserves_a_published_upload_until_recovery_finishes() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) =
        seed_account(&pool, "blobs/delete-published", "delete-published").await;
    let upload_id = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"published-before-delete",
        "delete-published",
    )
    .await;
    upload_commit::complete_with_failpoint(
        &state,
        upload_id,
        account_id,
        upload_commit::CommitFailpoint::Published,
    )
    .await
    .expect_err("the crash boundary must leave recovery intent");
    let (asset_id, final_key): (Uuid, String) =
        sqlx::query_as("SELECT asset_id,commit_final_key FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let final_object = workspace.data().join(final_key);
    assert!(final_object.exists());
    sqlx::query("UPDATE assets SET deleted_at = datetime('now') WHERE id = ?")
        .bind(asset_id)
        .execute(&pool)
        .await
        .unwrap();
    let auth = AuthContext {
        account_id,
        device_id,
        actor_kind: "device".into(),
        actor_id: device_id,
        credential_hash: vec![],
    };
    let blocked = library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(auth.clone()),
        crate::platform::server_http::ContractPath(asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .expect_err("deletion must retain the only published-object recovery receipt");
    assert_eq!(blocked.into_response().status(), StatusCode::CONFLICT);
    assert!(final_object.exists());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!(report.recovered, 1);
    assert_eq!(report.errors, 0);
    let deleted = library::assets::delete_asset_permanently(
        axum::extract::State(state.clone()),
        axum::extract::Extension(auth),
        crate::platform::server_http::ContractPath(asset_id),
        crate::platform::server_http::ContractJson(ana_protocol::EmptyRequest {}),
    )
    .await
    .unwrap();
    assert_eq!(deleted, StatusCode::NO_CONTENT);
    assert!(!final_object.exists());
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn orphan_part_cleanup_spans_batches_and_never_follows_directory_links() {
    use std::os::unix::fs::MetadataExt as _;
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/batch-cleanup", "batch-cleanup").await;
    let retained =
        seed_received_upload(&state, account_id, device_id, b"retained", "retained-batch").await;
    let uploads = workspace.data().join("uploads");
    let mut directories = Vec::new();
    for _ in 0..300 {
        let directory = uploads.join(Uuid::new_v4().to_string());
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("00000000.part"), b"orphan").unwrap();
        std::fs::write(directory.join("commit.lock"), b"lock inode").unwrap();
        let inode = std::fs::metadata(directory.join("commit.lock"))
            .unwrap()
            .ino();
        directories.push((directory, inode));
    }
    let outside = tempfile::tempdir().unwrap();
    let outside_part = outside.path().join("00000000.part");
    std::fs::write(&outside_part, b"outside content").unwrap();
    let regular = uploads.join(Uuid::new_v4().to_string());
    std::fs::write(&regular, b"ordinary file").unwrap();
    let noncanonical = uploads.join("AAAAAAAA-AAAA-4AAA-AAAA-AAAAAAAAAAAA");
    std::fs::create_dir(&noncanonical).unwrap();
    let noncanonical_part = noncanonical.join("00000000.part");
    std::fs::write(&noncanonical_part, b"noncanonical upload directory").unwrap();
    std::os::unix::fs::symlink(outside.path(), uploads.join(Uuid::new_v4().to_string())).unwrap();
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!((report.upload_parts_removed, report.errors), (300, 0));
    for (directory, inode) in directories {
        assert!(!directory.join("00000000.part").exists());
        assert_eq!(
            std::fs::metadata(directory.join("commit.lock"))
                .unwrap()
                .ino(),
            inode
        );
    }
    assert!(
        workspace
            .data()
            .join(format!("uploads/{retained}/00000000.part"))
            .exists()
    );
    assert_eq!(std::fs::read(outside_part).unwrap(), b"outside content");
    assert_eq!(std::fs::read(regular).unwrap(), b"ordinary file");
    assert_eq!(
        std::fs::read(noncanonical_part).unwrap(),
        b"noncanonical upload directory"
    );
    let report = upload_commit::reconcile_all(&state).await.unwrap();
    assert_eq!((report.upload_parts_removed, report.errors), (0, 0));
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn orphan_cleanup_is_scoped_and_preserves_cross_account_references() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_a, device_a) = seed_account(&pool, "blobs/account-a", "boundary-a").await;
    let (_account_b, _device_b) = seed_account(&pool, "blobs/account-b", "boundary-b").await;
    let content = b"cross-account-stage-proof";
    let upload_id =
        seed_received_upload(&state, account_a, device_a, content, "boundary-upload").await;
    upload_commit::complete_with_failpoint(
        &state,
        upload_id,
        account_a,
        CommitFailpoint::Finalizing,
    )
    .await
    .expect_err("stop with a durable stage");
    let original_stage: String =
        sqlx::query_scalar("SELECT commit_staged_key FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .expect("read original stage key");
    let foreign_stage = format!(
        "blobs/account-b/staging/commit-{upload_id}-{}.stage",
        Uuid::new_v4()
    );
    let foreign_path = workspace.data().join(&foreign_stage);
    std::fs::create_dir_all(foreign_path.parent().expect("foreign stage parent"))
        .expect("create foreign stage parent");
    std::fs::write(&foreign_path, content).expect("write foreign staged content");
    sqlx::query("UPDATE uploads SET commit_staged_key = ? WHERE id = ?")
        .bind(&foreign_stage)
        .bind(upload_id)
        .execute(&pool)
        .await
        .expect("inject cross-account staged key");
    let orphan = workspace.data().join(format!(
        "blobs/account-a/staging/commit-{}-{}.stage",
        Uuid::new_v4(),
        Uuid::new_v4()
    ));
    std::fs::create_dir_all(orphan.parent().expect("orphan parent")).expect("create orphan parent");
    std::fs::write(&orphan, b"orphan").expect("write orphan stage");

    let report = upload_commit::reconcile_all(&state)
        .await
        .expect("run account-bound reconciler");
    let commit_state: String = sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("read boundary state");
    assert_eq!(commit_state, "unknown");
    assert!(
        foreign_path.is_file(),
        "must not delete another account's referenced file"
    );
    assert!(
        !orphan.exists(),
        "unreferenced generated stage should be removed"
    );
    assert!(
        !workspace.data().join(original_stage).exists(),
        "superseded local stage is an orphan and should be removed"
    );
    assert!(report.orphan_stages_removed >= 2);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn orphan_blob_reclamation_keeps_a_durable_row_until_unlink_succeeds() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/delete-retry", "delete-retry").await;
    let content = b"durable orphan blob deletion";
    let upload_id =
        seed_received_upload(&state, account_id, device_id, content, "delete-retry").await;
    let committed = upload_commit::complete(&state, upload_id, account_id)
        .await
        .expect("commit blob before deleting its asset");
    let object_key: String =
        sqlx::query_scalar("SELECT storage_path FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .expect("read committed object key");
    let object_path = workspace.data().join(&object_key);
    assert_eq!(std::fs::read(&object_path).unwrap(), content);

    // Asset/resource removal is the durable user-visible deletion. The now
    // unreferenced blob row remains as the retry queue until rooted unlink and
    // the metadata delete can commit together.
    sqlx::query("DELETE FROM assets WHERE id = ?")
        .bind(committed.asset_id)
        .execute(&pool)
        .await
        .expect("delete asset and cascade resource");
    std::fs::remove_file(&object_path).expect("replace blob with a failing object type");
    std::fs::create_dir(&object_path).expect("create non-regular object at blob key");

    let failed = library::reclamation::reconcile_orphan_blobs(&state)
        .await
        .expect("scan orphan blobs despite one storage failure");
    assert_eq!(failed.removed, 0);
    assert_eq!(failed.errors, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1,
        "filesystem failure must roll back the blob-row delete"
    );

    std::fs::remove_dir(&object_path).expect("remove injected non-regular object");
    std::fs::write(&object_path, content).expect("restore retryable blob object");
    let recovered = library::reclamation::reconcile_orphan_blobs(&state)
        .await
        .expect("retry orphan blob reclamation");
    assert_eq!(recovered.removed, 1);
    assert_eq!(recovered.errors, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert!(!object_path.exists());
    close_test_state(state, pool).await;
}
