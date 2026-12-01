use super::*;

#[tokio::test]
async fn administrator_logs_page_every_event_on_the_selected_utc_day() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let app = test_router(state).await;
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
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let csrf = json_body(login).await["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    send(
        &app,
        json_request(
            Method::POST,
            "/api/v1/admin/users",
            json!({"username":"log.fixture@example.test","password":PASSWORD,"display_name":"Log fixture"}),
            None,
            Some((&cookie, &csrf)),
        ),
        StatusCode::CREATED,
    )
    .await;
    send(&app, json_request(Method::POST, "/v1/auth/login",
        json!({"username":"log.fixture@example.test","password":PASSWORD,"device_name":"Fixture Phone","platform":"test"}), None, None,
    ), StatusCode::OK).await;
    let account_id: Uuid = sqlx::query_scalar("SELECT id FROM accounts LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let today: String = sqlx::query_scalar("SELECT date('now')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let yesterday: String = sqlx::query_scalar("SELECT date(?1, '-1 day')")
        .bind(&today)
        .fetch_one(&pool)
        .await
        .unwrap();
    let tomorrow: String = sqlx::query_scalar("SELECT date(?1, '+1 day')")
        .bind(&today)
        .fetch_one(&pool)
        .await
        .unwrap();
    for index in 0..205 {
        sqlx::query("INSERT INTO audit_events(account_id, actor_kind, action, occurred_at) VALUES (?, 'administrator', ?, datetime('now'))")
            .bind(account_id)
            .bind(format!("bulk.{index}"))
            .execute(&pool)
            .await
            .unwrap();
    }
    for (action, date, time) in [
        ("boundary.previous", yesterday.as_str(), "23:59:59"),
        ("boundary.start", today.as_str(), "00:00:00"),
        ("boundary.next", tomorrow.as_str(), "00:00:00"),
    ] {
        let occurred_at: String = sqlx::query_scalar("SELECT datetime(?1 || ' ' || ?2)")
            .bind(date)
            .bind(time)
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO audit_events(account_id, actor_kind, action, occurred_at) VALUES (?, 'administrator', ?, ?)")
            .bind(account_id)
            .bind(action)
            .bind(occurred_at)
            .execute(&pool)
            .await
            .unwrap();
    }
    let get_logs =
        |uri: String| json_request(Method::GET, uri, json!({}), None, Some((&cookie, &csrf)));
    let default =
        json_body(send(&app, get_logs("/api/v1/admin/logs".into()), StatusCode::OK).await).await;
    assert_eq!(default["date"], today);
    assert!(default["previous_cursor"].is_null());
    assert!(default["instance_id"].is_null());
    let mut page = default;
    let mut all_logs = Vec::new();
    loop {
        let logs = page["logs"].as_array().unwrap();
        assert!(logs.len() <= 50);
        all_logs.extend(logs.iter().cloned());
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        let next = json_body(
            send(
                &app,
                get_logs(format!("/api/v1/admin/logs?date={today}&cursor={cursor}")),
                StatusCode::OK,
            )
            .await,
        )
        .await;
        let previous_cursor = next["previous_cursor"].as_str().unwrap();
        let backwards = json_body(
            send(
                &app,
                get_logs(format!(
                    "/api/v1/admin/logs?date={today}&cursor={previous_cursor}"
                )),
                StatusCode::OK,
            )
            .await,
        )
        .await;
        assert_eq!(
            backwards["logs"], page["logs"],
            "previous restores exactly the former page"
        );
        page = next;
    }
    assert_eq!(
        all_logs.len(),
        208,
        "every record is reachable through bounded pages"
    );
    assert!(
        all_logs
            .windows(2)
            .all(|logs| logs[0]["sequence"].as_i64().unwrap()
                > logs[1]["sequence"].as_i64().unwrap()),
        "same-time events must not repeat or disappear"
    );
    assert!(all_logs.iter().all(
        |log| log["occurred_at"].as_str().unwrap().starts_with(&today)
            && log["occurred_at"].as_str().unwrap().ends_with('Z')
    ));
    assert!(all_logs.iter().any(|log| log["action"] == "bulk.0"));
    assert!(all_logs.iter().any(|log| log["action"] == "boundary.start"));
    assert!(
        !all_logs
            .iter()
            .any(|log| log["action"] == "boundary.previous" || log["action"] == "boundary.next")
    );
    for cursor in [
        "bad".to_owned(),
        format!("{today}:all:older:0"),
        format!("{today}:all:older:01"),
        format!("{today}:all:newer:9223372036854775808"),
        format!("{yesterday}:all:older:1"),
    ] {
        send(
            &app,
            get_logs(format!("/api/v1/admin/logs?date={today}&cursor={cursor}")),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    send(
        &app,
        get_logs(format!("/api/v1/admin/logs?cursor={today}:all:older:1")),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let empty = json_body(
        send(
            &app,
            get_logs(format!(
                "/api/v1/admin/logs?date={today}&cursor={today}:all:older:1"
            )),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert!(empty["logs"].as_array().unwrap().is_empty());
    assert!(empty["next_cursor"].is_null() && empty["previous_cursor"].is_null());

    let device_id: Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE account_id=?")
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let api_key_id = Uuid::new_v4();
    sqlx::query("INSERT INTO api_keys(id,account_id,device_id,name,prefix,token_hash,created_at) VALUES(?,?,?,'fixture','fixture',?,datetime('now'))")
        .bind(api_key_id).bind(account_id).bind(device_id).bind(vec![1_u8;32]).execute(&pool).await.unwrap();
    for (actor_kind, actor_id, action) in [
        ("device", device_id, "instance.device"),
        ("api_key", api_key_id, "instance.key"),
        ("device", Uuid::new_v4(), "instance.other"),
    ] {
        sqlx::query("INSERT INTO audit_events(account_id,actor_kind,actor_id,action,occurred_at) VALUES(?,?,?,?,datetime('now'))")
            .bind(account_id).bind(actor_kind).bind(actor_id).bind(action).execute(&pool).await.unwrap();
    }
    let filtered = json_body(
        send(
            &app,
            get_logs(format!(
                "/api/v1/admin/logs?date={today}&instance_id={device_id}"
            )),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(filtered["instance_id"], device_id.to_string());
    let actions: Vec<_> = filtered["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|log| log["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["instance.key", "instance.device", "account.login"],
        "account ownership alone must not leak other instance events"
    );
    send(
        &app,
        get_logs(format!(
            "/api/v1/admin/logs?date={today}&instance_id={device_id}&cursor={today}:all:older:1"
        )),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let unknown = json_body(
        send(
            &app,
            get_logs(format!(
                "/api/v1/admin/logs?date={today}&instance_id={}",
                Uuid::new_v4()
            )),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert!(unknown["logs"].as_array().unwrap().is_empty());

    let previous = json_body(
        send(
            &app,
            get_logs(format!("/api/v1/admin/logs?date={yesterday}")),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(previous["date"], yesterday);
    assert_eq!(previous["logs"].as_array().unwrap().len(), 1);
    assert_eq!(previous["logs"][0]["action"], "boundary.previous");
    let next = json_body(
        send(
            &app,
            get_logs(format!("/api/v1/admin/logs?date={tomorrow}")),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(next["logs"].as_array().unwrap().len(), 1);
    assert_eq!(next["logs"][0]["action"], "boundary.next");
    for date in ["2025-02-29", "2026-13-01", "0000-01-01"] {
        send(
            &app,
            get_logs(format!("/api/v1/admin/logs?date={date}")),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    for query in [
        "start_date=2022-02-01",
        "end_date=2023-02-02",
        "start_date=2023-02-02&end_date=2022-02-01",
        "start_date=2022-02-29&end_date=2023-02-02",
        "start_date=0000-01-01&end_date=2023-02-02",
        "date=2022-02-01&start_date=2022-02-01&end_date=2023-02-02",
    ] {
        send(
            &app,
            get_logs(format!("/api/v1/admin/logs?{query}")),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let mut ranged = Vec::new();
    let mut cursor = None;
    loop {
        let suffix = cursor
            .as_ref()
            .map(|cursor| format!("&cursor={cursor}"))
            .unwrap_or_default();
        let page = json_body(
            send(
                &app,
                get_logs(format!(
                    "/api/v1/admin/logs?start_date={yesterday}&end_date={today}{suffix}"
                )),
                StatusCode::OK,
            )
            .await,
        )
        .await;
        assert_eq!(page["date"], yesterday);
        assert_eq!(page["end_date"], today);
        ranged.extend(page["logs"].as_array().unwrap().iter().cloned());
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        let Some(next) = &cursor else {
            break;
        };
        send(
            &app,
            get_logs(format!(
                "/api/v1/admin/logs?start_date={yesterday}&end_date={tomorrow}&cursor={next}"
            )),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    assert!(
        ranged
            .iter()
            .any(|row| row["action"] == "boundary.previous")
    );
    assert!(ranged.iter().any(|row| row["action"] == "boundary.start"));
    assert!(!ranged.iter().any(|row| row["action"] == "boundary.next"));
    let unique: std::collections::HashSet<_> = ranged
        .iter()
        .map(|row| row["sequence"].as_i64().unwrap())
        .collect();
    assert_eq!(unique.len(), ranged.len());
}

#[tokio::test]
async fn administrator_overview_chooses_each_accounts_representative_device() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let (owner, old_device) = seed_account(&pool, "blobs/representative", "representative").await;
    let (other, other_device) =
        seed_account(&pool, "blobs/representative-other", "representative-other").await;
    let (empty, empty_device) =
        seed_account(&pool, "blobs/representative-empty", "representative-empty").await;
    sqlx::query("DELETE FROM devices WHERE id=?")
        .bind(empty_device)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE devices SET last_seen_at='2000-01-01 00:00:00' WHERE id=?")
        .bind(old_device)
        .execute(&pool)
        .await
        .unwrap();

    let winner = Uuid::from_u128(1);
    for (id, status, last_seen) in [
        (Uuid::from_u128(2), "active", "2025-01-01 00:00:00"),
        (winner, "active", "2025-01-01 00:00:00"),
        (Uuid::from_u128(3), "revoked", "2099-01-01 00:00:00"),
    ] {
        sqlx::query(
            "INSERT INTO devices(id,account_id,name,platform,status,created_at,last_seen_at) \
             VALUES(?,?,'candidate','test',?,datetime('now'),?)",
        )
        .bind(id)
        .bind(owner)
        .bind(status)
        .bind(last_seen)
        .execute(&pool)
        .await
        .unwrap();
    }

    let app = test_router(state.clone()).await;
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
    let login_body = json_body(login).await;
    let csrf = login_body["csrf_token"].as_str().unwrap();
    let get = async |uri: &str| {
        let request = json_request(Method::GET, uri, json!({}), None, Some((&cookie, csrf)));
        json_body(send(&app, request, StatusCode::OK).await).await
    };
    let detail_path = format!("/api/v1/admin/users/{owner}");
    let overview_path = "/api/v1/admin/overview";
    let overview = get(overview_path).await;
    fn instances(overview: &Value, account: Uuid) -> &[Value] {
        overview["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|user| user["id"] == account.to_string())
            .unwrap()["instances"]
            .as_array()
            .unwrap()
    }
    let selected = instances(&overview, owner);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0]["id"], winner.to_string());
    assert_eq!(selected[0]["status"], "active");
    assert_eq!(selected[0]["online"], false);
    assert_eq!(instances(&overview, other).len(), 1);
    assert_eq!(
        instances(&overview, other)[0]["id"],
        other_device.to_string()
    );
    assert!(instances(&overview, empty).is_empty());

    let detail = get(&detail_path).await;
    assert_eq!(detail["instances"].as_array().unwrap().len(), 4);
    assert_eq!(selected[0], detail["instances"][0]);

    let (older_token, newer_token) = ("representative-older-device", "representative-newer-device");
    for (id, age, token) in [
        (old_device, "-2 minutes", older_token),
        (winner, "-1 minute", newer_token),
    ] {
        sqlx::query("UPDATE devices SET last_seen_at=datetime('now',?), token_hash=? WHERE id=?")
            .bind(age)
            .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let logout = |token| authorized_request(Method::POST, "/v1/auth/logout", token, Body::empty());
    send(&app, logout(newer_token), StatusCode::NO_CONTENT).await;
    let overview = get(overview_path).await;
    assert_eq!(overview["online_users"], 2);
    let selected = &instances(&overview, owner)[0];
    assert_eq!(selected["online"], true);
    assert_eq!(selected["id"], old_device.to_string());
    let detail = get(&detail_path).await;
    assert_eq!(*selected, detail["instances"][0]);

    send(&app, logout(older_token), StatusCode::NO_CONTENT).await;
    let overview = get(overview_path).await;
    assert_eq!(overview["online_users"], 1);
    let selected = &instances(&overview, owner)[0];
    assert_eq!(selected["online"], false);
    assert_eq!(selected["id"], winner.to_string());
    assert_eq!(*selected, get(&detail_path).await["instances"][0]);
    drop(app);
    close_test_state(state, pool).await;
}

#[tokio::test]
async fn administrator_instance_pages_keep_global_statistics_and_direct_details() {
    let workspace = TestWorkspace::new();
    let (state, pool) = test_state(&workspace.database(), &workspace.data()).await;
    let mut accounts = Vec::new();
    for index in 0..125 {
        let (account_id, device_id) = seed_account(
            &pool,
            &format!("blobs/page-{index}"),
            &format!("page-{index}"),
        )
        .await;
        let display_name = if index % 2 == 0 { "same" } else { "SAME" };
        sqlx::query("UPDATE accounts SET display_name=?,quota_bytes=? WHERE id=?")
            .bind(display_name)
            .bind(if index == 0 { 0_i64 } else { 100_000_000 })
            .bind(account_id)
            .execute(&pool)
            .await
            .unwrap();
        if index % 2 == 1 {
            sqlx::query("UPDATE devices SET last_seen_at=NULL WHERE id=?")
                .bind(device_id)
                .execute(&pool)
                .await
                .unwrap();
        }
        accounts.push((account_id, device_id, display_name));
    }
    accounts.sort_by_key(|(id, _, name)| (*name, *id));
    let (last_account, last_device, _) = *accounts.last().unwrap();
    let stored = b"stored outside the first page";
    let upload =
        seed_received_upload(&state, last_account, last_device, stored, "page-stored").await;
    upload_commit::complete(&state, upload, last_account)
        .await
        .unwrap();
    let pending = b"reserved outside the first page";
    seed_received_upload(&state, last_account, last_device, pending, "page-pending").await;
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
    let csrf = json_body(login).await["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let get = |uri: String| json_request(Method::GET, uri, json!({}), None, Some((&cookie, &csrf)));
    let first =
        json_body(send(&app, get("/api/v1/admin/overview".into()), StatusCode::OK).await).await;
    assert!(first["previous_cursor"].is_null());
    assert!(
        first["users"]
            .as_array()
            .unwrap()
            .iter()
            .all(|user| user["used_bytes"] == 0 && user["pending_bytes"] == 0)
    );
    let mut page = first.clone();
    let mut ids = Vec::new();
    for index in 0..3 {
        let users = page["users"].as_array().unwrap();
        assert_eq!(users.len(), if index == 2 { 25 } else { 50 });
        assert_eq!(page["total_users"], 125);
        assert_eq!(page["online_users"], 63);
        assert_eq!(page["unlimited_users"], 1);
        assert_eq!(page["quota_bytes"], 124 * 100_000_000_i64);
        assert_eq!(page["used_bytes"], stored.len());
        assert_eq!(page["pending_bytes"], pending.len());
        assert!(
            users
                .iter()
                .all(|user| user["instances"].as_array().unwrap().len() == 1)
        );
        ids.extend(
            users
                .iter()
                .map(|user| Uuid::parse_str(user["id"].as_str().unwrap()).unwrap()),
        );
        if index < 2 {
            let next = page["next_cursor"].as_str().unwrap();
            let forward = json_body(
                send(
                    &app,
                    get(format!("/api/v1/admin/overview?cursor={next}")),
                    StatusCode::OK,
                )
                .await,
            )
            .await;
            let back = forward["previous_cursor"].as_str().unwrap();
            let backwards = json_body(
                send(
                    &app,
                    get(format!("/api/v1/admin/overview?cursor={back}")),
                    StatusCode::OK,
                )
                .await,
            )
            .await;
            assert_eq!(backwards["users"], page["users"]);
            page = forward;
        }
    }
    assert_eq!(
        ids,
        accounts.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        "NOCASE ties keep exact-name order, then stable UUID order"
    );
    assert!(page["next_cursor"].is_null());
    let target = accounts[124].0;
    let detail = json_body(
        send(
            &app,
            get(format!("/api/v1/admin/users/{target}")),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(detail["id"], target.to_string());
    assert_eq!(detail["instances"].as_array().unwrap().len(), 1);
    assert_eq!(detail["used_bytes"], stored.len());
    assert_eq!(detail["pending_bytes"], pending.len());
    assert_eq!(page["users"].as_array().unwrap().last(), Some(&detail));
    send(
        &app,
        json_request(
            Method::GET,
            format!("/api/v1/admin/users/{target}"),
            json!({}),
            None,
            None,
        ),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    send(
        &app,
        get(format!("/api/v1/admin/users/{}", Uuid::new_v4())),
        StatusCode::NOT_FOUND,
    )
    .await;
    for cursor in ["", "not-a-cursor", "e30", &"x".repeat(513)] {
        send(
            &app,
            get(format!("/api/v1/admin/overview?cursor={cursor}")),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    send(
        &app,
        get("/api/v1/admin/overview?limit=500".into()),
        StatusCode::BAD_REQUEST,
    )
    .await;
    // Keyset cursors carry the sort value, so deleting their row does not turn
    // continuation into offset drift or require reading the removed record.
    let anchor = accounts[49].0;
    sqlx::query("DELETE FROM accounts WHERE id=?")
        .bind(anchor)
        .execute(&pool)
        .await
        .unwrap();
    let cursor = first["next_cursor"].as_str().unwrap();
    let after_delete = json_body(
        send(
            &app,
            get(format!("/api/v1/admin/overview?cursor={cursor}")),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(after_delete["total_users"], 124);
    assert_eq!(after_delete["users"][0]["id"], accounts[50].0.to_string());
    let created = json_body(
        send(
            &app,
            json_request(
                Method::POST,
                "/api/v1/admin/users",
                json!({"username":"new.same@example.test","password":PASSWORD,"display_name":"same"}),
                None,
                Some((&cookie, &csrf)),
            ),
            StatusCode::CREATED,
        )
        .await,
    )
    .await;
    let created_account = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let created_detail = json_body(
        send(
            &app,
            get(format!("/api/v1/admin/users/{created_account}")),
            StatusCode::OK,
        )
        .await,
    )
    .await;
    assert_eq!(created_detail["instances"], json!([]));
    let refreshed =
        json_body(send(&app, get("/api/v1/admin/overview".into()), StatusCode::OK).await).await;
    assert_eq!(refreshed["total_users"], 125);
    assert!(refreshed["previous_cursor"].is_null());
    let max_exact = (1_i64 << 53) - 1;
    sqlx::query("UPDATE accounts SET quota_bytes=? WHERE id IN (?,?)")
        .bind(max_exact)
        .bind(accounts[0].0)
        .bind(last_account)
        .execute(&pool)
        .await
        .unwrap();
    send(
        &app,
        get("/api/v1/admin/overview".into()),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    let persisted: i64 = sqlx::query_scalar("SELECT quota_bytes FROM accounts WHERE id=?")
        .bind(last_account)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        persisted, max_exact,
        "an unrepresentable aggregate is rejected without rewriting data"
    );
}
