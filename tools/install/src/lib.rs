//! Ana's service-account lifecycle. Public commands never provision host
//! resources. All commands run inside the same ana-server binary.
#![deny(unsafe_code, unsafe_op_in_unsafe_fn)]
#[cfg(test)]
mod contract_tests;
mod contracts;
mod credentials;
mod database;
mod filesystem;
mod identity;
mod media;
mod products;
mod strict_json;

use anyhow::{Context, ensure};
use serde_json::Value;
use std::path::Path;

pub enum AdminAction {
    Init { username: String },
    Verify,
    ResetPassword { username: String },
}

/// Generated alongside the executable, not read from the working directory.
pub struct CompiledLifecycle {
    pub contract: &'static [u8],
    pub schema: &'static [u8],
    pub sha256: &'static str,
}

/// Consume the actual service settings and the source-bound build digest.
/// This module never interprets a second copy of the product configuration.
pub async fn admin(
    root: &Path,
    data_dir: &Path,
    storage_dir: &Path,
    bind: std::net::SocketAddr,
    material: CompiledLifecycle,
    action: AdminAction,
) -> anyhow::Result<Value> {
    let uid = rustix::process::geteuid().as_raw();
    let gid = rustix::process::getegid().as_raw();
    ensure!(
        uid != 0 && gid != 0,
        "run offline commands as the dedicated non-root service account"
    );
    let context = contracts::ContextData::load(root, data_dir, storage_dir, bind, material)
        .context("verify the compiled Ana lifecycle contract")?;
    credentials::verify_examples(&context.contract.credentials)?;
    let layout = products::Layout::resolve(&context)?;
    ensure!(
        layout.data == data_dir && layout.media == storage_dir,
        "offline layout differs from service configuration"
    );
    let init = matches!(action, AdminAction::Init { .. });
    layout.check_directories(uid, gid)?;
    if init {
        layout.require_empty_state()?;
    }
    let credentials = match &action {
        AdminAction::Verify => None,
        AdminAction::Init { username } | AdminAction::ResetPassword { username } => {
            let policy = &context.contract.credentials;
            let name = credentials::canonical_username(policy, username)?;
            let password = credentials::Password::prompt()?;
            credentials::validate_password(policy, password.expose())?;
            Some((name, password))
        }
    };
    let locks = filesystem::instances(&context, uid, gid, &layout, init)
        .context("stop Ana Server and verify the database and media locks")?;
    if let Some((username, password)) = credentials {
        let hash = credentials::hash_password(&context.contract.credentials, password.expose())?;
        drop(password);
        if init {
            layout.require_empty_state()?;
            let image = database::initial_image(&context, &username, &hash)
                .await
                .context("prepare and verify the initial Ana database")?;
            locks.verify()?;
            layout.require_empty_state()?;
            filesystem::publish_database(&layout.database, &image, uid, gid)?;
        } else {
            layout.check_database(uid, gid)?;
            database::check(&context)
                .await
                .context("verify Ana before password reset")?;
            locks.verify()?;
            database::reset(&context, &username, &hash)
                .await
                .context("reset Ana administrator password")?;
        }
    }
    let report = products::check(&context, &layout, uid, gid).await?;
    locks.verify()?;
    Ok(report)
}
