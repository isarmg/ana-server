//! The installed contract describes one Ana instance and its actual directories.
use crate::contracts::{ContextData, PathSpec, normalized};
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
    pub locks: [PathBuf; 2],
}

impl Layout {
    pub fn resolve(context: &ContextData) -> anyhow::Result<Self> {
        let definitions = &context.contract.resources;
        let [storage] = definitions.business_paths.as_slice() else {
            anyhow::bail!("one media root required")
        };
        let data = context.data_dir.clone();
        let media = context.path(storage)?;
        let private = [
            data.clone(),
            context.root.join("logs"),
            context.root.join("run"),
        ];
        let database = data.join("ana-server.sqlite3");
        let locks = [
            data.join(".state-instance.lock"),
            data.join(".ana-server.sqlite3.ana-server.lock"),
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
            .filter(|lock| matches!(lock.kind, crate::contracts::RuntimeLockKind::File))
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

    pub fn check_state_directories(
        &self,
        uid: u32,
        gid: u32,
        database_only: bool,
    ) -> anyhow::Result<()> {
        let paths = if database_only {
            std::slice::from_ref(&self.data)
        } else {
            &self.private
        };
        for path in paths {
            private(path, uid, gid, true).with_context(|| {
                format!("{} must be a service-owned 0700 directory", path.display())
            })?;
        }
        Ok(())
    }

    pub fn check_media(&self, writable: bool) -> anyhow::Result<()> {
        use rustix::fs::Access;
        let mut access = Access::READ_OK | Access::EXEC_OK;
        if writable {
            access |= Access::WRITE_OK;
        }
        for path in [
            self.media.clone(),
            self.media.join("uploads"),
            self.media.join("blobs"),
        ] {
            normalized(&path)?;
            let info = fs::symlink_metadata(&path).context(
                "Ana media directory is missing; check the configured mount and initialization",
            )?;
            ensure!(info.is_dir(), "unsafe Ana media directory");
            if rustix::process::geteuid().as_raw() != 0 {
                rustix::fs::access(&path, access)
                    .context("service account cannot access Ana media directories")?;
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

    pub fn require_empty_media(&self) -> anyhow::Result<()> {
        for name in ["uploads", "blobs"] {
            ensure!(
                fs::read_dir(self.media.join(name))?.next().is_none(),
                "init refuses to adopt an existing Ana media store"
            );
        }
        Ok(())
    }

    pub fn require_empty_state(&self) -> anyhow::Result<()> {
        let media_base = self.media.as_path();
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
                if self.locks.contains(&child) || child == media_base {
                    continue;
                }
                ensure!(
                    media_base.starts_with(&child) && entry.file_type()?.is_dir(),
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
    layout.check_database(uid, gid)?;
    crate::database::check(context)
        .await
        .context("verify Ana schema, database integrity and administrator state")?;
    context.report(true)
}
