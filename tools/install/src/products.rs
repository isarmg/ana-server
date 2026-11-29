//! Product operations consume owner-generated definitions and independent code.
use crate::{contracts::ContextData, credentials, filesystem};
use anyhow::{Context, ensure};
use serde_json::Value;
use std::{fs, path::Path};

pub fn context(
    product: &str,
    root: &Path,
    config: &Path,
    missing: bool,
) -> anyhow::Result<ContextData> {
    let context = ContextData::load(product, root, config, missing)?;
    credentials::verify_examples(&context.contract.credentials)?;
    context.report(false)?;
    Ok(context)
}

pub async fn check(context: &ContextData, uid: u32, gid: u32) -> anyhow::Result<Value> {
    check_ownership(context, uid, gid)?;
    for spec in &context.contract.resources.business_directories {
        let path = context.path(spec)?;
        crate::contracts::normalized(&path)?;
        ensure!(
            fs::symlink_metadata(&path)?.is_dir(),
            "required business directory is missing"
        );
    }
    for database in &context.contract.databases {
        crate::database::check(context, database).await?;
    }
    context.report(true)
}

pub async fn initialize(
    context: &ContextData,
    username: &str,
    password: &str,
    uid: u32,
    gid: u32,
) -> anyhow::Result<()> {
    let username = credentials::normalize(&context.contract.credentials, username)?;
    let hash = credentials::hash_password(&context.contract.credentials, password)?;
    precheck_initialize(context)?;
    for path in &context.contract.resources.private_directories {
        filesystem::private_directory(&context.path(path)?)?;
    }
    ensure!(
        context.config_path.exists(),
        "installer configuration is missing"
    );
    for path in &context.contract.resources.business_directories {
        filesystem::business_directory(&context.path(path)?, uid, gid)?;
    }
    for database in &context.contract.databases {
        crate::database::initialize(context, database, &username, &hash).await?;
        filesystem::assign(&context.path(&database.path)?, uid, gid, false)?;
    }
    // Known private roots are shallowly assigned; existing business trees are
    // outside this loop and are never recursively chowned.
    for path in &context.contract.resources.private_directories {
        filesystem::assign(&context.path(path)?, uid, gid, true)?;
    }
    Ok(())
}

pub async fn reset(
    context: &ContextData,
    username: &str,
    password: &str,
    uid: u32,
    gid: u32,
) -> anyhow::Result<()> {
    check(context, uid, gid).await?;
    let username = credentials::normalize(&context.contract.credentials, username)?;
    let hash = credentials::hash_password(&context.contract.credentials, password)?;
    for database in &context.contract.databases {
        if !database.reset_administrator.is_empty() {
            crate::database::reset(context, database, &username, &hash).await?;
        }
    }
    Ok(())
}

pub fn precheck_initialize(context: &ContextData) -> anyhow::Result<()> {
    let business = context
        .contract
        .resources
        .business_paths
        .iter()
        .map(|path| context.path(path))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let runtime = context
        .contract
        .resources
        .runtime_locks
        .iter()
        .filter(|lock| lock.kind == "file")
        .map(|lock| context.path(&lock.path))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let private = context
        .contract
        .resources
        .private_directories
        .iter()
        .map(|path| context.path(path))
        .collect::<anyhow::Result<Vec<_>>>()?;
    require_empty_private(&context.data_dir, &business, &runtime, &private, 0)?;
    for database in &context.contract.databases {
        ensure!(
            !context.path(&database.path)?.try_exists()?,
            "initialization refuses existing database"
        );
    }
    Ok(())
}
fn require_empty_private(
    path: &Path,
    business: &[std::path::PathBuf],
    runtime: &[std::path::PathBuf],
    private: &[std::path::PathBuf],
    depth: usize,
) -> anyhow::Result<()> {
    ensure!(depth <= 128, "private initialization nesting exceeds limit");
    if business.iter().any(|declared| declared == path) {
        crate::contracts::normalized(path)?;
        ensure!(
            fs::symlink_metadata(path)?.is_dir(),
            "business root must be a directory"
        );
        return Ok(());
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(info) => ensure!(
            info.is_dir() && !info.file_type().is_symlink(),
            "private state path is not a directory"
        ),
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        if runtime.contains(&child) {
            continue;
        }
        ensure!(
            business
                .iter()
                .chain(runtime.iter())
                .chain(private.iter())
                .any(|declared| declared.starts_with(&child)),
            "initialization refuses existing private state"
        );
        require_empty_private(&child, business, runtime, private, depth + 1)?;
    }
    Ok(())
}

fn check_ownership(context: &ContextData, uid: u32, gid: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let private = |path: &Path, directory: bool| -> anyhow::Result<()> {
        crate::contracts::normalized(path)?;
        let info = fs::symlink_metadata(path)?;
        ensure!(
            info.is_dir() == directory
                && (info.is_dir() || info.is_file())
                && (directory || info.nlink() == 1)
                && info.uid() == uid
                && info.gid() == gid
                && info.mode() & 0o7777 == if directory { 0o700 } else { 0o600 },
            "private resource ownership or mode differs from service identity"
        );
        Ok(())
    };
    for directory in &context.contract.resources.private_directories {
        private(&context.path(directory)?, true)?;
    }
    for database in &context.contract.databases {
        let path = context.path(&database.path)?;
        private(&path, false)?;
        for suffix in ["-wal", "-shm"] {
            let part = path.with_file_name(format!(
                "{}{suffix}",
                path.file_name()
                    .context("database name missing")?
                    .to_string_lossy()
            ));
            match fs::symlink_metadata(&part) {
                Ok(_) => private(&part, false)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}
