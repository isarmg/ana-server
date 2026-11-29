mod account_login;
mod admin;
mod api_access;
mod audit;
mod auth;
pub mod config;
mod config_definition;
mod database;
mod database_definition;
mod error;
mod library;
mod login_admission;
mod media_delivery;
mod metrics;
#[doc(hidden)]
pub mod platform;
mod rooted_fs;
mod routes;
mod runtime_lock;
mod runtime_validation;
mod storage;
mod upload_commit;
mod upload_records;
mod web_assets;

#[cfg(test)]
extern crate self as ana_server;
#[cfg(test)]
mod database_tests;

use anyhow::Result;
use config::Config;
use database_definition::APPLICATION;
use routes::AppState;
use std::sync::Arc;
use storage::LocalStorage;
pub(crate) fn build_state(
    config: &Config,
    pool: sqlx::SqlitePool,
    storage: LocalStorage,
) -> Result<AppState> {
    let administrator = Arc::new(crate::platform::admin_core::AdministratorService::new(
        crate::platform::admin_sqlite::SqliteAdministratorStore::new(pool.clone()),
    ));
    let administrator_origin = if config.development {
        crate::platform::admin_auth::AdministratorOriginMode::LoopbackDevelopmentHttp.into()
    } else {
        crate::platform::admin_axum::AdministratorOriginPolicy::HttpWithTlsProxy
    };
    let web_directory = match &config.development_web_dir {
        Some(path) => {
            anyhow::ensure!(
                config.development && env!("ANA_SERVER_SOURCE_REVISION") == "unbound",
                "ANA_SERVER_DEVELOPMENT_WEB_DIR requires an unbound development build"
            );
            Some(Arc::new(crate::platform::web_assets::DirectoryAssets::new(
                path,
            )?))
        }
        None => None,
    };
    Ok(AppState {
        web_directory,
        pool,
        storage,
        config: Arc::new(config.clone()),
        login_admission: login_admission::LoginAdmission::default(),
        upload_admission: routes::UploadAdmission::new(
            config.upload_global_concurrency,
            config.upload_per_instance_concurrency,
        ),
        completion_admission: routes::UploadAdmission::new(2, 1),
        administrator,
        administrator_origin,
    })
}

use tracing::info;
pub async fn serve(config: Config) -> Result<()> {
    initialize_logging(&config.log_level)?;
    let signals = crate::platform::server_runtime::ProcessSignals::install()?;
    let listeners = crate::platform::server_runtime::BoundListeners::bind([config.bind])?;
    let transport = crate::platform::server_runtime::HttpServer::new(listeners, signals);
    let (directory, database_path) = runtime_validation::open_runtime_inputs(&config)?;
    let _common_lock = directory.try_instance_lock()?;
    let _runtime_lock = runtime_lock::RuntimeLock::acquire(&database_path, &config.storage_dir)?;
    runtime_validation::validate_database(&config, database_path).await?;
    enable_runtime_logging(&config.root)?;
    tracing::info!(event = "common.config.loaded");
    let pool = database::connect_validated_location(&_runtime_lock.database_path()?).await?;
    let storage = LocalStorage::open_existing(config.storage_dir.clone())?;
    let state = build_state(&config, pool, storage)?;
    reconcile_at_startup(&state, &_runtime_lock).await?;
    let health_pool = state.pool.clone();
    let health_storage = state.storage.clone();
    let reconcile_state = state.clone();
    let runtime = crate::platform::server_runtime::ServerRuntime::builder(
        crate::platform::server_runtime::ProductDescriptor {
            id: APPLICATION.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            common_revision: env!("ANA_SERVER_PLATFORM_REVISION").into(),
            profile: "server-control-plane".into(),
            capabilities: vec![
                "embedded-web".into(),
                "admin-persistent".into(),
                "server-runtime".into(),
                "server-health".into(),
                "chunked-upload".into(),
                "media-library".into(),
            ],
        },
    )
    .with_schema_identity(database::current_schema_identity()?)
    .register_health_check(
        "database",
        crate::platform::server_runtime::health_check(move || {
            let pool = health_pool.clone();
            async move { database::ready(&pool).await }
        }),
    )
    .register_health_check(
        "storage",
        crate::platform::server_runtime::health_check(move || {
            let storage = health_storage.clone();
            async move { storage.probe_readiness().await.is_ok() }
        }),
    )
    .register_background_task(
        "upload-reconciliation",
        crate::platform::server_runtime::TaskCriticality::Degrading,
        move |shutdown| async move {
            upload_commit::reconcile_periodically(
                &reconcile_state,
                shutdown,
                std::time::Duration::from_secs(120),
            )
            .await;
            Ok(())
        },
    )
    .register_background_task(
        "shutdown-log",
        crate::platform::server_runtime::TaskCriticality::Degrading,
        |mut shutdown| async move {
            if !*shutdown.borrow() {
                let _ = shutdown.changed().await;
            }
            tracing::info!(event = "common.runtime.shutdown_started");
            Ok(())
        },
    )
    .build()
    .await?;
    let runtime_handle = runtime.handle();
    tracing::info!(event = "common.runtime.started");
    let app =
        routes::router(state, runtime_handle.clone())?.layer(axum::middleware::from_fn_with_state(
            APPLICATION.to_owned(),
            crate::platform::server_http::service_identity_middleware,
        ));
    info!(address = %config.bind, "ana-server listening");
    runtime.serve(transport, app).await?;
    tracing::info!(event = "common.runtime.stopped");
    Ok(())
}

async fn reconcile_at_startup(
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

#[cfg(test)]
#[path = "../tests/support/administrator.rs"]
mod test_support;
