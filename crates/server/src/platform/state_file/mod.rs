//! Existing Ana runtime directories and the single instance lock. Installation
//! creates these directories. Serving must never repair permissions, take
//! ownership, or manufacture another state layout.
use anyhow::{Context, Result, ensure};
use rustix::fs::{
    AtFlags, CWD, FlockOperation, Mode, OFlags, ResolveFlags, flock, openat, openat2, statat,
};
use std::{
    fs::{File, Metadata},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const LOCK_NAME: &str = ".state-instance.lock";

#[derive(Debug)]
pub(crate) struct PrivateStateDirectory {
    path: PathBuf,
    handle: File,
}

fn private_metadata(file: &File, mode: u32) -> Result<Metadata> {
    let meta = file.metadata()?;
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw(),
        "unexpected owner of private Ana state"
    );
    ensure!(
        meta.mode() & 0o7777 == mode,
        "unexpected permissions on private Ana state (expected {mode:o})"
    );
    Ok(meta)
}

impl PrivateStateDirectory {
    pub(crate) fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        ensure!(
            path.is_absolute()
                && path.components().all(|segment| matches!(
                    segment,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )),
            "runtime state path must be absolute and normalized"
        );
        // O_PATH keeps search-only ancestors usable; pin the complete physical
        // path without requiring a directory listing or traversing symlinks.
        let handle = File::from(
            openat2(
                CWD,
                path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            )
            .with_context(|| format!("open Ana directory {}", path.display()))?,
        );
        private_metadata(&handle, 0o700)
            .with_context(|| format!("check private Ana directory {}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            handle,
        })
    }

    fn verify(&self) -> Result<()> {
        let pinned = private_metadata(&self.handle, 0o700)?;
        let current = Self::open(&self.path)?.handle.metadata()?;
        ensure!(
            (current.dev(), current.ino()) == (pinned.dev(), pinned.ino()),
            "Ana state directory changed while in use"
        );
        Ok(())
    }

    pub(crate) fn try_instance_lock(&self) -> Result<InstanceLock<'_>> {
        self.verify()?;
        let file = File::from(
            openat(
                &self.handle,
                LOCK_NAME,
                OFlags::RDWR
                    | OFlags::CREATE
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )
            .context("open Ana instance lock")?,
        );
        validate_lock_file(&file)?;
        flock(&file, FlockOperation::NonBlockingLockExclusive)
            .context("Ana state is already in use or cannot be locked")?;
        // Acquire ownership before the final check so any failure unlocks
        // only this open file description. Neither failure nor drop unlinks.
        let locked = InstanceLock {
            directory: self,
            file,
        };
        locked.verify_identity()?;
        Ok(locked)
    }
}

fn validate_lock_file(file: &File) -> Result<Metadata> {
    let meta = private_metadata(file, 0o600)?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "the Ana instance lock must be a single-link regular file"
    );
    Ok(meta)
}

#[derive(Debug)]
pub(crate) struct InstanceLock<'a> {
    directory: &'a PrivateStateDirectory,
    file: File,
}
impl InstanceLock<'_> {
    pub(crate) fn verify_identity(&self) -> Result<()> {
        self.directory.verify()?;
        let held = validate_lock_file(&self.file)?;
        let named = statat(&self.directory.handle, LOCK_NAME, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            (
                held.dev(),
                held.ino(),
                held.mode(),
                held.uid(),
                held.nlink()
            ) == (
                named.st_dev,
                named.st_ino,
                named.st_mode,
                named.st_uid,
                named.st_nlink
            ),
            "Ana instance lock changed while in use"
        );
        Ok(())
    }
}
impl Drop for InstanceLock<'_> {
    fn drop(&mut self) {
        // A descriptor alias may outlive the server briefly across exec.
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    #[test]
    fn existing_private_directories_only_no_symlinked_ancestors() {
        let root = fixture();
        let path = root.path().join("state");
        assert!(PrivateStateDirectory::open("state").is_err());
        assert!(PrivateStateDirectory::open(&path).is_err());
        assert!(!path.exists());
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(PrivateStateDirectory::open(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let alias = root.path().join("alias");
        symlink(root.path(), &alias).unwrap();
        assert!(PrivateStateDirectory::open(alias.join("state")).is_err());
        let dir = PrivateStateDirectory::open(&path).unwrap();
        fs::rename(&path, root.path().join("moved")).unwrap();
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(dir.try_instance_lock().is_err());
        assert!(!path.join(LOCK_NAME).exists());
        assert!(!root.path().join("moved").join(LOCK_NAME).exists());
    }

    #[test]
    fn rejects_nonprivate_or_aliased_lock_without_repair() {
        for kind in ["mode", "symlink", "hardlink", "directory"] {
            let root = fixture();
            let path = root.path().join(LOCK_NAME);
            let original = root.path().join("original");
            fs::write(&original, "do-not-change").unwrap();
            fs::set_permissions(&original, fs::Permissions::from_mode(0o600)).unwrap();
            match kind {
                "mode" => {
                    fs::write(&path, "").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
                }
                "symlink" => symlink(&original, &path).unwrap(),
                "hardlink" => fs::hard_link(&original, &path).unwrap(),
                _ => fs::create_dir(&path).unwrap(),
            }
            let state = PrivateStateDirectory::open(root.path()).unwrap();
            assert!(state.try_instance_lock().is_err(), "{kind}");
            assert_eq!(fs::read(&original).unwrap(), b"do-not-change");
            if kind == "mode" {
                assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o640);
            }
        }
    }

    #[test]
    fn drop_unlocks_even_with_a_descriptor_alias_and_never_unlinks() {
        let root = fixture();
        let dir = PrivateStateDirectory::open(root.path()).unwrap();
        let lock = dir.try_instance_lock().unwrap();
        let alias = lock.file.try_clone().unwrap();
        assert!(dir.try_instance_lock().is_err());
        drop(lock);
        let next = dir.try_instance_lock().unwrap();
        assert_eq!(
            alias.metadata().unwrap().ino(),
            next.file.metadata().unwrap().ino()
        );
        drop(alias);
        assert!(dir.try_instance_lock().is_err());
        next.verify_identity().unwrap();
    }

    #[test]
    fn changed_name_cannot_unlock_a_replacement() {
        let root = fixture();
        let dir = PrivateStateDirectory::open(root.path()).unwrap();
        let first = dir.try_instance_lock().unwrap();
        let alias = first.file.try_clone().unwrap();
        fs::rename(root.path().join(LOCK_NAME), root.path().join("old-lock")).unwrap();
        let second = dir.try_instance_lock().unwrap();
        assert!(first.verify_identity().is_err());
        drop(first);
        alias.try_lock().unwrap();
        assert!(dir.try_instance_lock().is_err());
        second.verify_identity().unwrap();
    }
}
