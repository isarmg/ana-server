//! Private test fixtures built from current published DDL and credential primitives.
#![allow(dead_code)]
use ana_server::platform::platform_db;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};
#[path = "administrator.rs"]
mod administrator;
const PRODUCT: &str = "ana-server";
pub async fn initialize_empty(pool: &SqlitePool) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let objects: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'")
            .fetch_one(&mut *tx)
            .await?;
    anyhow::ensure!(objects == 0, "test fixture requires an empty database");
    sqlx::raw_sql(include_str!(
        "../../../../schema/generated/current_schema.sql"
    ))
    .execute(&mut *tx)
    .await?;

    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_micros(),
    )?;
    sqlx::query(platform_db::PLATFORM_METADATA_INSERT_SQL)
        .bind(i64::from(platform_db::PLATFORM_GENERATION))
        .bind(i64::from(platform_db::PLATFORM_SCHEMA_REVISION))
        .bind(platform_db::PROFILE)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let fingerprint = ana_server::platform::sqlite::schema_fingerprint(&mut *tx).await?;
    sqlx::query(ana_server::platform::schema_identity::PRODUCT_METADATA_INSERT_SQL)
        .bind(PRODUCT)
        .bind("v1")
        .bind(2i64)
        .bind(fingerprint)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
pub async fn open_or_initialize(path: &Path) -> anyhow::Result<SqlitePool> {
    let created = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(file) => {
            file.sync_all()?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error.into()),
    };
    if !created {
        anyhow::bail!("test fixture database already exists");
    }
    let connection = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5))
        .synchronous(SqliteSynchronous::Full);
    let pool = SqlitePoolOptions::new()
        .max_connections(16)
        .connect_with(connection)
        .await?;
    if let Err(error) = initialize_empty(&pool).await {
        pool.close().await;
        return Err(error);
    }
    Ok(pool)
}
pub async fn initialize_root(root: &Path) -> anyhow::Result<()> {
    let state = root.join("state");
    fs::create_dir(&state)?;
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
    fs::create_dir(state.join("media"))?;
    fs::set_permissions(state.join("media"), fs::Permissions::from_mode(0o700))?;
    for name in ["uploads", "blobs"] {
        fs::create_dir(state.join("media").join(name))?;
        fs::set_permissions(
            state.join("media").join(name),
            fs::Permissions::from_mode(0o700),
        )?;
    }
    let path = state.join(format!("{PRODUCT}.sqlite3"));
    let pool = open_or_initialize(&path).await?;
    let service = ana_server::platform::admin_core::AdministratorService::new(
        ana_server::platform::admin_sqlite::SqliteAdministratorStore::new(pool.clone()),
    );
    administrator::seed_administrator(
        &service,
        "fixture.admin@example.test",
        "fixture-password-2026",
        1,
    )
    .await?;
    ana_server::platform::sqlite::checkpoint(&pool).await?;
    pool.close().await;
    Ok(())
}
