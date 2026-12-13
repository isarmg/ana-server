use super::*;

fn profile_basis(user: &Value) -> Value {
    json!({
        "username": user["username"],
        "display_name": user["display_name"],
        "storage_path": user["storage_path"],
        "quota_bytes": user["quota_bytes"],
    })
}

#[tokio::test]
async fn profile_update_rejects_stale_basis_and_accepts_the_current_profile() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/profile", "profile").await;
    let storage_path = workspace.data().join("blobs/profile");
    assert!(!storage_path.exists());
    let app = test_router(state.clone()).await;
    let administrator = sign_in_administrator(&app).await;
    let path = format!("/api/v1/admin/users/{account}");
    let request = |method, value| administrator.request(method, &path, value);
    let original =
        json_body(send(&app, request(Method::GET, json!({})), StatusCode::OK).await).await;
    let mut malformed = profile_basis(&original);
    malformed["basis"] = profile_basis(&original);
    malformed["basis"]["unknown"] = json!(true);
    let rejected = send(
        &app,
        request(Method::PUT, malformed),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        json_body(rejected).await["details"]["reason"],
        "UNKNOWN_FIELD"
    );
    let mut remote_update = profile_basis(&original);
    remote_update["display_name"] = json!("  Edited elsewhere  ");
    let current =
        json_body(send(&app, request(Method::PUT, remote_update), StatusCode::OK).await).await;
    assert_eq!(current["display_name"], "Edited elsewhere");

    let mut stale_update = profile_basis(&original);
    stale_update["basis"] = profile_basis(&original);
    stale_update["quota_bytes"] = json!(123_456_789);
    let rejected = send(
        &app,
        request(Method::PUT, stale_update),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(json_body(rejected).await["code"], "admin.profile_changed");
    let unchanged =
        json_body(send(&app, request(Method::GET, json!({})), StatusCode::OK).await).await;
    assert_eq!(profile_basis(&unchanged), profile_basis(&current));

    let mut rebased_update = profile_basis(&current);
    rebased_update["basis"] = profile_basis(&current);
    rebased_update["quota_bytes"] = json!(123_456_789);
    let updated =
        json_body(send(&app, request(Method::PUT, rebased_update), StatusCode::OK).await).await;
    assert_eq!(updated["display_name"], "Edited elsewhere");
    assert_eq!(updated["quota_bytes"], 123_456_789);
    assert!(
        !storage_path.exists(),
        "profile edits must not probe storage"
    );

    let mut move_storage = profile_basis(&updated);
    move_storage["basis"] = profile_basis(&updated);
    move_storage["storage_path"] = json!("  blobs/profile-next  ");
    let moved =
        json_body(send(&app, request(Method::PUT, move_storage), StatusCode::OK).await).await;
    assert_eq!(moved["storage_path"], "blobs/profile-next");
    assert!(workspace.data().join("blobs/profile-next").is_dir());

    let upload = seed_received_upload(&state, account, device, b"backup", "profile").await;
    let mut nonempty_path_update = profile_basis(&moved);
    nonempty_path_update["basis"] = profile_basis(&moved);
    nonempty_path_update["storage_path"] = json!("blobs/profile-blocked");
    for upload_in_progress in [true, false] {
        if !upload_in_progress {
            upload_commit::complete(&state, upload, account)
                .await
                .unwrap();
        }
        let conflict = send(
            &app,
            request(Method::PUT, nonempty_path_update.clone()),
            StatusCode::CONFLICT,
        )
        .await;
        let failure = json_body(conflict).await;
        assert_eq!(failure["code"], "admin.storage_in_use");
        assert_eq!(failure["retryable"], false);
        assert!(!workspace.data().join("blobs/profile-blocked").exists());
    }
    seed_account(&pool, "blobs/profile-taken", "profile-taken").await;
    nonempty_path_update["storage_path"] = json!("blobs/profile-taken");
    let overlap = send(
        &app,
        request(Method::PUT, nonempty_path_update),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(json_body(overlap).await["code"], "conflict");

    let mut keep_storage = profile_basis(&moved);
    keep_storage["basis"] = profile_basis(&moved);
    keep_storage["display_name"] = json!("Keep the original storage path");
    let saved =
        json_body(send(&app, request(Method::PUT, keep_storage), StatusCode::OK).await).await;
    assert_eq!(saved["display_name"], "Keep the original storage path");
    assert_eq!(saved["storage_path"], moved["storage_path"]);
}

#[tokio::test]
async fn account_assignment_resolves_aliases_before_any_writes() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, _) = seed_account(&pool, "blobs/editor", "editor").await;
    seed_account(&pool, "photos/Library", "owner").await;
    for child in ["staging", "objects"] {
        std::fs::create_dir_all(workspace.data().join("photos/Library").join(child)).unwrap();
    }
    let app = test_router(state.clone()).await;
    let administrator = sign_in_administrator(&app).await;
    let path = format!("/api/v1/admin/users/{account}");
    let original = json_body(
        send(
            &app,
            administrator.request(Method::GET, &path, json!({})),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let update = |target: &str| {
        let mut request = profile_basis(&original);
        request["storage_path"] = json!(target);
        administrator.request(Method::PUT, &path, request)
    };
    let before = storage_snapshot(&workspace.data());
    for target in [
        "photos/library",
        "photos/LIBRARY/child",
        "photos",
        "photos/Library/child",
    ] {
        send(&app, update(target), StatusCode::CONFLICT).await;
    }
    for target in ["Uploads/album", "UPLOADS./album"] {
        send(&app, update(target), StatusCode::BAD_REQUEST).await;
    }
    assert_eq!(storage_snapshot(&workspace.data()), before);
    let saved: String = sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id=?")
        .bind(account)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, "blobs/editor");

    // A case-sensitive medium can prove that these existing roots are distinct.
    let alternate = workspace.data().join("photos/library");
    if !alternate.exists() {
        std::fs::create_dir(&alternate).unwrap();
        send(&app, update("photos/library"), StatusCode::OK).await;
        state
            .storage
            .verify_account_assignments(&pool)
            .await
            .unwrap();
        for root in ["photos/library", "photos/Library"] {
            for child in ["staging", "objects"] {
                assert_eq!(
                    std::fs::read_dir(workspace.data().join(root).join(child))
                        .unwrap()
                        .count(),
                    0
                );
            }
        }
    }
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn startup_rejects_overlapping_account_roots_without_writes() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    seed_account(&pool, "albums/first", "first").await;
    seed_account(&pool, "albums/first/nested", "nested").await;
    for root in ["albums/first", "albums/first/nested"] {
        for child in ["staging", "objects"] {
            std::fs::create_dir_all(workspace.data().join(root).join(child)).unwrap();
        }
    }
    let before = storage_snapshot(&workspace.data());
    let failure = state
        .storage
        .verify_account_assignments(&pool)
        .await
        .unwrap_err();
    assert!(format!("{failure:#}").contains("overlaps"));
    assert_eq!(storage_snapshot(&workspace.data()), before);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn missing_account_or_blocked_real_destination_stops_startup_without_relocating_data() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    seed_account(&pool, "custom/new", "missing").await;
    let account = workspace.data().join("custom/new");
    let failure = state
        .storage
        .verify_account_assignments(&pool)
        .await
        .unwrap_err();
    assert!(format!("{failure:#}").contains("custom/new"));
    assert!(!account.exists());

    std::fs::create_dir_all(account.join("staging")).unwrap();
    std::fs::create_dir_all(account.join("objects")).unwrap();
    std::fs::write(account.join("objects/ab"), b"keep").unwrap();
    let before = storage_snapshot(&workspace.data());
    let failure = state
        .storage
        .verify_account_assignments(&pool)
        .await
        .unwrap_err();
    assert!(format!("{failure:#}").contains("custom/new"));
    assert!(failure.to_string().contains("ab"));
    assert_eq!(storage_snapshot(&workspace.data()), before);
    close_test_state(state, pool).await;
}
