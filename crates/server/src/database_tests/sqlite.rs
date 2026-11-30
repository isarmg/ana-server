use super::*;

#[tokio::test]
async fn runtime_opens_and_locks_the_database_below_a_literal_data_directory() {
    use crate::{runtime_lock::RuntimeLock, runtime_validation};
    use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt as _};

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("root");
    let data_dir = temporary.path().join("state #?%20");
    for path in [&root, &root.join("logs"), &root.join("run"), &data_dir] {
        DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    let expected_path = data_dir.join("ana-server.sqlite3");
    let (state, pool) = test_state(&expected_path, &data_dir.join("media")).await;
    let mut config = (*state.config).clone();
    config.root = root;
    drop(state);
    pool.close().await;

    let (directory, database_path) = runtime_validation::open_runtime_inputs(&config).unwrap();
    assert_eq!(database_path, expected_path);
    let _instance_lock = directory.try_instance_lock().unwrap();
    let runtime_lock = RuntimeLock::acquire(&database_path, &config.storage_dir).unwrap();
    assert!(
        data_dir
            .join(".ana-server.sqlite3.ana-server.lock")
            .is_file()
    );
    runtime_validation::validate_database(&config, database_path)
        .await
        .unwrap();
    let pool = database::connect_validated_location(&runtime_lock.database_path().unwrap())
        .await
        .unwrap();
    assert!(database::ready(&pool).await);
    pool.close().await;
}

#[tokio::test]
async fn production_pool_applies_pragmas_and_persists_after_reopen() {
    let workspace = TestWorkspace::new();
    let database_path = workspace.database();
    assert!(!database_path.exists());

    database::initialize(&database_path).expect("explicit production initialization");
    let pool = database::connect(&database_path)
        .await
        .expect("connect production SQLite pool");
    assert!(database_path.is_file());

    let mut first = pool.acquire().await.expect("acquire first connection");
    let mut second = pool.acquire().await.expect("acquire second connection");
    for connection in [&mut *first, &mut *second] {
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut *connection)
            .await
            .expect("read journal mode");
        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&mut *connection)
            .await
            .expect("read foreign key setting");
        let busy_timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(&mut *connection)
            .await
            .expect("read busy timeout");
        let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&mut *connection)
            .await
            .expect("read synchronous setting");

        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
        assert_eq!(foreign_keys, 1);
        assert_eq!(busy_timeout, 5_000);
        assert_eq!(synchronous, 2);
    }
    drop(first);
    drop(second);

    let invalid_foreign_key = sqlx::query(
        "INSERT INTO devices(\
             id, account_id, name, platform, token_hash, created_at, last_seen_at\
         ) VALUES (?, ?, 'invalid', 'test', ?, datetime('now'), datetime('now'))",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(vec![7_u8; 32])
    .execute(&pool)
    .await;
    assert!(
        matches!(invalid_foreign_key, Err(sqlx::Error::Database(_))),
        "foreign key enforcement must reject an orphan device"
    );

    let account_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO accounts(\
             id, username, display_name, storage_path, quota_bytes, created_at\
         ) VALUES (?, 'persistent.user@example.test', 'Persistent User', 'blobs/persistent', 1, datetime('now'))",
    )
    .bind(account_id)
    .execute(&pool)
    .await
    .expect("insert persistent account");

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

    // Wait for each SQLite worker rather than a released pool-return permit
    // before the read-only current-state validator reopens this generation.
    let mut connections = Vec::new();
    while connections.len() < pool.size() as usize {
        connections.push(pool.acquire().await.expect("drain fixture connection"));
    }
    let closed = pool.close();
    for connection in connections {
        connection
            .close()
            .await
            .expect("close fixture SQLite worker");
    }
    closed.await;
    let reopened = database::connect(&database_path)
        .await
        .expect("reopen production SQLite pool");
    let persisted: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM accounts WHERE id = ? AND username = ?")
            .bind(account_id)
            .bind("persistent.user@example.test")
            .fetch_one(&reopened)
            .await
            .expect("read persistent account");
    assert_eq!(persisted, 1);
    reopened.close().await;
}
