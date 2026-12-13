//! The same three Ana locks protect both the service and offline commands.
use crate::media::Media;
use anyhow::{Context, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

struct HeldInstance {
    path: PathBuf,
    file: File,
    uid: u32,
    gid: u32,
}
pub struct InstanceLocks {
    held: Vec<HeldInstance>,
    media: Option<Media>,
}
impl InstanceLocks {
    pub fn verify(&self) -> anyhow::Result<()> {
        for held in &self.held {
            verify_instance(
                &held.path,
                &held.file,
                held.uid,
                held.gid,
                self.media.as_ref(),
            )?;
        }
        Ok(())
    }
}
fn verify_instance(
    path: &Path,
    file: &File,
    uid: u32,
    gid: u32,
    media: Option<&Media>,
) -> anyhow::Result<()> {
    crate::contracts::normalized(path)?;
    let info = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    ensure!(
        info.is_file()
            && info.nlink() == 1
            && (Media::fixed(media, path, &info)? || info.mode() & 0o7777 == 0o600)
            && info.uid() == uid
            && info.gid() == gid
            && info.dev() == named.dev()
            && info.ino() == named.ino()
            && !named.file_type().is_symlink(),
        "instance lock type, owner or named inode differs"
    );
    Ok(())
}
pub fn instances(
    context: &crate::contracts::ContextData,
    uid: u32,
    gid: u32,
    layout: &crate::products::Layout,
    initialize: bool,
) -> anyhow::Result<InstanceLocks> {
    let media = Media::declared(context, uid, gid)?;
    let mut paths = layout.locks.clone();
    paths.sort();
    // Inspect every existing identity before creating the first missing lock.
    for path in &paths {
        if path.try_exists()? {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(path)?;
            verify_instance(path, &file, uid, gid, media.as_ref())?;
        } else {
            ensure!(initialize, "declared instance lock is missing");
        }
    }
    let mut locks = Vec::with_capacity(paths.len());
    for path in paths {
        crate::contracts::normalized(&path)?;
        let file = if initialize && !path.try_exists()? {
            let parent = path.parent().context("instance lock parent missing")?;
            crate::contracts::normalized(parent)?;
            ensure!(
                fs::symlink_metadata(parent)?.is_dir(),
                "instance lock parent is not a physical directory"
            );
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(&path)?;
            let info = file.metadata()?;
            if !Media::fixed(media.as_ref(), &path, &info)? {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            file.sync_all()?;
            File::open(parent)?.sync_all()?;
            file
        } else {
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(&path)?
        };
        verify_instance(&path, &file, uid, gid, media.as_ref())?;
        rustix::fs::flock(
            file.as_fd(),
            rustix::fs::FlockOperation::NonBlockingLockExclusive,
        )
        .context("another Ana instance or offline command holds the database or media lock")?;
        locks.push(HeldInstance {
            path,
            file,
            uid,
            gid,
        });
    }
    let locks = InstanceLocks { held: locks, media };
    locks.verify()?;
    Ok(locks)
}

pub fn publish_database(path: &Path, image: &[u8], uid: u32, gid: u32) -> anyhow::Result<()> {
    use rustix::fs::{
        AtFlags, CWD, Mode, OFlags, ResolveFlags, linkat, open, openat, openat2, statat,
    };
    crate::contracts::normalized(path)?;
    let parent = path.parent().context("database parent missing")?;
    let root = open(
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let dir = File::from(openat2(
        root,
        parent.strip_prefix("/")?,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_SYMLINKS,
    )?);
    let stat = dir.metadata()?;
    ensure!(
        (stat.uid(), stat.gid()) == (uid, gid) && stat.mode() & 0o7777 == 0o700,
        "database directory is not private to this service account"
    );
    // An interrupted first run leaves no named partial database. The only
    // publication operation is a non-replacing link on the *state* volume;
    // no hard links, chmod or ownership changes are required on media.
    let mut file=File::from(openat(&dir,".",OFlags::TMPFILE|OFlags::RDWR|OFlags::CLOEXEC,Mode::from_raw_mode(0o600))
        .context("Ana private state needs a local filesystem with Linux anonymous files (for example ext4)")?);
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(image)?;
    file.sync_all()?;
    let written = file.metadata()?;
    ensure!(
        written.is_file()
            && written.nlink() == 0
            && written.uid() == uid
            && written.gid() == gid
            && written.mode() & 0o7777 == 0o600
            && written.len() == image.len() as u64,
        "new database must be an anonymous private file owned by the service account"
    );
    let name = path.file_name().context("missing database file name")?;
    linkat(
        CWD,
        format!("/proc/self/fd/{}", file.as_raw_fd()),
        &dir,
        name,
        AtFlags::SYMLINK_FOLLOW,
    )
    .context("publish the new Ana database without replacing existing state")?;
    let named = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    ensure!(
        named.st_nlink == 1 && (named.st_dev, named.st_ino) == (written.dev(), written.ino()),
        "published database identity changed"
    );
    dir.sync_all()
        .context("the database was published but directory sync failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publishes_once_without_any_named_partial_state() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        let stat = fs::metadata(root.path())?;
        let path = root.path().join("ana-server.sqlite3");
        publish_database(&path, b"first", stat.uid(), stat.gid())?;
        let before = fs::metadata(&path)?;
        assert_eq!(before.mode() & 0o7777, 0o600);
        assert_eq!(before.nlink(), 1);
        assert!(publish_database(&path, b"second", stat.uid(), stat.gid()).is_err());
        assert_eq!(before.ino(), fs::metadata(&path)?.ino());
        assert_eq!(fs::read(path)?, b"first");
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn lock_verification_detects_name_rebinding_and_private_mode_changes() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join(".state-instance.lock");
        let file = File::create_new(&path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        let owner = file.metadata()?;
        let verify = || verify_instance(&path, &file, owner.uid(), owner.gid(), None);
        verify()?;
        file.set_permissions(fs::Permissions::from_mode(0o660))?;
        assert!(verify().is_err());
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        fs::rename(&path, tmp.path().join("old"))?;
        File::create_new(&path)?;
        assert!(verify().is_err());
        Ok(())
    }
}
