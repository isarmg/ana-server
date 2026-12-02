use super::*;

#[tokio::test]
async fn password_login_keeps_libraries_separate_and_rotates_device_credentials() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state).await;
    let administrator = sign_in_administrator(&app).await;
    let login = |username: &str, password: &str, device_id: Value| {
        json_request(
            Method::POST,
            "/v1/auth/login",
            json!({"username": username, "password": password, "device_name": "Phone", "platform": "test", "device_id": device_id}),
            None,
            None,
        )
    };

    let mut accounts = Vec::new();
    for username in ["alpha@example.test", "beta@example.test"] {
        let response = send(
            &app,
            administrator.request(
                Method::POST,
                "/api/v1/admin/users",
                json!({"username": username, "password": PASSWORD, "display_name": username}),
            ),
            StatusCode::CREATED,
        )
        .await;
        let user = json_body(response).await;
        assert_eq!(user["instances"], json!([]));
        assert!(user.get("password_hash").is_none());
        accounts.push(user["id"].as_str().unwrap().to_owned());
    }
    let hashes: Vec<String> = sqlx::query_scalar("SELECT password_hash FROM account_credentials")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(hashes.len(), 2);
    assert_ne!(hashes[0], hashes[1]);
    for hash in hashes {
        assert!(crate::platform::admin_auth::verify_password(
            PASSWORD, &hash
        ));
    }

    send(
        &app,
        login("alpha@example.test", "incorrect-password", Value::Null),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    for alias in [
        "alpha",
        "Alpha@example.test",
        " alpha@example.test",
        "alpha+tag@example.test",
        "alpha..tag@example.test",
    ] {
        send(
            &app,
            login(alias, PASSWORD, Value::Null),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    let alpha = send(
        &app,
        login("alpha@example.test", PASSWORD, Value::Null),
        StatusCode::OK,
    )
    .await;
    assert_eq!(alpha.headers()[header::CACHE_CONTROL], "no-store");
    let alpha = json_body(alpha).await;
    assert_eq!(alpha["account_id"], accounts[0]);
    let old_alpha_token = alpha["bearer_token"].as_str().unwrap();
    let beta = json_body(
        send(
            &app,
            login("beta@example.test", PASSWORD, alpha["device_id"].clone()),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(beta["account_id"], accounts[1]);
    assert_ne!(beta["device_id"], alpha["device_id"]);
    let beta_token = beta["bearer_token"].as_str().unwrap();

    let alpha_id = Uuid::parse_str(alpha["account_id"].as_str().unwrap()).unwrap();
    let alpha_device = Uuid::parse_str(alpha["device_id"].as_str().unwrap()).unwrap();
    let photo_id = Uuid::new_v4();
    sqlx::query("INSERT INTO assets(id,account_id,device_id,source_asset_id,media_kind,source_created_at_ms,created_at,updated_at) VALUES(?,?,?,'photo','photo',1700000000000,datetime('now'),datetime('now'))")
        .bind(photo_id).bind(alpha_id).bind(alpha_device).execute(&pool).await.unwrap();
    let blob_id = Uuid::new_v4();
    sqlx::query("INSERT INTO blobs(id,account_id,plaintext_size,stored_size,storage_path,part_manifest,content_blake3,storage_encoding,created_at) VALUES(?,?,1,1,'test.jpg','[]','digest','plain-v1',datetime('now'))")
        .bind(blob_id).bind(alpha_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO resources(id,asset_id,blob_id,source_resource_id,role,filename,mime_type,created_at) VALUES(?,?,?,'original','original','test.jpg','image/jpeg',datetime('now'))")
        .bind(Uuid::new_v4()).bind(photo_id).bind(blob_id).execute(&pool).await.unwrap();
    let photo = format!("/v1/assets/{photo_id}");
    send(
        &app,
        authorized_request(Method::GET, &photo, beta_token, Body::empty()),
        StatusCode::NOT_FOUND,
    )
    .await;
    send(
        &app,
        authorized_request(Method::GET, &photo, old_alpha_token, Body::empty()),
        StatusCode::OK,
    )
    .await;

    let second_device = json_body(
        send(
            &app,
            login("alpha@example.test", PASSWORD, Value::Null),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(second_device["account_id"], alpha["account_id"]);
    assert_ne!(second_device["device_id"], alpha["device_id"]);
    let second_alpha_token = second_device["bearer_token"].as_str().unwrap();

    let updated = json_body(
        send(
            &app,
            login("alpha@example.test", PASSWORD, alpha["device_id"].clone()),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(updated["device_id"], alpha["device_id"]);
    assert_ne!(updated["bearer_token"], alpha["bearer_token"]);
    send(
        &app,
        authorized_request(Method::GET, &photo, old_alpha_token, Body::empty()),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let new_alpha_token = updated["bearer_token"].as_str().unwrap();
    for token in [new_alpha_token, second_alpha_token] {
        send(
            &app,
            authorized_request(Method::GET, &photo, token, Body::empty()),
            StatusCode::OK,
        )
        .await;
    }
    let details = json_body(
        send(
            &app,
            administrator.request(
                Method::GET,
                format!("/api/v1/admin/users/{alpha_id}"),
                Value::Null,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(details["device_count"], 2);
    assert_eq!(details["instances"].as_array().unwrap().len(), 2);
    send(
        &app,
        authorized_request(
            Method::POST,
            "/v1/auth/logout",
            new_alpha_token,
            Body::empty(),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        authorized_request(Method::GET, &photo, new_alpha_token, Body::empty()),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    send(
        &app,
        authorized_request(Method::GET, &photo, second_alpha_token, Body::empty()),
        StatusCode::OK,
    )
    .await;
    send(
        &app,
        administrator.request(
            Method::PUT,
            format!("/api/v1/admin/users/{alpha_id}/password"),
            json!({"password":"replacement-password"}),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        authorized_request(Method::GET, &photo, second_alpha_token, Body::empty()),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    send(
        &app,
        login("alpha@example.test", PASSWORD, alpha["device_id"].clone()),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    send(
        &app,
        login(
            "alpha@example.test",
            "replacement-password",
            alpha["device_id"].clone(),
        ),
        StatusCode::OK,
    )
    .await;
    send(
        &app,
        authorized_request(Method::GET, "/v1/devices", beta_token, Body::empty()),
        StatusCode::OK,
    )
    .await;
}

#[tokio::test]
async fn concurrent_logins_share_the_last_slot_and_existing_devices_can_rotate_at_capacity() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state.clone()).await;
    let administrator = sign_in_administrator(&app).await;
    let username = "capacity@example.test";
    let user = json_body(
        send(
            &app,
            administrator.request(
                Method::POST,
                "/api/v1/admin/users",
                json!({"username": username, "password": PASSWORD, "display_name": "Capacity"}),
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let account_id = Uuid::from_str(user["id"].as_str().unwrap()).unwrap();
    sqlx::query(
        "WITH RECURSIVE slots(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM slots WHERE n<31) \
         INSERT INTO devices(id,account_id,name,platform,created_at) \
         SELECT randomblob(16),?,'Fixture phone','test',datetime('now') FROM slots",
    )
    .bind(account_id)
    .execute(&pool)
    .await
    .unwrap();

    let login = |device_id: Option<Uuid>| {
        json_request(
            Method::POST,
            "/v1/auth/login",
            json!({"username": username, "password": PASSWORD, "device_name": "Phone", "platform": "test", "device_id": device_id}),
            None,
            None,
        )
    };
    let (first, second) = tokio::join!(
        app.clone().oneshot(login(None)),
        app.clone().oneshot(login(None)),
    );
    let mut responses = [first.unwrap(), second.unwrap()];
    responses.sort_by_key(|response| response.status());
    let [accepted, refused] = responses;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(refused).await["message"],
        "active device limit reached"
    );
    let enrolled = json_body(accepted).await;
    let device_id = Uuid::from_str(enrolled["device_id"].as_str().unwrap()).unwrap();
    let rotated = json_body(send(&app, login(Some(device_id)), StatusCode::OK).await).await;
    assert_eq!(rotated["device_id"], enrolled["device_id"]);
    assert_ne!(rotated["bearer_token"], enrolled["bearer_token"]);

    send(
        &app,
        administrator.request(
            Method::POST,
            format!("/api/v1/admin/instances/{device_id}/revoke"),
            json!({}),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let revoked = json_body(send(&app, login(Some(device_id)), StatusCode::CONFLICT).await).await;
    assert_eq!(revoked["message"], "this device has been revoked");
    let replacement = json_body(send(&app, login(None), StatusCode::OK).await).await;
    assert_ne!(replacement["device_id"], enrolled["device_id"]);
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE account_id=? AND status='active'")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(active, 32);
    drop(app);
    close_test_state(state, pool).await;
}
