//! Real SQLite and HTTP fixtures shared by the server feature tests.

mod account_login_tests;
mod admin_profile_tests;
mod administrator_access;
mod administrator_queries;
mod delete_cleanup_tests;
mod media_collections;
mod media_queries;
mod sqlite;
mod staging_cleanup_tests;
mod storage_reclamation;
mod tag_limit_tests;
mod upload_recovery;
mod upload_retry_tests;
mod wire;

use std::{path::Path, path::PathBuf, str::FromStr};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, Response, StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::SqlitePool;
use tower::ServiceExt;
use uuid::Uuid;

use ana_protocol::{CreateUploadRequest, MediaKind, StorageEncoding, UploadPartSpec};

use crate::{
    admin, api_access,
    auth::AuthContext,
    config::Config,
    database, library,
    routes::{AppState, router},
    storage::LocalStorage,
    upload_commit,
    upload_commit::CommitFailpoint,
};

const ADMIN_USERNAME: &str = "test.admin@example.test";
const ADMIN_PASSWORD: &str = "test-admin-password";
const USERNAME: &str = "media.owner@example.test";
const PASSWORD: &str = "correct-horse-battery-staple";

struct TestWorkspace {
    root: PathBuf,
}

impl TestWorkspace {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ana-server-sqlite-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create test workspace");
        Self { root }
    }

    fn database(&self) -> PathBuf {
        self.root.join("ana-server.db")
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn storage_snapshot(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    fn visit(root: &Path, current: &Path, entries: &mut Vec<(String, Option<Vec<u8>>)>) {
        let mut children = std::fs::read_dir(current)
            .expect("read storage directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect storage entries");
        children.sort_by_key(std::fs::DirEntry::file_name);
        for child in children {
            let path = child.path();
            let relative = path
                .strip_prefix(root)
                .expect("storage entry below root")
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = child.metadata().expect("read storage metadata");
            if metadata.is_dir() {
                entries.push((relative, None));
                visit(root, &path, entries);
            } else if metadata.is_file() {
                entries.push((
                    relative,
                    Some(std::fs::read(&path).expect("read storage file")),
                ));
            } else {
                panic!(
                    "unexpected special file in test storage: {}",
                    path.display()
                );
            }
        }
    }

    let mut entries = Vec::new();
    visit(root, root, &mut entries);
    entries
}

async fn table_counts(pool: &SqlitePool, tables: &[&str]) -> Vec<i64> {
    let mut counts = Vec::with_capacity(tables.len());
    for table in tables {
        let count =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(pool)
                .await
                .unwrap_or_else(|error| panic!("count {table}: {error}"));
        counts.push(count);
    }
    counts
}

async fn test_state(database: &Path, data: &Path) -> (AppState, SqlitePool) {
    if !database.exists() {
        database::initialize(database).expect("explicit test initialization");
    }
    let pool = database::connect(database)
        .await
        .expect("connect test SQLite");
    let storage = LocalStorage::new(data.to_path_buf())
        .await
        .expect("create test storage");
    let config = Config {
        root: database.parent().unwrap().join("root"),
        data_dir: database.parent().unwrap().to_path_buf(),
        storage_dir: data.to_path_buf(),
        log_level: "info".into(),
        bind: "127.0.0.1:0".parse().expect("test bind address"),
        max_part_bytes: 1024 * 1024,
        upload_global_concurrency: 16,
        upload_per_instance_concurrency: 4,
        metrics_token: None,
        development: true,
    };
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&config.data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let service = crate::platform::admin_core::AdministratorService::new(
        crate::platform::admin_sqlite::SqliteAdministratorStore::new(pool.clone()),
    );
    use crate::platform::admin_core::AdministratorStore as _;
    if service.store().administrator_count().await.unwrap() == 0 {
        crate::test_support::seed_administrator(
            &service,
            ADMIN_USERNAME,
            ADMIN_PASSWORD,
            crate::runtime_validation::current_time_micros().unwrap(),
        )
        .await
        .unwrap();
    }
    let state = crate::startup::build_state(&config, pool.clone(), storage);
    upload_commit::reconcile_all(&state)
        .await
        .expect("reconcile uploads on test startup");
    (state, pool)
}

async fn test_router(state: AppState) -> Router {
    let runtime = crate::platform::server_runtime::ServerRuntime::builder("ana-server")
        .build()
        .expect("build test runtime");
    router(state, runtime.handle())
        .expect("build current product router")
        .layer(axum::middleware::from_fn(
            crate::platform::server_http::request_context_middleware,
        ))
}

fn json_request(
    method: Method,
    uri: impl AsRef<str>,
    body: Value,
    bearer: Option<&str>,
    browser: Option<(&str, &str)>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri.as_ref())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("sec-fetch-site", "same-origin");
    if uri.as_ref() == "/v1/uploads" {
        builder = builder.header("x-upload-operation", Uuid::new_v4().to_string());
    }
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some((cookie, csrf)) = browser {
        builder = builder
            .header(header::COOKIE, cookie)
            .header("x-csrf-token", csrf);
    }
    builder
        .body(Body::from(body.to_string()))
        .expect("build JSON request")
}

fn authorized_request(
    method: Method,
    uri: impl AsRef<str>,
    bearer: &str,
    body: Body,
) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri.as_ref())
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(body)
        .expect("build authorized request")
}

async fn send(app: &Router, request: Request<Body>, expected: StatusCode) -> Response<Body> {
    let request_description = format!("{} {}", request.method(), request.uri());
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("router should respond");
    if response.status() != expected {
        let status = response.status();
        let body = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("read error response");
        panic!(
            "unexpected response status for {request_description}: expected {expected}, got {status}: {}",
            String::from_utf8_lossy(&body)
        );
    }
    response
}

async fn json_body(response: Response<Body>) -> Value {
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read JSON response");
    serde_json::from_slice(&body).expect("decode JSON response")
}

struct AdministratorSession {
    cookie: String,
    csrf: String,
}

impl AdministratorSession {
    fn request(&self, method: Method, uri: impl AsRef<str>, body: Value) -> Request<Body> {
        json_request(method, uri, body, None, Some((&self.cookie, &self.csrf)))
    }
}

async fn sign_in_administrator(app: &Router) -> AdministratorSession {
    let response = send(
        app,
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
    let (cookie, _) = response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("read administrator cookie")
        .split_once(';')
        .expect("administrator cookie includes attributes");
    let cookie = cookie.to_owned();
    let csrf = json_body(response).await["csrf_token"]
        .as_str()
        .expect("administrator session includes a CSRF token")
        .to_owned();
    AdministratorSession { cookie, csrf }
}

async fn get_json(app: &Router, uri: impl AsRef<str>, bearer: &str) -> Value {
    let response = send(
        app,
        authorized_request(Method::GET, uri, bearer, Body::empty()),
        StatusCode::OK,
    )
    .await;
    json_body(response).await
}

fn empty_action_request(method: Method, uri: impl AsRef<str>, bearer: &str) -> Request<Body> {
    json_request(method, uri, json!({}), Some(bearer), None)
}

async fn seed_account(pool: &SqlitePool, storage_path: &str, suffix: &str) -> (Uuid, Uuid) {
    let account_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO accounts(
            id, username, display_name, storage_path, quota_bytes, created_at
        ) VALUES (?, ?, ?, ?, 100000000, datetime('now'))
        "#,
    )
    .bind(account_id)
    .bind(format!(
        "commit.account.{}@example.test",
        suffix.replace('-', ".")
    ))
    .bind(format!("Commit Account {suffix}"))
    .bind(storage_path)
    .execute(pool)
    .await
    .expect("insert commit test account");
    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO devices(
            id, account_id, name, platform, token_hash, status, created_at, last_seen_at
        ) VALUES (?, ?, ?, 'test', ?, 'active', datetime('now'), datetime('now'))
        "#,
    )
    .bind(device_id)
    .bind(account_id)
    .bind(format!("Commit Device {suffix}"))
    .bind(
        blake3::hash(format!("token-{suffix}").as_bytes())
            .as_bytes()
            .to_vec(),
    )
    .execute(pool)
    .await
    .expect("insert commit test device");
    (account_id, device_id)
}

async fn seed_received_upload(
    state: &AppState,
    account_id: Uuid,
    device_id: Uuid,
    content: &[u8],
    suffix: &str,
) -> Uuid {
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO assets(
            id, account_id, device_id, source_asset_id, media_kind, source_created_at_ms,
            created_at, updated_at
        ) VALUES (?, ?, ?, ?, 'photo', 1, datetime('now'), datetime('now'))
        "#,
    )
    .bind(asset_id)
    .bind(account_id)
    .bind(device_id)
    .bind(format!("commit-asset-{suffix}"))
    .execute(&state.pool)
    .await
    .expect("insert commit test asset");

    let content_hash = blake3::hash(content).to_hex().to_string();
    let part = UploadPartSpec {
        index: 0,
        size: content.len() as u64,
        blake3: content_hash.clone(),
    };
    let request = CreateUploadRequest {
        source_asset_id: format!("commit-asset-{suffix}"),
        source_resource_id: format!("commit-resource-{suffix}"),
        media_kind: MediaKind::Photo,
        role: "primary".to_owned(),
        filename: format!("{suffix}.jpg"),
        mime_type: "image/jpeg".to_owned(),
        source_created_at_ms: 1,
        storage_encoding: StorageEncoding::PlainV1,
        content_size: content.len() as u64,
        content_blake3: content_hash,
        metadata: None,
        parts: vec![part.clone()],
    };
    let upload_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO uploads(
            id, account_id, device_id, asset_id, source_resource_id, content_blake3, request,
            created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, datetime('now'), datetime('now'))
        "#,
    )
    .bind(upload_id)
    .bind(account_id)
    .bind(device_id)
    .bind(asset_id)
    .bind(&request.source_resource_id)
    .bind(&request.content_blake3)
    .bind(serde_json::to_value(&request).expect("serialize commit request"))
    .execute(&state.pool)
    .await
    .expect("insert commit test upload");
    sqlx::query(
        r#"
        INSERT INTO upload_parts(
            upload_id, part_index, expected_size, expected_blake3
        ) VALUES (?, 0, ?, ?)
        "#,
    )
    .bind(upload_id)
    .bind(i64::try_from(part.size).expect("part size fits SQLite"))
    .bind(&part.blake3)
    .execute(&state.pool)
    .await
    .expect("insert commit test part");
    state
        .storage
        .put_part(upload_id, &part, Body::from(content.to_vec()), 1024 * 1024)
        .await
        .expect("persist commit test part");
    sqlx::query(
        "UPDATE upload_parts SET received_size = expected_size, received_at = datetime('now') WHERE upload_id = ? AND part_index = 0",
    )
    .bind(upload_id)
    .execute(&state.pool)
    .await
    .expect("mark commit test part received");
    upload_id
}

async fn close_test_state(state: AppState, pool: SqlitePool) {
    drop(pool);
    // A simulated restart shares a process with the old SQLx worker threads.
    // Close each native connection explicitly before opening raw snapshot FDs;
    // a real restarted process already has no surviving source descriptors.
    let native_connections = state.pool.size();
    for _ in 0..native_connections {
        state
            .pool
            .acquire()
            .await
            .expect("drain prior native test connection")
            .close()
            .await
            .expect("close prior native test connection");
    }
    state.pool.close().await;
}
