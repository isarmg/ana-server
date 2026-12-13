//! Administrative and serving commands serialize writes to the same media directory.
use anyhow::{Context, ensure};
use rustix::{
    fs::{FlockOperation, Mode, OFlags, ResolveFlags, flock, mkdirat, open, openat2},
    io::Errno,
};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const NO_LINKS: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_SYMLINKS);
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

fn open_dir(path: &Path) -> anyhow::Result<File> {
    let root = open(
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let relative = path.strip_prefix("/")?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    Ok(File::from(openat2(
        root,
        relative,
        DIRECTORY,
        Mode::empty(),
        NO_LINKS,
    )?))
}

fn ensure_child(parent: &File, name: &std::ffi::OsStr) -> anyhow::Result<File> {
    match openat2(parent, name, DIRECTORY, Mode::empty(), NO_LINKS) {
        Ok(directory) => Ok(File::from(directory)),
        Err(Errno::NOENT) => {
            let created = match mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => true,
                Err(Errno::EXIST) => false,
                Err(error) => return Err(error.into()),
            };
            let child = File::from(openat2(parent, name, DIRECTORY, Mode::empty(), NO_LINKS)?);
            if created {
                parent.sync_all()?;
            }
            Ok(child)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn prepare_media(root: &Path) -> anyhow::Result<()> {
    match open_dir(root) {
        Ok(_) => Ok(()),
        Err(error) if error.downcast_ref::<Errno>() == Some(&Errno::NOENT) => {
            let parent = open_dir(root.parent().context("missing media parent")?)?;
            ensure_child(&parent, root.file_name().context("missing media name")?)?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// The directory itself is the lock. No format-specific mask, lock file, or
/// write in its parent is needed, and aliases resolve to the same inode.
pub struct MediaLock {
    name: PathBuf,
    handle: File,
}

impl MediaLock {
    pub fn acquire(path: &Path) -> anyhow::Result<Self> {
        let handle =
            open_dir(path).with_context(|| format!("open media directory {}", path.display()))?;
        flock(&handle, FlockOperation::NonBlockingLockExclusive)
            .context("another Ana instance or offline command holds the media directory")?;
        let lock = Self {
            name: path.to_owned(),
            handle,
        };
        lock.verify()?;
        Ok(lock)
    }

    /// Transfer the named directory and its held flock without reopening it.
    pub fn into_locked_directory(self) -> (PathBuf, File) {
        (self.name, self.handle)
    }

    pub(crate) fn prepare_children(&self) -> anyhow::Result<()> {
        self.verify()?;
        for name in ["uploads", "blobs"] {
            ensure_child(&self.handle, std::ffi::OsStr::new(name))?;
        }
        Ok(())
    }

    pub fn verify(&self) -> anyhow::Result<()> {
        let held = self.handle.metadata()?;
        let named = fs::symlink_metadata(&self.name)?;
        ensure!(
            named.is_dir() && (held.dev(), held.ino()) == (named.dev(), named.ino()),
            "media directory identity changed",
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_configured_directory_without_creating_a_wrapper_or_lock_file() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let media = dir.path().join("media");
        prepare_media(&media)?;
        fs::write(media.join("other-app"), b"untouched")?;
        prepare_media(&media)?;
        let lock = MediaLock::acquire(&media)?;
        lock.prepare_children()?;
        assert!(MediaLock::acquire(&media).is_err());
        let mut entries = fs::read_dir(&media)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        assert_eq!(entries, ["blobs", "other-app", "uploads"]);
        assert_eq!(fs::read(media.join("other-app"))?, b"untouched");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        fs::rename(&media, dir.path().join("old"))?;
        fs::create_dir(&media)?;
        assert!(lock.verify().is_err());
        Ok(())
    }
}
