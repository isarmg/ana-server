//! Descriptor-bound private writes and explicit inheritance of the tool lock.
use crate::media::Media;
use anyhow::{Context, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Write,
    os::{
        fd::{AsFd, FromRawFd},
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

#[allow(unsafe_code)] // F_DUPFD_CLOEXEC atomically returns a new owned valid FD.
pub fn inherited(descriptor: i32) -> anyhow::Result<File> {
    ensure!(
        (3..1_048_576).contains(&descriptor),
        "invalid inherited tool lock descriptor"
    );
    let duplicate = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 64) };
    if duplicate < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(duplicate) })
}

pub fn tool_lock(root: &Path, descriptor: i32) -> anyhow::Result<File> {
    let lock = inherited(descriptor)?;
    let path = root.join("maintenance/tool.lock");
    crate::contracts::normalized(&path)?;
    let expected = fs::symlink_metadata(path)?;
    let held = lock.metadata()?;
    ensure!(
        held.is_file()
            && held.nlink() == 1
            && held.uid() == 0
            && held.mode() & 0o7777 == 0o600
            && held.dev() == expected.dev()
            && held.ino() == expected.ino(),
        "inherited tool lock differs from administrator-owned named inode"
    );
    rustix::fs::flock(
        lock.as_fd(),
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    Ok(lock)
}

pub fn private_directory(path: &Path) -> anyhow::Result<()> {
    crate::contracts::normalized(path)?;
    if !path.try_exists()? {
        let parent = path.parent().context("private directory has no parent")?;
        if !parent.try_exists()? {
            private_directory(parent)?;
        }
        fs::DirBuilder::new().mode(0o700).create(path)?;
        crate::creation::record(path, &fs::symlink_metadata(path)?)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        File::open(parent)?.sync_all()?;
    }
    let info = fs::symlink_metadata(path)?;
    ensure!(
        info.is_dir() && info.mode() & 0o7777 == 0o700,
        "private directory mode differs"
    );
    Ok(())
}

#[cfg(test)]
pub fn create(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    private_directory(path.parent().context("private file parent missing")?)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    crate::creation::record(path, &file.metadata()?)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    File::open(path.parent().context("file parent missing")?)?.sync_all()?;
    Ok(())
}

pub fn assign(path: &Path, uid: u32, gid: u32, directory: bool) -> anyhow::Result<()> {
    crate::contracts::normalized(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let info = file.metadata()?;
    ensure!(
        info.is_dir() == directory
            && (info.is_file() || info.is_dir())
            && (directory || info.nlink() == 1),
        "assignment resource type differs"
    );
    rustix::fs::fchown(
        &file,
        Some(rustix::process::Uid::from_raw(uid)),
        Some(rustix::process::Gid::from_raw(gid)),
    )?;
    file.set_permissions(fs::Permissions::from_mode(if directory {
        0o700
    } else {
        0o600
    }))?;
    file.sync_all()?;
    Ok(())
}

pub fn new_database(path: &Path) -> anyhow::Result<()> {
    private_directory(path.parent().context("database parent missing")?)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    crate::creation::record(path, &file.metadata()?)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.flush()?;
    file.sync_all()?;
    File::open(path.parent().context("database parent missing")?)?.sync_all()?;
    Ok(())
}

/// Keep all declared current runtime locks held. Inherited descriptors retain
/// the same open-file description; products never participate in this protocol.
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
    pub fn empty() -> Self {
        Self {
            held: Vec::new(),
            media: None,
        }
    }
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
    arguments: &[String],
    initialize: bool,
) -> anyhow::Result<InstanceLocks> {
    let media = Media::declared(context, uid, gid)?;
    let paths = context
        .contract
        .resources
        .runtime_locks
        .iter()
        .map(|spec| context.path(&spec.path))
        .collect::<anyhow::Result<BTreeSet<_>>>()?;
    ensure!(
        !paths.is_empty() && paths.len() == context.contract.resources.runtime_locks.len(),
        "runtime lock declarations repeat or are missing"
    );
    let mut inherited_descriptors = BTreeMap::new();
    for argument in arguments {
        let (path, descriptor) = argument
            .rsplit_once('=')
            .context("instance descriptor mapping must be PATH=FD")?;
        let path = PathBuf::from(path);
        crate::contracts::normalized(&path)?;
        ensure!(
            paths.contains(&path)
                && inherited_descriptors
                    .insert(path, descriptor.parse::<i32>()?)
                    .is_none(),
            "instance descriptor names an extra or repeated path"
        );
    }
    ensure!(
        inherited_descriptors.is_empty() || inherited_descriptors.len() == paths.len(),
        "inherited instance descriptors must cover the complete declared set"
    );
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
        let file = if let Some(descriptor) = inherited_descriptors.get(&path) {
            inherited(*descriptor)?
        } else if initialize && !path.try_exists()? {
            let parent = path.parent().context("instance lock parent missing")?;
            crate::contracts::normalized(parent)?;
            if !parent.try_exists()? {
                ensure!(
                    context
                        .contract
                        .resources
                        .private_directories
                        .iter()
                        .any(|spec| context
                            .path(spec)
                            .is_ok_and(|private| parent == private || parent.starts_with(private))),
                    "uncreated external instance lock parent is not a private directory"
                );
                private_directory(parent)?;
            }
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
            crate::creation::record(&path, &info)?;
            if !Media::fixed(media.as_ref(), &path, &info)? {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
                rustix::fs::fchown(
                    &file,
                    Some(rustix::process::Uid::from_raw(uid)),
                    Some(rustix::process::Gid::from_raw(gid)),
                )?;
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
        )?;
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

pub fn business_directory(
    path: &Path,
    uid: u32,
    gid: u32,
    media: Option<&Media>,
) -> anyhow::Result<()> {
    crate::contracts::normalized(path)?;
    if path.try_exists()? {
        let info = fs::symlink_metadata(path)?;
        ensure!(info.is_dir(), "business layout path is not a directory");
        Media::fixed(media, path, &info)?;
        return Ok(());
    }
    ensure!(
        fs::symlink_metadata(path.parent().context("business parent missing")?)?.is_dir(),
        "business layout parent is missing"
    );
    fs::DirBuilder::new().mode(0o700).create(path)?;
    let info = fs::symlink_metadata(path)?;
    crate::creation::record(path, &info)?;
    if !Media::fixed(media, path, &info)? {
        assign(path, uid, gid, true)?;
    }
    File::open(path.parent().context("business parent missing")?)?.sync_all()?;
    Ok(())
}
