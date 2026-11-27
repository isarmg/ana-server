//! Checks of already installed runtime state; never initializes or repairs.
use std::path::PathBuf;

use xcss::state_file::PrivateStateDirectory;

use crate::{config::Config, database, storage::LocalStorage};
#[cfg(test)]
pub(crate) fn current_time_micros() -> anyhow::Result<u64> {
    Ok(u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_micros(),
    )?)
}

/// Reject missing or unsafe paths before acquiring locks that create files.
pub(crate) fn open_runtime_inputs(
    config: &Config,
) -> anyhow::Result<(PrivateStateDirectory, PathBuf)> {
    PrivateStateDirectory::open(config.root.join("logs"))?;
    PrivateStateDirectory::open(config.root.join("run"))?;
    let state = PrivateStateDirectory::open(&config.data_dir)?;
    let database_path = database::database_path(&config.database_url)?;
    database::require_secure_database_file(&database_path)?;
    LocalStorage::open_existing(config.storage_dir.clone())?;
    Ok((state, database_path))
}

/// Validate the existing runtime paths without writing or opening SQLite.
pub async fn validate_runtime_inputs(config: &Config) -> anyhow::Result<()> {
    open_runtime_inputs(config).map(drop)
}

/// Validate an installed runtime against a private SQLite snapshot.
pub async fn validate_state(config: &Config) -> anyhow::Result<()> {
    let (_, path) = open_runtime_inputs(config)?;
    validate_database(config, path).await
}

/// Validate a private SQLite snapshot while the caller holds both runtime locks.
pub(crate) async fn validate_database(
    config: &Config,
    database_path: PathBuf,
) -> anyhow::Result<()> {
    crate::web_assets::verify()?;
    let temporary_root = config.root.join("run");
    let snapshot = tokio::task::spawn_blocking(move || {
        xcss::sqlite::ValidationSnapshot::capture_in(database_path, temporary_root)
    })
    .await??
    .into_pool_with_connection_limits(database::connection_limits())
    .await?;
    let result = async {
        database::require_runtime_schema(snapshot.pool()).await?;
        xcss::sqlite::integrity_check(snapshot.pool()).await?;
        xcss::sqlite::foreign_key_check(snapshot.pool()).await?;
        let administrator =
            xcss::admin_sqlite::SqliteAdministratorStore::new(snapshot.pool().clone());
        use xcss::admin_core::AdministratorStore as _;
        anyhow::ensure!(
            administrator.administrator_count().await? > 0,
            "administrator initialization is required"
        );
        administrator.validate_all_administrators().await?;
        use futures_util::TryStreamExt as _;
        let mut hashes =
            sqlx::query_scalar::<_, String>("SELECT password_hash FROM account_credentials")
                .fetch(snapshot.pool());
        while let Some(hash) = hashes.try_next().await? {
            xcss::admin_auth::require_current_password_hash(&hash)?;
        }
        drop(hashes);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    snapshot.close().await;
    result
}
