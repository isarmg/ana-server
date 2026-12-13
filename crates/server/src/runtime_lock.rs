//! Anchor SQLite and its lock to the same physical state directory.
use std::{
    fs::{self, File},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, ensure};
use rustix::{
    fs::{
        AtFlags, FileType, FlockOperation, Mode, OFlags, ResolveFlags, flock, open, openat2, statat,
    },
    io::Errno,
};

pub(crate) struct RuntimeLock {
    directory: File,
    directory_name: PathBuf,
    database: std::ffi::OsString,
    database_identity: (u64, u64),
    lock: File,
    lock_name: std::ffi::OsString,
}

impl RuntimeLock {
    pub(crate) fn acquire(database: &Path) -> anyhow::Result<Self> {
        let parent = database.parent().context("SQLite parent missing")?;
        let file_name = database.file_name().context("SQLite file name missing")?;
        let root = open(
            "/",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let no_links =
            ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_SYMLINKS;
        let directory = File::from(
            openat2(
                root,
                parent.strip_prefix("/")?,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                no_links,
            )
            .context("open Ana state directory")?,
        );
        let actual = statat(&directory, file_name, AtFlags::SYMLINK_NOFOLLOW)
            .context("inspect Ana SQLite database")?;
        ensure!(
            FileType::from_raw_mode(actual.st_mode) == FileType::RegularFile
                && actual.st_nlink == 1,
            "SQLite database must be a single-link regular file"
        );
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(file_name);
        lock_name.push(".ana-server.lock");
        let lock = File::from(
            openat2(
                &directory,
                &lock_name,
                OFlags::RDWR
                    | OFlags::CREATE
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
                no_links,
            )
            .context("open Ana database lock")?,
        );
        let guard = Self {
            directory,
            directory_name: parent.to_owned(),
            database: file_name.to_owned(),
            database_identity: (actual.st_dev, actual.st_ino),
            lock,
            lock_name,
        };
        guard.verify_original_paths()?;
        match flock(&guard.lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => (),
            Err(Errno::WOULDBLOCK) => {
                anyhow::bail!("ana-server service or diagnostic command is already running")
            }
            Err(error) => return Err(std::io::Error::from(error)).context("lock Ana database"),
        }
        guard.verify_original_paths()?;
        Ok(guard)
    }

    pub(crate) fn database_path(&self) -> anyhow::Result<PathBuf> {
        self.verify_original_paths()?;
        Ok(
            PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
                .join(&self.database),
        )
    }

    /// Metadata only: opening and closing SQLite through a second descriptor
    /// would release POSIX locks of connections already using it.
    pub(crate) fn verify_original_paths(&self) -> anyhow::Result<()> {
        let pinned = self.directory.metadata()?;
        let named = fs::symlink_metadata(&self.directory_name)?;
        ensure!(
            named.is_dir() && (named.dev(), named.ino()) == (pinned.dev(), pinned.ino()),
            "Ana state directory changed after locking"
        );
        let held = self.lock.metadata()?;
        let named = statat(&self.directory, &self.lock_name, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            held.is_file()
                && held.nlink() == 1
                && held.uid() == rustix::process::geteuid().as_raw()
                && held.mode() & 0o7777 == 0o600
                && (held.dev(), held.ino()) == (named.st_dev, named.st_ino),
            "Ana database lock permissions or identity changed"
        );
        let database = statat(&self.directory, &self.database, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            FileType::from_raw_mode(database.st_mode) == FileType::RegularFile
                && database.st_nlink == 1
                && (database.st_dev, database.st_ino) == self.database_identity,
            "Ana SQLite database identity changed after locking"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn database_lock_excludes_other_writers_and_detects_lock_rebinding() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = dir.path().join("db");
        fs::write(&database, b"database")?;
        let held = RuntimeLock::acquire(&database)?;
        assert!(RuntimeLock::acquire(&database).is_err());
        let lock = dir.path().join(".db.ana-server.lock");
        fs::rename(&lock, dir.path().join("old"))?;
        fs::write(&lock, [])?;
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600))?;
        assert!(held.verify_original_paths().is_err());
        drop(held);
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o660))?;
        assert!(RuntimeLock::acquire(&database).is_err());
        Ok(())
    }

    #[test]
    fn database_path_remains_bound_and_replacements_are_rejected() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        fs::create_dir(&state)?;
        let path = state.join("db");
        fs::write(&path, b"original")?;
        let lock = RuntimeLock::acquire(&path)?;
        let anchored = lock.database_path()?;
        fs::rename(&state, dir.path().join("old"))?;
        fs::create_dir(&state)?;
        fs::write(&path, b"replacement")?;
        assert_eq!(fs::read(anchored)?, b"original");
        assert!(lock.verify_original_paths().is_err());
        let fresh = RuntimeLock::acquire(&path)?;
        fs::rename(&path, state.join("old-db"))?;
        fs::write(&path, b"next generation")?;
        assert!(fresh.verify_original_paths().is_err());
        Ok(())
    }

    #[test]
    fn database_lock_refuses_symlinks_and_hard_link_aliases() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        fs::create_dir(&state)?;
        let database = state.join("db");
        fs::write(&database, b"database")?;
        let alias = dir.path().join("alias");
        symlink(&state, &alias)?;
        assert!(RuntimeLock::acquire(&alias.join("db")).is_err());
        symlink(&database, state.join("linked"))?;
        assert!(RuntimeLock::acquire(&state.join("linked")).is_err());
        fs::hard_link(&database, state.join("hard"))?;
        assert!(RuntimeLock::acquire(&database).is_err());
        fs::remove_file(state.join("hard"))?;
        drop(RuntimeLock::acquire(&database)?);
        fs::hard_link(state.join(".db.ana-server.lock"), state.join("lock-alias"))?;
        assert!(RuntimeLock::acquire(&database).is_err());
        Ok(())
    }
}
