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
    let (account, _) = seed_account(&pool, "blobs/profile", "profile").await;
    let storage_path = workspace.data().join("blobs/profile");
    assert!(!storage_path.exists());
    let app = test_router(state).await;
    let login = send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/auth/login",
            json!({"username":ADMIN_USERNAME,"password":ADMIN_PASSWORD}),
            None,
            None,
        ),
        StatusCode::OK,
    )
    .await;
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session = json_body(login).await;
    let csrf = session["csrf_token"].as_str().unwrap();
    let path = format!("/api/v1/admin/users/{account}");
    let request =
        |method, value| json_request(method, path.clone(), value, None, Some((&cookie, csrf)));
    let original =
        json_body(send(&app, request(Method::GET, json!({})), StatusCode::OK).await).await;
    let mut remote_update = profile_basis(&original);
    remote_update["display_name"] = json!("Edited elsewhere");
    let current =
        json_body(send(&app, request(Method::PUT, remote_update), StatusCode::OK).await).await;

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
    move_storage["storage_path"] = json!("blobs/profile-next");
    let moved =
        json_body(send(&app, request(Method::PUT, move_storage), StatusCode::OK).await).await;
    assert_eq!(moved["storage_path"], "blobs/profile-next");
    assert!(workspace.data().join("blobs/profile-next").is_dir());
}
