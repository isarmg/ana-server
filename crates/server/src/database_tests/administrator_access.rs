use super::*;

#[tokio::test]
async fn resetting_a_password_or_revoking_a_device_invalidates_its_api_keys() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) =
        seed_account(&pool, "blobs/key-revocation", "key-revocation").await;
    let original_token = "key-revocation-device-token";
    sqlx::query("UPDATE devices SET token_hash = ? WHERE id = ?")
        .bind(sha2::Sha256::digest(original_token.as_bytes()).to_vec())
        .bind(device_id)
        .execute(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let create_key = async |token: &str, name: &str| {
        json_body(
            send(
                &app,
                json_request(
                    Method::POST,
                    "/v1/api-keys",
                    json!({"name": name}),
                    Some(token),
                    None,
                ),
                StatusCode::CREATED,
            )
            .await,
        )
        .await
    };
    let key = create_key(original_token, "Before rotation").await;
    let key_token = key["token"].as_str().unwrap();
    get_json(&app, "/v1/devices", key_token).await;
    let delegated = create_key(key_token, "Created using an API key").await;
    let delegated_token = delegated["token"].as_str().unwrap();
    get_json(&app, "/v1/devices", delegated_token).await;

    admin::set_user_password(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(account_id),
        crate::platform::server_http::ContractJson(
            serde_json::from_value(json!({"password":PASSWORD})).unwrap(),
        ),
    )
    .await
    .expect("reset account password");
    for token in [original_token, key_token, delegated_token] {
        send(
            &app,
            authorized_request(Method::GET, "/v1/devices", token, Body::empty()),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    let revoked_keys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM api_keys WHERE account_id = ? AND revoked_at IS NOT NULL",
    )
    .bind(account_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(revoked_keys, 2);

    let login = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/auth/login",
                json!({"username":"commit.account.key.revocation@example.test","password":PASSWORD,"device_name":"Phone","platform":"test","device_id":device_id}),
                None,
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let new_token = login["bearer_token"].as_str().unwrap();
    get_json(&app, "/v1/devices", new_token).await;
    let current_key = create_key(new_token, "Before device revocation").await;
    let paired_login = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/auth/login",
                json!({
                    "username": "commit.account.key.revocation@example.test",
                    "password": PASSWORD,
                    "device_name": "Second Phone",
                    "platform": "test"
                }),
                None,
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(paired_login["account_id"], login["account_id"]);
    assert_ne!(paired_login["device_id"], login["device_id"]);
    let paired_token = paired_login["bearer_token"].as_str().unwrap();
    send(
        &app,
        authorized_request(Method::GET, "/v1/devices", key_token, Body::empty()),
        StatusCode::UNAUTHORIZED,
    )
    .await;

    for stale in [
        AuthContext::test_credential(
            account_id,
            device_id,
            crate::auth::Credential::Device,
            original_token,
        ),
        AuthContext::test_credential(
            account_id,
            device_id,
            crate::auth::Credential::ApiKey(
                Uuid::from_str(key["api_key_id"].as_str().unwrap()).unwrap(),
            ),
            key_token,
        ),
    ] {
        let request = serde_json::from_value(json!({"name":"Stale in-flight key"})).unwrap();
        let error = api_access::create_api_key(
            axum::extract::State(state.clone()),
            axum::extract::Extension(stale),
            crate::platform::server_http::ContractJson(request),
        )
        .await
        .expect_err("old in-flight credential must not mint a replacement key");
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
    }

    admin::revoke_instance(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(device_id),
    )
    .await
    .expect("revoke paired instance");
    for token in [new_token, current_key["token"].as_str().unwrap()] {
        send(
            &app,
            authorized_request(Method::GET, "/v1/devices", token, Body::empty()),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    get_json(&app, "/v1/devices", paired_token).await;
    send(&app, json_request(Method::POST, "/v1/auth/login",
        json!({"username":"commit.account.key.revocation@example.test","password":PASSWORD,"device_name":"Phone","platform":"test","device_id":device_id}), None, None,
    ), StatusCode::CONFLICT).await;
    admin::remove_instance(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(device_id),
    )
    .await
    .expect("delete empty revoked instance with revoked API key history");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts WHERE id = ?")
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
async fn account_storage_path_cannot_strand_active_uploads_or_committed_media() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/path-original", "path-guard").await;
    let upload_id = seed_received_upload(
        &state,
        account_id,
        device_id,
        b"preserved media",
        "path-guard",
    )
    .await;
    let changed_path = "blobs/path-changed";
    let update = |path: &str| -> admin::UpdateUserRequest {
        serde_json::from_value(json!({
            "username":"commit.account.path.guard@example.test",
            "display_name":"Path Guard",
            "storage_path":path,
            "quota_bytes":100000000
        }))
        .unwrap()
    };
    let change = || {
        admin::update_user(
            axum::extract::State(state.clone()),
            crate::platform::server_http::ContractPath(account_id),
            crate::platform::server_http::ContractJson(update(changed_path)),
        )
    };
    let error = change()
        .await
        .expect_err("active upload blocks path change");
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert!(!workspace.data().join(changed_path).exists());

    upload_commit::complete(&state, upload_id, account_id)
        .await
        .expect("complete upload after rejected path change");
    let error = change()
        .await
        .expect_err("committed blob blocks path change");
    assert_eq!(error.status, StatusCode::CONFLICT);
    let account_path: String = sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id=?")
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(account_path, "blobs/path-original");
    assert!(!workspace.data().join(changed_path).exists());

    let _ = admin::update_user(
        axum::extract::State(state.clone()),
        crate::platform::server_http::ContractPath(account_id),
        crate::platform::server_http::ContractJson(update(&account_path)),
    )
    .await
    .expect("name and quota may still be updated without changing storage path");
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn administrator_pending_bytes_match_quota_reservations() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account_id, device_id) = seed_account(&pool, "blobs/pending-count", "pending-count").await;
    let content = b"pending bytes";
    let upload_id =
        seed_received_upload(&state, account_id, device_id, content, "pending-count").await;
    let overview = serde_json::to_value(
        admin::overview(
            axum::extract::State(state.clone()),
            crate::platform::server_http::ContractQuery(admin::OverviewQuery::default()),
        )
        .await
        .unwrap()
        .0,
    )
    .unwrap();
    assert_eq!(
        overview["pending_bytes"].as_u64(),
        Some(content.len() as u64)
    );
    assert_eq!(
        overview["users"][0]["pending_bytes"].as_u64(),
        Some(content.len() as u64)
    );

    sqlx::query("UPDATE uploads SET commit_state = 'failed' WHERE id = ?")
        .bind(upload_id)
        .execute(&pool)
        .await
        .unwrap();
    let overview = serde_json::to_value(
        admin::overview(
            axum::extract::State(state.clone()),
            crate::platform::server_http::ContractQuery(admin::OverviewQuery::default()),
        )
        .await
        .unwrap()
        .0,
    )
    .unwrap();
    assert_eq!(overview["pending_bytes"], 0);
    assert_eq!(overview["users"][0]["pending_bytes"], 0);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn production_auth_uses_origin_and_secure_cookie_without_forwarded_proto() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let mut config = (*state.config).clone();
    config.development = false;
    let state = crate::startup::build_state(&config, pool.clone(), state.storage);
    let app = test_router(state.clone()).await;
    let page = Request::builder()
        .uri("/admin")
        .header(header::HOST, "photos.example.test")
        .body(Body::empty())
        .unwrap();
    let page = send(&app, page, StatusCode::OK).await;
    assert_eq!(page.headers()[header::REFERRER_POLICY], "same-origin");
    let mut request = json_request(
        Method::POST,
        "/api/v1/auth/login",
        json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}),
        None,
        None,
    );
    request
        .headers_mut()
        .insert(header::HOST, "photos.example.test".parse().unwrap());
    request.headers_mut().insert(
        header::ORIGIN,
        "https://photos.example.test".parse().unwrap(),
    );
    let login = send(&app, request, StatusCode::OK).await;
    let (secure_cookie, secure_attributes) = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split_once(';')
        .unwrap();
    assert!(secure_cookie.starts_with("__Host-admin-ana-server-session="));
    assert_eq!(
        secure_attributes,
        " Path=/; HttpOnly; Secure; SameSite=Strict"
    );
    let mut request = json_request(
        Method::POST,
        "/api/v1/auth/login",
        json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}),
        None,
        None,
    );
    request
        .headers_mut()
        .insert(header::HOST, "photos.example.test".parse().unwrap());
    request.headers_mut().insert(
        header::ORIGIN,
        "http://photos.example.test".parse().unwrap(),
    );
    request
        .headers_mut()
        .insert("x-forwarded-proto", "https".parse().unwrap());
    let login = send(&app, request, StatusCode::OK).await;
    let (http_cookie, http_attributes) = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split_once(';')
        .unwrap();
    assert!(http_cookie.starts_with("admin-http-ana-server-session="));
    assert_eq!(http_attributes, " Path=/; HttpOnly; SameSite=Strict");

    let restore = |cookie: &str| {
        Request::builder()
            .uri("/api/v1/auth/session")
            .header(header::HOST, "photos.example.test")
            .header(header::REFERER, "https://photos.example.test/admin/")
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap()
    };
    send(&app, restore(http_cookie), StatusCode::UNAUTHORIZED).await;
    let session = json_body(send(&app, restore(secure_cookie), StatusCode::OK).await).await;
    let csrf = session["csrf_token"].as_str().unwrap();
    let logout = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/logout")
        .header(header::HOST, "photos.example.test")
        .header(header::ORIGIN, "https://photos.example.test")
        .header("sec-fetch-site", "same-origin")
        .header("x-request-id", "proxy-logout")
        .header("x-csrf-token", csrf)
        .header(header::COOKIE, secure_cookie)
        .body(Body::empty())
        .unwrap();
    let logout = send(&app, logout, StatusCode::NO_CONTENT).await;
    assert_eq!(
        logout.headers()[header::SET_COOKIE],
        "__Host-admin-ana-server-session=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0"
    );
    send(&app, restore(secure_cookie), StatusCode::UNAUTHORIZED).await;
    let audit = sqlx::query_scalar::<_, String>(
        "SELECT request_id FROM _common_security_audit_events WHERE action='session.revoked'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, ["proxy-logout"]);
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn production_http_administrator_keeps_origin_and_csrf_protection() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let mut config = (*state.config).clone();
    config.bind = "10.112.0.1:8080".parse().unwrap();
    config.development = false;
    let state = crate::startup::build_state(&config, pool.clone(), state.storage);
    let app = test_router(state.clone()).await;
    let host = "10.112.0.1:8080";
    let origin = "http://10.112.0.1:8080";
    let post = |path: &str| {
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
    };
    let login_request = || {
        post("/api/v1/auth/login")
            .body(Body::from(
                json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}).to_string(),
            ))
            .unwrap()
    };

    let mut missing_origin = login_request();
    missing_origin.headers_mut().remove(header::ORIGIN);
    send(&app, missing_origin, StatusCode::FORBIDDEN).await;
    let mut incorrect_origin = login_request();
    incorrect_origin
        .headers_mut()
        .insert(header::ORIGIN, "http://10.112.0.2:8080".parse().unwrap());
    send(&app, incorrect_origin, StatusCode::FORBIDDEN).await;
    let mut cross_site = login_request();
    cross_site
        .headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    send(&app, cross_site, StatusCode::FORBIDDEN).await;

    let login = send(&app, login_request(), StatusCode::OK).await;
    let cookie = login.headers()[header::SET_COOKIE].to_str().unwrap();
    let (cookie, attributes) = cookie.split_once(';').unwrap();
    assert!(cookie.starts_with("admin-http-ana-server-session="));
    assert_eq!(attributes, " Path=/; HttpOnly; SameSite=Strict");
    let cookie = cookie.to_owned();
    let login = json_body(login).await;
    let csrf = login["csrf_token"].as_str().unwrap();

    let restore = || {
        Request::builder()
            .uri("/api/v1/auth/session")
            .header(header::HOST, host)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap()
    };
    send(&app, restore(), StatusCode::OK).await;

    let logout_request = || post("/api/v1/auth/logout").header(header::COOKIE, &cookie);
    let mut missing_cookie = logout_request().body(Body::empty()).unwrap();
    missing_cookie.headers_mut().remove(header::COOKIE);
    let incorrect_origin = axum::http::HeaderValue::from_static("http://10.112.0.2:8080");
    missing_cookie
        .headers_mut()
        .insert(header::ORIGIN, incorrect_origin.clone());
    let mut cross_origin = logout_request().body(Body::empty()).unwrap();
    cross_origin
        .headers_mut()
        .insert(header::ORIGIN, incorrect_origin);
    let missing_cookie = send(&app, missing_cookie, StatusCode::UNAUTHORIZED).await;
    assert_eq!(
        json_body(missing_cookie).await["code"],
        "auth.session_required"
    );
    let cross_origin = send(&app, cross_origin, StatusCode::FORBIDDEN).await;
    assert_eq!(
        json_body(cross_origin).await["code"],
        "auth.origin_rejected"
    );
    let missing_csrf = send(
        &app,
        logout_request().body(Body::empty()).unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(json_body(missing_csrf).await["code"], "auth.csrf_rejected");
    let logout = send(
        &app,
        logout_request()
            .header("x-request-id", "http-logout")
            .header("x-csrf-token", csrf)
            .body(Body::empty())
            .unwrap(),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(
        logout.headers()[header::SET_COOKIE],
        "admin-http-ana-server-session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
    );
    send(&app, restore(), StatusCode::UNAUTHORIZED).await;
    let audit = sqlx::query_scalar::<_, String>(
        "SELECT request_id FROM _common_security_audit_events WHERE action='session.revoked'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, ["http-logout"]);
    drop(app);
    close_test_state(state, pool).await;
}
