use super::*;

#[tokio::test]
async fn account_audit_pagination_seeks_across_sequence_gaps() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (account, device) = seed_account(&pool, "blobs/audit-cursor", "audit-cursor").await;
    let (foreign, _) = seed_account(&pool, "blobs/audit-foreign", "audit-foreign").await;
    let token = "audit-cursor-device-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();

    let mut transaction = pool.begin().await.unwrap();
    for (sequence, owner) in [
        (2_i64, account),
        (4, foreign),
        (8, account),
        (15, foreign),
        (21, account),
        (50, account),
        (60, foreign),
    ] {
        sqlx::query(
            "INSERT INTO audit_events(sequence,account_id,actor_kind,action,occurred_at) \
             VALUES(?,?,'device','fixture','2026-01-01 00:00:00')",
        )
        .bind(sequence)
        .bind(owner)
        .execute(&mut *transaction)
        .await
        .unwrap();
    }
    transaction.commit().await.unwrap();

    let app = test_router(state.clone()).await;
    for (bound, expected, next) in [
        ("", &[50, 21][..], Some(21)),
        ("&before=21", &[8, 2], None),
        ("&before=15", &[8, 2], None),
        ("&before=20", &[8, 2], None),
        ("&before=2", &[], None),
        ("&before=0", &[], None),
        ("&before=-1", &[], None),
    ] {
        let page = get_json(&app, format!("/v1/audit-events?limit=2{bound}"), token).await;
        let sequences = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["sequence"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(sequences, expected, "{bound}");
        assert_eq!(page["next_sequence"], json!(next), "{bound}");
    }
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn v02_wire_is_strict_across_the_real_sqlite_file_flow_and_restart() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state).await;

    let mutation_tables = [
        "accounts",
        "devices",
        "_common_admin_sessions",
        "assets",
        "uploads",
        "upload_parts",
        "blobs",
        "resources",
        "audit_events",
        "account_changes",
    ];
    let empty_database = table_counts(&pool, &mutation_tables).await;
    let empty_storage = storage_snapshot(&workspace.data());

    let unknown_route = send(
        &app,
        json_request(
            Method::POST,
            "/not-a-route",
            json!({
                "username": USERNAME,
                "password": PASSWORD,
                "device_name": "Unknown Route Client",
                "platform": "test"
            }),
            None,
            None,
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    let request_id = unknown_route
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let unknown_route_error = json_body(unknown_route).await;
    assert!(!request_id.is_empty());
    assert_eq!(
        unknown_route_error,
        json!({
            "code": "not_found", "message": "Not Found", "retryable": false, "request_id": request_id
        })
    );

    let rejected_mobile_dto = send(
        &app,
        json_request(
            Method::POST,
            "/v1/auth/login",
            json!({
                "username": USERNAME,
                "password": PASSWORD,
                "device_name": "Loose Client",
                "platform": "test",
                "application_version": "noncurrent-version"
            }),
            None,
            None,
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let request_id = rejected_mobile_dto
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(!request_id.is_empty());
    assert_eq!(
        json_body(rejected_mobile_dto).await,
        json!({
            "code": "contract_violation",
            "message": "The request does not satisfy the current input contract.",
            "retryable": false, "request_id": request_id,
            "details": {"reason": "UNKNOWN_FIELD"}
        })
    );
    send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/auth/login",
            json!({
                "username": ADMIN_USERNAME,
                "password": ADMIN_PASSWORD,
                "unknown_session_field": true
            }),
            None,
            None,
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(table_counts(&pool, &mutation_tables).await, empty_database);
    assert_eq!(storage_snapshot(&workspace.data()), empty_storage);

    let login = send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/auth/login",
            json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}),
            None,
            None,
        ),
        StatusCode::OK,
    )
    .await;
    let admin_cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .expect("admin login cookie")
        .to_str()
        .expect("valid admin login cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    let administrator_session = json_body(login).await;
    assert_eq!(administrator_session.as_object().unwrap().len(), 5);
    assert_eq!(administrator_session["authenticated"], true);
    assert_eq!(administrator_session["username"], ADMIN_USERNAME);
    assert_eq!(administrator_session["role"], "admin");
    let administrator_id: String =
        sqlx::query_scalar("SELECT administrator_id FROM _common_administrators")
            .fetch_one(&pool)
            .await
            .expect("persisted administrator id");
    assert_eq!(administrator_session["user_id"], administrator_id);
    let admin_csrf = administrator_session["csrf_token"]
        .as_str()
        .expect("admin CSRF token")
        .to_owned();
    let mut missing_csrf = json_request(
        Method::POST,
        "/api/v1/admin/users",
        json!({}),
        None,
        Some((&admin_cookie, &admin_csrf)),
    );
    missing_csrf.headers_mut().remove("x-csrf-token");
    let rejected = send(&app, missing_csrf, StatusCode::FORBIDDEN).await;
    assert_eq!(json_body(rejected).await["code"], "auth.csrf_rejected");
    send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/admin/users",
            json!({
                "username": "loose.admin.created.user@example.test",
                "password": PASSWORD,
                "name": "Loose Admin DTO",
                "storage_path": "blobs/loose-admin-dto",
                "quota_bytes": 1,
                "role": "user"
            }),
            None,
            Some((&admin_cookie, &admin_csrf)),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts")
            .fetch_one(&pool)
            .await
            .expect("count accounts after rejected admin DTO"),
        0
    );
    assert_eq!(storage_snapshot(&workspace.data()), empty_storage);

    let created_account = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/api/v1/admin/users",
                json!({"username": USERNAME, "password": PASSWORD, "display_name": "Media Owner"}),
                None,
                Some((&admin_cookie, &admin_csrf)),
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let account_id = Uuid::from_str(created_account["id"].as_str().unwrap()).unwrap();
    let admin_logs = json_body(
        send(
            &app,
            json_request(
                Method::GET,
                "/api/v1/admin/logs",
                json!({}),
                None,
                Some((&admin_cookie, &admin_csrf)),
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(admin_logs["logs"][0]["action"], "account.create");
    assert_eq!(admin_logs["logs"][0]["entity_id"], account_id.to_string());
    let storage_path: String = sqlx::query_scalar("SELECT storage_path FROM accounts WHERE id=?")
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .expect("created instance storage path");
    let generated_username: String = sqlx::query_scalar("SELECT username FROM accounts WHERE id=?")
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .expect("created internal storage identity");
    assert_eq!(generated_username, USERNAME);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT quota_bytes FROM accounts WHERE id=?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .expect("default instance quota"),
        100 * 1024 * 1024 * 1024_i64
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM devices")
            .fetch_one(&pool)
            .await
            .expect("account creation does not enroll a device"),
        0
    );

    for invalid_storage_path in [
        "/tmp/ana-server-outside",
        "../ana-server-outside",
        "blobs//invalid",
        "uploads/account",
    ] {
        send(
            &app,
            json_request(
                Method::PUT,
                format!("/api/v1/admin/users/{account_id}"),
                json!({
                    "username": generated_username,
                    "display_name": "Media Owner",
                    "storage_path": invalid_storage_path,
                    "quota_bytes": 10_000_000
                }),
                None,
                Some((&admin_cookie, &admin_csrf)),
            ),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }

    send(
        &app,
        json_request(
            Method::PUT,
            format!("/api/v1/admin/users/{account_id}"),
            json!({
                "username": generated_username,
                "display_name": "Media Owner Updated",
                "storage_path": storage_path,
                "quota_bytes": 10_000_000
            }),
            None,
            Some((&admin_cookie, &admin_csrf)),
        ),
        StatusCode::OK,
    )
    .await;

    send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/admin/instances",
            json!({"name": "Removed two-step account creation"}),
            None,
            Some((&admin_cookie, &admin_csrf)),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    send(
        &app,
        json_request(
            Method::POST,
            format!("/api/v1/admin/users/{account_id}/instances"),
            json!({"name": "Removed second creation step"}),
            None,
            Some((&admin_cookie, &admin_csrf)),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    let disposable = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/api/v1/admin/users",
                json!({"username": "disposable@example.test", "password": PASSWORD, "display_name": "Disposable Account"}),
                None,
                Some((&admin_cookie, &admin_csrf)),
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let disposable_account_id = Uuid::from_str(disposable["id"].as_str().unwrap()).unwrap();
    let disposable_login = json_body(send(&app, json_request(
        Method::POST, "/v1/auth/login", json!({"username":"disposable@example.test","password":PASSWORD,"device_name":"Disposable Phone","platform":"test"}), None, None,
    ), StatusCode::OK).await).await;
    let disposable_id = Uuid::from_str(disposable_login["device_id"].as_str().unwrap()).unwrap();
    let disposable_username: String =
        sqlx::query_scalar("SELECT username FROM accounts WHERE id=?")
            .bind(disposable_account_id)
            .fetch_one(&pool)
            .await
            .expect("disposable internal username");
    send(
        &app,
        json_request(
            Method::PUT,
            format!("/api/v1/admin/users/{disposable_account_id}"),
            json!({
                "username": disposable_username,
                "display_name": "Disposable Account",
                "storage_path": format!("{storage_path}/nested"),
                "quota_bytes": 1
            }),
            None,
            Some((&admin_cookie, &admin_csrf)),
        ),
        StatusCode::CONFLICT,
    )
    .await;
    for (method, suffix, expected_accounts) in [
        (Method::POST, "/revoke", 2_i64),
        (Method::POST, "/revoke", 2_i64),
        (Method::DELETE, "", 2_i64),
    ] {
        send(
            &app,
            json_request(
                method,
                format!("/api/v1/admin/instances/{disposable_id}{suffix}"),
                json!({}),
                None,
                Some((&admin_cookie, &admin_csrf)),
            ),
            StatusCode::NO_CONTENT,
        )
        .await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM accounts")
                .fetch_one(&pool)
                .await
                .expect("account count after device changes"),
            expected_accounts
        );
    }
    send(
        &app,
        json_request(
            Method::POST,
            "/v1/auth/login",
            json!({"username":"unknown.user@example.test","password":PASSWORD,"device_name":"Unknown","platform":"test"}),
            None,
            None,
        ),
        StatusCode::UNAUTHORIZED,
    ).await;
    let login = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/auth/login",
                json!({
                    "username": USERNAME,
                    "password": PASSWORD,
                    "device_name": "Test Phone",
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
    assert_eq!(login["account_id"], account_id.to_string());
    let bearer = login["bearer_token"]
        .as_str()
        .expect("login bearer token")
        .to_owned();
    sqlx::query("UPDATE devices SET last_seen_at = '2000-01-01 00:00:00'")
        .execute(&pool)
        .await
        .expect("set device observation sentinel");

    let pre_upload_storage = storage_snapshot(&workspace.data());
    for rejected_upload in [
        json!({
            "source_asset_id": "unsupported-asset",
            "source_resource_id": "unsupported-resource",
            "media_kind": "photo",
            "role": "primary",
            "filename": "unsupported.jpg",
            "mime_type": "image/jpeg",
            "source_created_at_ms": 1_700_000_000_000_i64,
            "plaintext_size": 1,
            "dedup_token": "unsupported",
            "wrapped_key": "unsupported",
            "key_nonce": "unsupported",
            "nonce_prefix": "unsupported",
            "metadata_nonce": null,
            "metadata_ciphertext": null,
            "parts": [{
                "index": 0,
                "ciphertext_size": 1,
                "ciphertext_blake3": "0".repeat(64)
            }]
        }),
        json!({
            "source_asset_id": "loose-asset",
            "source_resource_id": "loose-resource",
            "media_kind": "photo",
            "role": "primary",
            "filename": "loose.jpg",
            "mime_type": "image/jpeg",
            "source_created_at_ms": 1_700_000_000_000_i64,
            "storage_encoding": "plain-v1",
            "content_size": 1,
            "content_blake3": "0".repeat(64),
            "metadata": null,
            "parts": [{"index": 0, "size": 1, "blake3": "0".repeat(64)}],
            "dedup_token": "unknown-alias"
        }),
    ] {
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/uploads",
                rejected_upload,
                Some(&bearer),
                None,
            ),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    send(
        &app,
        json_request(
            Method::POST,
            "/uploads",
            json!({"unknown_field": true}),
            Some(&bearer),
            None,
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    for table in ["assets", "uploads", "upload_parts", "blobs", "resources"] {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table}"
            )))
            .fetch_one(&pool)
            .await
            .unwrap_or_else(|error| panic!("count {table}: {error}")),
            0,
            "rejected unsupported or malformed upload mutated {table}"
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT last_seen_at FROM devices")
            .fetch_one(&pool)
            .await
            .expect("read rejected upload device observation"),
        "2000-01-01 00:00:00",
        "rejected upload DTO recorded device use"
    );
    assert_eq!(storage_snapshot(&workspace.data()), pre_upload_storage);

    let content = b"ana-server-sqlite-regression";
    let content_hash = blake3::hash(content).to_hex().to_string();
    let created_upload = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/uploads",
                json!({
                    "source_asset_id": "asset-1",
                    "source_resource_id": "resource-1",
                    "media_kind": "photo",
                    "role": "primary",
                    "filename": "photo.jpg",
                    "mime_type": "image/jpeg",
                    "source_created_at_ms": 1_750_000_000_000_i64,
                    "storage_encoding": "plain-v1",
                    "content_size": content.len(),
                    "content_blake3": content_hash,
                    "metadata": {"favorite": false},
                    "parts": [{
                        "index": 0,
                        "size": content.len(),
                        "blake3": content_hash
                    }]
                }),
                Some(&bearer),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let upload_id = Uuid::from_str(
        created_upload["upload_id"]
            .as_str()
            .expect("created upload id"),
    )
    .expect("valid upload id");

    send(
        &app,
        authorized_request(
            Method::PUT,
            format!("/v1/uploads/{upload_id}/parts/0"),
            &bearer,
            Body::from(content.as_slice()),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let staged_storage = storage_snapshot(&workspace.data());
    sqlx::query("UPDATE devices SET last_seen_at = '2000-01-02 00:00:00'")
        .execute(&pool)
        .await
        .expect("reset device observation sentinel");
    let staged_state: String = sqlx::query_scalar("SELECT commit_state FROM uploads WHERE id = ?")
        .bind(upload_id)
        .fetch_one(&pool)
        .await
        .expect("read staged upload state");
    send(
        &app,
        authorized_request(
            Method::POST,
            format!("/v1/uploads/{upload_id}/complete"),
            &bearer,
            Body::empty(),
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
    )
    .await;
    send(
        &app,
        json_request(
            Method::POST,
            format!("/v1/uploads/{upload_id}/complete"),
            json!({"unknown_field": true}),
            Some(&bearer),
            None,
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT commit_state FROM uploads WHERE id = ?")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .expect("read upload state after rejected complete DTO"),
        staged_state
    );
    assert_eq!(
        table_counts(&pool, &["blobs", "resources"]).await,
        vec![0, 0]
    );
    assert_eq!(storage_snapshot(&workspace.data()), staged_storage);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT last_seen_at FROM devices")
            .fetch_one(&pool)
            .await
            .expect("read rejected completion device observation"),
        "2000-01-02 00:00:00",
        "rejected completion DTO recorded device use"
    );
    let completed = json_body(
        send(
            &app,
            empty_action_request(
                Method::POST,
                format!("/v1/uploads/{upload_id}/complete"),
                &bearer,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let asset_id = Uuid::from_str(completed["asset_id"].as_str().expect("completed asset id"))
        .expect("valid asset id");
    let resource_id = Uuid::from_str(
        completed["resource_id"]
            .as_str()
            .expect("completed resource id"),
    )
    .expect("valid resource id");
    let content_response = send(
        &app,
        authorized_request(
            Method::GET,
            format!("/v1/resources/{resource_id}/content"),
            &bearer,
            Body::empty(),
        ),
        StatusCode::OK,
    )
    .await;
    let downloaded = to_bytes(content_response.into_body(), 1024 * 1024)
        .await
        .expect("read downloaded blob");
    assert_eq!(downloaded.as_ref(), content);
    let persisted_blob_key: String =
        sqlx::query_scalar("SELECT storage_path FROM blobs WHERE account_id = ?")
            .bind(account_id)
            .fetch_one(&pool)
            .await
            .expect("read persisted blob key");
    assert!(persisted_blob_key.starts_with(&format!("{storage_path}/")));
    assert!(!Path::new(&persisted_blob_key).is_absolute());

    let default_timeline = get_json(&app, "/v1/timeline", &bearer).await;
    assert_eq!(default_timeline["items"].as_array().map(Vec::len), Some(1));

    let updated_asset = json_body(
        send(
            &app,
            json_request(
                Method::PATCH,
                format!("/v1/assets/{asset_id}"),
                json!({"favorite": true, "archived": true}),
                Some(&bearer),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(updated_asset["favorite"], true);
    assert_eq!(updated_asset["archived"], true);

    sqlx::query("UPDATE devices SET last_seen_at = '2000-01-03 00:00:00'")
        .execute(&pool)
        .await
        .expect("reset device observation sentinel");

    send(
        &app,
        json_request(
            Method::POST,
            format!("/v1/assets/{asset_id}/trash"),
            json!({"unknown_field": true}),
            Some(&bearer),
            None,
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM assets WHERE id = ? AND deleted_at IS NOT NULL"
        )
        .bind(asset_id)
        .fetch_one(&pool)
        .await
        .expect("check rejected trash DTO"),
        0
    );

    send(
        &app,
        authorized_request(
            Method::GET,
            "/v1/timeline?unknown_parameter=true",
            &bearer,
            Body::empty(),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT last_seen_at FROM devices")
            .fetch_one(&pool)
            .await
            .expect("read rejected action device observation"),
        "2000-01-03 00:00:00",
        "rejected action or query recorded device use"
    );

    send(
        &app,
        empty_action_request(
            Method::POST,
            format!("/v1/assets/{asset_id}/trash"),
            &bearer,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    let trashed = get_json(&app, "/v1/timeline?trashed=true", &bearer).await;
    assert_eq!(trashed["items"].as_array().map(Vec::len), Some(1));
    send(
        &app,
        empty_action_request(
            Method::POST,
            format!("/v1/assets/{asset_id}/restore"),
            &bearer,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;

    let album = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/albums",
                json!({
                    "source_album_id": "album-1",
                    "name": "Regression Album",
                    "source_asset_ids": ["asset-1"],
                    "replace_members": true
                }),
                Some(&bearer),
                None,
            ),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    let album_id =
        Uuid::from_str(album["album_id"].as_str().expect("album id")).expect("valid album id");

    let tag = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/v1/tags",
                json!({"name": "regression"}),
                Some(&bearer),
                None,
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let tag_id = Uuid::from_str(tag["tag_id"].as_str().expect("tag id")).expect("valid tag id");
    send(
        &app,
        json_request(
            Method::PUT,
            format!("/v1/tags/{tag_id}/assets"),
            json!({"asset_ids": [asset_id]}),
            Some(&bearer),
            None,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        json_request(
            Method::DELETE,
            format!("/v1/tags/{tag_id}/assets/{asset_id}"),
            json!({"unknown_field": true}),
            Some(&bearer),
            None,
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM tag_assets WHERE tag_id = ? AND asset_id = ?"
        )
        .bind(tag_id)
        .bind(asset_id)
        .fetch_one(&pool)
        .await
        .expect("check rejected tag removal DTO"),
        1
    );
    send(
        &app,
        empty_action_request(
            Method::DELETE,
            format!("/v1/tags/{tag_id}/assets/{asset_id}"),
            &bearer,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    send(
        &app,
        empty_action_request(
            Method::POST,
            format!("/v1/tags/{tag_id}/assets/{asset_id}"),
            &bearer,
        ),
        StatusCode::NO_CONTENT,
    )
    .await;

    let filtered_timeline = get_json(
        &app,
        format!("/v1/timeline?favorite=true&archived=true&album_id={album_id}&tag_id={tag_id}"),
        &bearer,
    )
    .await;
    assert_eq!(filtered_timeline["items"].as_array().map(Vec::len), Some(1));

    let key_name = "备".repeat(100);
    let create_key = |name: &str| {
        json_request(
            Method::POST,
            "/v1/api-keys",
            json!({"name": name}),
            Some(&bearer),
            None,
        )
    };
    send(&app, create_key(&"备".repeat(101)), StatusCode::BAD_REQUEST).await;
    let response = send(
        &app,
        create_key(&format!(" {key_name} ")),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let api_key = json_body(response).await;
    assert_eq!(api_key["name"], key_name);
    let api_token = api_key["token"]
        .as_str()
        .expect("created API token")
        .to_owned();
    let api_keys = get_json(&app, "/v1/api-keys", &api_token).await;
    assert_eq!(api_keys.as_array().map(Vec::len), Some(1));

    let first_audit_page = get_json(&app, "/v1/audit-events?limit=2", &bearer).await;
    assert_eq!(first_audit_page["events"].as_array().map(Vec::len), Some(2));
    let before = first_audit_page["next_sequence"]
        .as_i64()
        .expect("audit pagination cursor");
    let second_audit_page = get_json(
        &app,
        format!("/v1/audit-events?limit=2&before={before}"),
        &bearer,
    )
    .await;
    assert!(
        !second_audit_page["events"]
            .as_array()
            .expect("second audit page")
            .is_empty()
    );
    let changes = get_json(&app, "/v1/sync?after=0", &bearer).await;
    assert!(
        !changes["events"]
            .as_array()
            .expect("sync events")
            .is_empty()
    );

    for table in [
        "accounts",
        "devices",
        "assets",
        "uploads",
        "blobs",
        "resources",
        "albums",
        "album_assets",
        "tags",
        "tag_assets",
        "api_keys",
        "audit_events",
        "account_changes",
    ] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|error| panic!("count {table}: {error}"));
        assert!(count > 0, "expected persisted rows in {table}");
    }
    let foreign_key_violations = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .expect("check foreign keys");
    assert!(foreign_key_violations.is_empty());
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&pool)
        .await
        .expect("check SQLite integrity");
    assert_eq!(integrity, "ok");

    drop(app);
    pool.close().await;

    let (restarted_state, restarted_pool) =
        test_state(&workspace.database(), &workspace.data()).await;
    let restarted_app = test_router(restarted_state).await;
    let persisted_timeline = get_json(&restarted_app, "/v1/timeline", &bearer).await;
    assert_eq!(
        persisted_timeline["items"].as_array().map(Vec::len),
        Some(1)
    );
    drop(restarted_app);
    restarted_pool.close().await;
}

#[tokio::test]
async fn upload_manifest_http_budget_accepts_max_parts_and_rejects_oversized_body() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (_, device) = seed_account(&pool, "blobs/manifest-budget", "manifest-budget").await;
    let token = "manifest-budget-device-token";
    sqlx::query("UPDATE devices SET token_hash=? WHERE id=?")
        .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    let app = test_router(state.clone()).await;
    let manifest = json!({"source_asset_id":"asset","source_resource_id":"original","media_kind":"photo","role":"primary",
        "filename":"photo.jpg","mime_type":"image/jpeg","source_created_at_ms":0,"storage_encoding":"plain-v1",
        "content_size":4096,"content_blake3":"a".repeat(64),"metadata":{"description":"x".repeat(64*1024-32)},
        "parts":(0..4096).map(|index|json!({"index":index,"size":1,"blake3":"b".repeat(64)})).collect::<Vec<_>>()});
    assert!(serde_json::to_vec(&manifest).unwrap().len() > 64 * 1024);
    let accepted = json_body(
        send(
            &app,
            json_request(Method::POST, "/v1/uploads", manifest, Some(token), None),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(accepted["missing_parts"].as_array().unwrap().len(), 4096);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/uploads")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(vec![b' '; 1024 * 1024 + 1]))
        .unwrap();
    let rejected = json_body(send(&app, request, StatusCode::PAYLOAD_TOO_LARGE).await).await;
    assert_eq!(rejected["retryable"], false);
    drop(app);
    close_test_state(state, pool).await;
}
