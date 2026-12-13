//! Linux exFAT synthesizes owner and modes at mount time, including on files
//! created by root. Only the declared external media layout can use this rule.
use crate::contracts::{ContextData, normalized};
use anyhow::{Context, ensure};
use rustix::fs::{Mode, OFlags, fstatfs, open};
use std::{
    fs::{self, File, Metadata},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(crate) struct Media {
    root: PathBuf,
    lock: PathBuf,
    directories: Vec<PathBuf>,
    uid: u32,
    gid: u32,
}

impl Media {
    pub fn declared(context: &ContextData, uid: u32, gid: u32) -> anyhow::Result<Option<Self>> {
        let resources = &context.contract.resources;
        let [storage] = resources.business_paths.as_slice() else {
            return Ok(None);
        };
        if storage.base != "config"
            || storage.value != "/storage_dir"
            || storage.encoding != "path"
            || !storage.suffix.is_empty()
        {
            return Ok(None);
        }
        let root = context.path(storage)?;
        if root.starts_with(&context.data_dir) {
            return Ok(None);
        }
        let Some(lock) = resources
            .runtime_locks
            .iter()
            .map(|entry| &entry.path)
            .find(|spec| {
                spec.encoding == "sibling-lock"
                    && spec.base == storage.base
                    && spec.value == storage.value
                    && spec.suffix == ".ana-server.lock"
            })
        else {
            return Ok(None);
        };
        let lock = context.path(lock)?;
        let name = root
            .file_name()
            .and_then(|name| name.to_str())
            .context("media name missing")?;
        ensure!(
            lock == root.with_file_name(format!(".{name}.ana-server.lock")),
            "media lock differs from declared storage"
        );
        let directories = resources
            .business_directories
            .iter()
            .map(|spec| context.path(spec))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(Self {
            root,
            lock,
            directories,
            uid,
            gid,
        }))
    }

    /// Bind the check to the same inode used for creation, flock or recovery.
    /// POSIX filesystems always go through the normal owner and mode checks.
    pub fn fixed(media: Option<&Self>, path: &Path, info: &Metadata) -> anyhow::Result<bool> {
        let Some(media) = media else { return Ok(false) };
        let lock = path == media.lock;
        if !lock
            && !(path.parent() == Some(&media.root)
                && media.directories.iter().any(|dir| dir == path))
        {
            return Ok(false);
        }
        normalized(path)?;
        let file = File::from(open(
            path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let opened = file.metadata()?;
        ensure!(
            (opened.dev(), opened.ino()) == (info.dev(), info.ino()),
            "media inode changed"
        );
        // Linux EXFAT_SUPER_MAGIC, not a path or volume label.
        if fstatfs(&file)?.f_type != 0x2011_bab0 {
            return Ok(false);
        }
        normalized(&media.root)?;
        let parent = fs::symlink_metadata(media.root.parent().context("media parent missing")?)?;
        let storage = fs::symlink_metadata(&media.root)?;
        let owned = |entry: &Metadata| {
            entry.dev() == opened.dev() && entry.uid() == media.uid && entry.gid() == media.gid
        };
        let directory = |entry: &Metadata| {
            owned(entry) && entry.is_dir() && matches!(entry.mode() & 0o7777, 0o700 | 0o770)
        };
        ensure!(
            media.uid != 0
                && media.gid != 0
                && directory(&parent)
                && directory(&storage)
                && if lock {
                    owned(&opened)
                        && opened.is_file()
                        && opened.nlink() == 1
                        && matches!(opened.mode() & 0o7777, 0o600 | 0o660)
                } else {
                    directory(&opened)
                },
            "exFAT media and parent require service UID/private GID, directories 0700 or 0770 and lock 0600 or 0660 on one device"
        );
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn group_writable_posix_media_never_uses_the_mount_exception() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        let lock = tmp.path().join(".media.ana-server.lock");
        let uploads = root.join("uploads");
        fs::create_dir_all(&uploads).unwrap();
        let file = File::create_new(&lock).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o660))
            .unwrap();
        let held = file.metadata().unwrap();
        let media = Media {
            root,
            lock: lock.clone(),
            directories: vec![uploads.clone()],
            uid: held.uid(),
            gid: held.gid(),
        };
        assert!(!Media::fixed(Some(&media), &lock, &held).unwrap());
        assert!(!Media::fixed(Some(&media), &uploads, &fs::metadata(&uploads).unwrap()).unwrap());
        fs::rename(&lock, tmp.path().join("replaced")).unwrap();
        File::create_new(&lock).unwrap();
        assert!(Media::fixed(Some(&media), &lock, &held).is_err());
    }
}
