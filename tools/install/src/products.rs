//! The installed contract must describe exactly one Ana instance. All three
//! offline commands share this plan; none can create or chown a directory.
use crate::{
    contracts::{ContextData, PathSpec, normalized},
    media::Media,
};
use anyhow::{Context, ensure};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub struct Layout {
    pub data: PathBuf,
    pub database: PathBuf,
    pub media: PathBuf,
    private: [PathBuf; 3],
    pub locks: [PathBuf; 3],
}

impl Layout {
    pub fn resolve(context: &ContextData) -> anyhow::Result<Self> {
        let definitions = &context.contract.resources;
        let [storage] = definitions.business_paths.as_slice() else {
            anyhow::bail!("one media root required")
        };
        let data = context.data_dir.clone();
        let media = context.path(storage)?;
        let name = media
            .file_name()
            .and_then(|n| n.to_str())
            .context("missing media directory name")?;
        let private = [
            data.clone(),
            context.root.join("logs"),
            context.root.join("run"),
        ];
        let database = data.join("ana-server.sqlite3");
        let locks = [
            data.join(".state-instance.lock"),
            data.join(".ana-server.sqlite3.ana-server.lock"),
            media.with_file_name(format!(".{name}.ana-server.lock")),
        ];
        let exact = |specs: &[PathSpec], expected: &[PathBuf]| -> anyhow::Result<bool> {
            let actual = specs
                .iter()
                .map(|spec| context.path(spec))
                .collect::<anyhow::Result<BTreeSet<_>>>()?;
            Ok(specs.len() == expected.len()
                && actual.len() == expected.len()
                && actual.iter().all(|p| expected.contains(p)))
        };
        let lock_specs: Vec<_> = definitions
            .runtime_locks
            .iter()
            .map(|lock| lock.path.clone())
            .collect();
        ensure!(
            database == context.database_path()?
                && exact(&definitions.private_directories, &private)?
                && exact(
                    &definitions.business_directories,
                    &[media.join("uploads"), media.join("blobs")]
                )?
                && exact(&lock_specs, &locks)?
                && definitions.shared_paths.is_empty()
                && definitions.config_write_paths.is_empty()
                && matches!(context.contract.writers.as_slice(),[writer] if writer.role=="server" && writer.service=="ana-server.service"
                && exact(&writer.configuration_paths,std::slice::from_ref(&context.config_path))?),
            "installed resources do not describe one Ana database, media root and writer"
        );
        Ok(Self {
            data,
            database,
            media,
            private,
            locks,
        })
    }

    pub fn check_directories(&self, uid: u32, gid: u32) -> anyhow::Result<()> {
        for path in &self.private {
            private(path, uid, gid, true)
                .context("pre-create state, logs and run as service-owned 0700 directories")?;
        }
        for path in [
            self.media.clone(),
            self.media.join("uploads"),
            self.media.join("blobs"),
        ] {
            normalized(&path)?;
            let info = fs::symlink_metadata(&path)
                .context("pre-create storage_dir and its uploads and blobs subdirectories")?;
            ensure!(
                info.is_dir() && info.mode() & 0o4002 == 0,
                "unsafe Ana media directory"
            );
            if rustix::process::geteuid().as_raw() != 0 {
                rustix::fs::access(&path,rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK)
                    .context("Ana media directories must be readable, writable and searchable by the service account")?;
            }
        }
        Ok(())
    }

    pub fn check_database(&self, uid: u32, gid: u32) -> anyhow::Result<()> {
        private(&self.database, uid, gid, false)?;
        for suffix in ["-wal", "-shm"] {
            let file = self.data.join(format!("ana-server.sqlite3{suffix}"));
            match fs::symlink_metadata(&file) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
                Ok(_) => private(&file, uid, gid, false)?,
            }
        }
        Ok(())
    }

    pub fn require_empty_state(&self) -> anyhow::Result<()> {
        // If media lives below state, only its exact pre-created ancestors and
        // the media subtree may survive initialization. Never walk media data.
        let mut next = Some(self.data.clone());
        let mut depth = 0;
        while let Some(path) = next.take() {
            ensure!(depth <= 128, "private initialization nesting exceeds limit");
            depth += 1;
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let child = entry.path();
                if self.locks.contains(&child) || child == self.media {
                    continue;
                }
                ensure!(
                    self.media.starts_with(&child) && entry.file_type()?.is_dir(),
                    "initialization refuses an existing database or unknown state"
                );
                next = Some(child);
            }
        }
        Ok(())
    }
}

fn private(path: &Path, uid: u32, gid: u32, directory: bool) -> anyhow::Result<()> {
    normalized(path)?;
    let info = fs::symlink_metadata(path)?;
    ensure!(
        info.uid() == uid
            && info.gid() == gid
            && if directory {
                info.is_dir() && info.mode() & 0o7777 == 0o700
            } else {
                info.is_file() && info.nlink() == 1 && info.mode() & 0o7777 == 0o600
            },
        "Ana private state ownership, file type or mode differs"
    );
    Ok(())
}

pub async fn check(
    context: &ContextData,
    layout: &Layout,
    uid: u32,
    gid: u32,
) -> anyhow::Result<Value> {
    layout.check_directories(uid, gid)?;
    layout.check_database(uid, gid)?;
    let media = Media::declared(context, uid, gid)?;
    for spec in &context.contract.resources.business_directories {
        let path = context.path(spec)?;
        Media::fixed(media.as_ref(), &path, &fs::symlink_metadata(&path)?)?;
    }
    crate::database::check(context)
        .await
        .context("verify Ana schema, database integrity and administrator state")?;
    context.report(true)
}
