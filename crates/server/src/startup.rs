//! Compose and run the Ana Server process.

use crate::{
    config::Config,
    database,
    database_definition::APPLICATION,
    login_admission,
    routes::{self, AppState, admission::UploadAdmission},
    runtime_lock, runtime_validation,
    storage::LocalStorage,
    upload_commit,
};
use anyhow::Result;
use std::sync::Arc;
use tracing::info;

pub(crate) fn build_state(
    config: &Config,
    pool: sqlx::SqlitePool,
    storage: LocalStorage,
) -> AppState {
    let administrator = Arc::new(crate::platform::admin_core::AdministratorService::new(
        crate::platform::admin_sqlite::SqliteAdministratorStore::new(pool.clone()),
    ));
    let administrator_origin = if config.development {
        crate::platform::admin_auth::AdministratorOriginMode::LoopbackDevelopmentHttp.into()
    } else {
        crate::platform::admin_axum::AdministratorOriginPolicy::HttpWithTlsProxy
    };
    AppState {
        pool,
        storage,
        config: Arc::new(config.clone()),
        login_admission: login_admission::LoginAdmission::default(),
        upload_admission: UploadAdmission::new(
            config.upload_global_concurrency,
            config.upload_per_instance_concurrency,
        ),
        completion_admission: UploadAdmission::new(2, 1),
        administrator,
        administrator_origin,
    }
}

pub async fn serve(config: Config) -> Result<()> {
    initialize_logging(&config.log_level)?;
    let signals = crate::platform::server_runtime::ProcessSignals::install()?;
    let transport = crate::platform::server_runtime::HttpServer::bind(config.bind, signals)?;
    let (directory, database_path) = runtime_validation::open_runtime_inputs(&config)?;
    let instance = directory.try_instance_lock()?;
    let runtime_lock = runtime_lock::RuntimeLock::acquire(&database_path)?;
    let media_lock = ana_server_installer::MediaLock::acquire(&config.storage_dir)?;
    runtime_validation::validate_database(&config, database_path).await?;
    instance.verify_identity()?;
    enable_runtime_logging(&config.root)?;
    tracing::info!(event = "common.config.loaded");
    let pool = database::connect_validated_location(&runtime_lock.database_path()?).await?;
    let storage = LocalStorage::open_existing(config.storage_dir.clone())?;
    storage.verify_account_assignments(&pool).await?;
    let state = build_state(&config, pool, storage);
    instance.verify_identity()?;
    media_lock.verify()?;
    reconcile_at_startup(&state, &runtime_lock).await?;
    let runtime = crate::platform::server_runtime::ServerRuntime::new();
    let app = routes::router(state.clone(), runtime.clone());
    tracing::info!(event = "common.runtime.started");
    info!(address=%config.bind,"ana-server listening");
    transport.serve(app, runtime, state).await?;
    tracing::info!(event = "common.runtime.stopped");
    Ok(())
}

pub(crate) async fn reconcile_at_startup(
    state: &AppState,
    runtime_lock: &runtime_lock::RuntimeLock,
) -> Result<()> {
    runtime_lock.verify_original_paths()?;
    match state.storage.remove_abandoned_upload_temporaries() {
        Ok(0) => {}
        Ok(removed) => info!(removed, "abandoned upload temporary files removed"),
        Err(error) => tracing::warn!(?error, "abandoned upload temporary file scan incomplete"),
    }
    let reconciliation = upload_commit::reconcile_all(state).await?;
    info!(
        recovered = reconciliation.recovered,
        marked_unknown = reconciliation.marked_unknown,
        orphan_stages_removed = reconciliation.orphan_stages_removed,
        orphan_blobs_removed = reconciliation.orphan_blobs_removed,
        upload_parts_removed = reconciliation.upload_parts_removed,
        errors = reconciliation.errors,
        "startup upload reconciliation finished"
    );
    Ok(())
}

fn initialize_logging(log_level: &str) -> anyhow::Result<()> {
    use tracing_subscriber::{layer::SubscriberExt as _, util::SubscriberInitExt as _};
    let layer = crate::platform::log::StructuredLogLayer::new(APPLICATION)?;
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_new(log_level)?)
        .with(layer)
        .try_init()?;
    Ok(())
}
fn enable_runtime_logging(root: &std::path::Path) -> anyhow::Result<()> {
    let file = crate::platform::log::RotatingLogFile::open(
        root.join("logs"),
        APPLICATION,
        crate::platform::log::LogRetention::default(),
    )?;
    crate::platform::log::install_rotating_file(file)?;
    Ok(())
}
