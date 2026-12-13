use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use std::{fs::File, os::fd::AsRawFd, os::unix::fs::MetadataExt, path::Component};

use anyhow::{Context, ensure};
#[cfg(target_os = "linux")]
use rustix::{
    fs::{
        AtFlags, FileType, FlockOperation, Mode, OFlags, ResolveFlags, flock, fstat, open, openat2,
        statat,
    },
    io::Errno,
};

pub(crate) struct RuntimeLock {
    #[cfg(target_os = "linux")]
    locations: Vec<LockedLocation>,
}

#[cfg(target_os = "linux")]
impl RuntimeLock {
    pub(crate) fn acquire(database: &Path, data_dir: &Path) -> anyhow::Result<Self> {
        let mut locations = vec![
            lock_location(database, "SQLite database", ResourceKind::RegularFile)?,
            lock_location(data_dir, "DATA_DIR", ResourceKind::Directory)?,
        ];
        locations.sort_by(|left, right| left.path.cmp(&right.path));
        locations.dedup_by(|left, right| left.path == right.path);
        let filesystem_root = open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut locked_locations = Vec::with_capacity(locations.len());
        for location in locations {
            let relative_parent = location
                .parent
                .strip_prefix("/")
                .context("runtime lock parent must be absolute")?;
            let relative_parent = if relative_parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                relative_parent
            };
            let resolve =
                ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_SYMLINKS;
            // Relative lookups and inode checks only need a directory anchor.
            // The service can traverse an external storage parent without reading it.
            let parent_fd = openat2(
                &filesystem_root,
                relative_parent,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                resolve,
            )
            .with_context(|| "open ana-server runtime lock parent without following links")?;
            let initial_resource = match statat(
                &parent_fd,
                &location.resource_name,
                AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(metadata) => {
                    let actual = FileType::from_raw_mode(metadata.st_mode);
                    ensure!(
                        actual == location.kind.file_type(),
                        "ana-server runtime resource is a symbolic link or has the wrong type"
                    );
                    if actual == FileType::RegularFile {
                        ensure!(
                            metadata.st_nlink == 1,
                            "ana-server SQLite resource has multiple hard links"
                        );
                    }
                    Some((metadata.st_dev, metadata.st_ino))
                }
                Err(Errno::NOENT) => None,
                Err(error) => {
                    return Err(std::io::Error::from(error))
                        .context("inspect ana-server runtime resource");
                }
            };
            let parent_metadata = fstat(&parent_fd)?;
            let fd = openat2(
                &parent_fd,
                &location.name,
                OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
                resolve,
            )
            .with_context(|| "open ana-server runtime lock")?;
            let metadata = fstat(&fd)?;
            ensure!(
                FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile
                    && metadata.st_nlink == 1,
                "runtime lock is not a single-link regular file"
            );
            match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => (),
                Err(Errno::WOULDBLOCK) => {
                    anyhow::bail!("ana-server service or diagnostic command is already running")
                }
                Err(error) => {
                    return Err(std::io::Error::from(error)).context("lock ana-server runtime");
                }
            }
            locked_locations.push(LockedLocation {
                lock: File::from(fd),
                lock_name: location.name,
                parent: File::from(parent_fd),
                original_parent: location.parent,
                resource_name: location.resource_name,
                kind: location.kind,
                parent_identity: (parent_metadata.st_dev, parent_metadata.st_ino),
                resource_identity: initial_resource,
            });
        }
        let lock = Self {
            locations: locked_locations,
        };
        lock.verify_original_paths()?;
        Ok(lock)
    }
    /// The actual SQLx database location stays bound to the directory owning
    /// the held database lock, including connections opened later by the pool.
    pub(crate) fn database_path(&self) -> anyhow::Result<PathBuf> {
        self.verify_original_paths()?;
        let location = self
            .locations
            .iter()
            .find(|location| matches!(location.kind, ResourceKind::RegularFile))
            .context("database runtime location is required")?;
        Ok(
            PathBuf::from(format!("/proc/self/fd/{}", location.parent.as_raw_fd()))
                .join(&location.resource_name),
        )
    }

    /// Metadata-only verification remains safe after SQLx starts: opening and
    /// closing another descriptor for its database would release POSIX locks.
    pub(crate) fn verify_original_paths(&self) -> anyhow::Result<()> {
        for location in &self.locations {
            let original_parent = std::fs::symlink_metadata(&location.original_parent)?;
            ensure!(
                original_parent.is_dir()
                    && (original_parent.dev(), original_parent.ino()) == location.parent_identity,
                "ana-server runtime resource parent changed after acquiring its lock"
            );
            location.verify_lock(&original_parent)?;
            let original_path = location.original_parent.join(&location.resource_name);
            let anchored = statat(
                &location.parent,
                &location.resource_name,
                AtFlags::SYMLINK_NOFOLLOW,
            );
            match (std::fs::symlink_metadata(original_path), anchored) {
                (Ok(original), Ok(anchored)) => {
                    ensure!(
                        FileType::from_raw_mode(anchored.st_mode) == location.kind.file_type()
                            && (original.dev(), original.ino())
                                == (anchored.st_dev, anchored.st_ino)
                            && location.resource_identity.is_none_or(
                                |identity| identity == (anchored.st_dev, anchored.st_ino)
                            ),
                        "ana-server runtime resource identity changed after acquiring its lock"
                    );
                    if matches!(location.kind, ResourceKind::RegularFile) {
                        ensure!(
                            anchored.st_nlink == 1,
                            "ana-server SQLite resource has multiple hard links"
                        );
                    }
                }
                (Err(original), Err(Errno::NOENT))
                    if original.kind() == std::io::ErrorKind::NotFound
                        && location.resource_identity.is_none() => {}
                _ => {
                    anyhow::bail!("ana-server runtime resource changed after acquiring its lock")
                }
            }
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
impl RuntimeLock {
    pub(crate) fn acquire(_database: &Path, _data_dir: &Path) -> anyhow::Result<Self> {
        anyhow::bail!("secure ana-server runtime locking requires Linux openat2")
    }
    pub(crate) fn database_path(&self) -> anyhow::Result<PathBuf> {
        anyhow::bail!("secure ana-server runtime locking requires Linux openat2")
    }
    pub(crate) fn verify_original_paths(&self) -> anyhow::Result<()> {
        anyhow::bail!("secure ana-server runtime locking requires Linux openat2")
    }
}

#[cfg(target_os = "linux")]
struct LockedLocation {
    lock: File,
    lock_name: std::ffi::OsString,
    parent: File,
    original_parent: PathBuf,
    resource_name: std::ffi::OsString,
    kind: ResourceKind,
    parent_identity: (u64, u64),
    resource_identity: Option<(u64, u64)>,
}

#[cfg(target_os = "linux")]
impl LockedLocation {
    fn verify_lock(&self, parent: &std::fs::Metadata) -> anyhow::Result<()> {
        let held = self.lock.metadata()?;
        let named = statat(&self.parent, &self.lock_name, AtFlags::SYMLINK_NOFOLLOW)?;
        let uid = rustix::process::geteuid().as_raw();
        ensure!(
            held.is_file()
                && held.nlink() == 1
                && held.uid() == uid
                && (held.dev(), held.ino()) == (named.st_dev, named.st_ino),
            "runtime lock owner or named inode changed"
        );
        // Only the storage sibling lock may have fixed exFAT group bits. Never
        // substitute a per-installation lock for this shared media identity.
        // Linux EXFAT_SUPER_MAGIC, from the locked descriptor, not the path.
        if matches!(self.kind, ResourceKind::Directory)
            && rustix::fs::fstatfs(&self.lock)?.f_type == 0x2011_bab0
        {
            let gid = rustix::process::getegid().as_raw();
            let storage =
                std::fs::symlink_metadata(self.original_parent.join(&self.resource_name))?;
            let directory = |entry: &std::fs::Metadata| {
                entry.is_dir()
                    && entry.dev() == held.dev()
                    && entry.uid() == uid
                    && entry.gid() == gid
                    && matches!(entry.mode() & 0o7777, 0o700 | 0o770)
            };
            ensure!(
                uid != 0
                    && gid != 0
                    && held.gid() == gid
                    && directory(parent)
                    && directory(&storage)
                    && matches!(held.mode() & 0o7777, 0o600 | 0o660),
                "exFAT media and parent require service UID/private GID, directories 0700 or 0770 and lock 0600 or 0660 on one device"
            );
        } else {
            ensure!(
                held.mode() & 0o7777 == 0o600,
                "runtime lock must be private"
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
struct LockLocation {
    path: PathBuf,
    parent: PathBuf,
    name: std::ffi::OsString,
    resource_name: std::ffi::OsString,
    kind: ResourceKind,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum ResourceKind {
    Directory,
    RegularFile,
}

#[cfg(target_os = "linux")]
impl ResourceKind {
    fn file_type(self) -> FileType {
        match self {
            Self::Directory => FileType::Directory,
            Self::RegularFile => FileType::RegularFile,
        }
    }
}

#[cfg(target_os = "linux")]
fn lock_location(resource: &Path, label: &str, kind: ResourceKind) -> anyhow::Result<LockLocation> {
    let absolute = if resource.is_absolute() {
        resource.to_path_buf()
    } else {
        std::env::current_dir()
            .context("resolve runtime lock working directory")?
            .join(resource)
    };
    let mut clean = PathBuf::from("/");
    for component in absolute.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(value) => clean.push(value),
            Component::ParentDir => {
                anyhow::bail!("{label} must not contain parent-directory components")
            }
            Component::Prefix(_) => anyhow::bail!("{label} has an unsupported path prefix"),
        }
    }
    let resource_name = clean
        .file_name()
        .with_context(|| format!("{label} must name a filesystem entry"))?
        .to_os_string();
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(&resource_name);
    lock_name.push(".ana-server.lock");
    let parent = clean
        .parent()
        .with_context(|| format!("{label} must have a parent directory"))?
        .to_path_buf();
    Ok(LockLocation {
        path: parent.join(&lock_name),
        parent,
        name: lock_name,
        resource_name,
        kind,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use uuid::Uuid;

    #[test]
    fn exclusive_runtime_lock_rejects_service_and_cli_overlap() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let data = root.join("data");
        let database = root.join("app.sqlite3");
        let first = RuntimeLock::acquire(&database, &data).unwrap();
        assert!(RuntimeLock::acquire(&database, &data).is_err());
        drop(first);
        RuntimeLock::acquire(&database, &data).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn either_shared_database_or_shared_data_directory_is_exclusive() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let database_a = root.join("a.sqlite3");
        let database_b = root.join("b.sqlite3");
        let data_a = root.join("data-a");
        let data_b = root.join("data-b");

        let same_database = RuntimeLock::acquire(&database_a, &data_a).unwrap();
        assert!(RuntimeLock::acquire(&database_a, &data_b).is_err());
        drop(same_database);

        let same_data = RuntimeLock::acquire(&database_a, &data_a).unwrap();
        assert!(RuntimeLock::acquire(&database_b, &data_a).is_err());
        drop(same_data);
        RuntimeLock::acquire(&database_b, &data_b).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn database_parent_and_generation_are_bound_to_the_held_lock() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        let database_parent = root.join("db");
        let data = root.join("data");
        std::fs::create_dir_all(&database_parent).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let path = database_parent.join("app.sqlite3");
        std::fs::write(&path, b"original generation").unwrap();
        let lock = RuntimeLock::acquire(&path, &data).unwrap();
        let anchored_path = lock.database_path().unwrap();
        assert_eq!(
            std::fs::read(&anchored_path).unwrap(),
            b"original generation"
        );
        std::fs::rename(&database_parent, root.join("original-db")).unwrap();
        std::fs::create_dir(&database_parent).unwrap();
        std::fs::write(&path, b"replacement generation").unwrap();
        assert_eq!(
            std::fs::read(anchored_path).unwrap(),
            b"original generation"
        );
        assert!(lock.verify_original_paths().is_err());
        assert!(lock.database_path().is_err());
        drop(lock);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacing_the_database_entry_cannot_rebind_a_held_lock() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let data = root.join("data");
        std::fs::create_dir(&data).unwrap();
        let path = root.join("app.sqlite3");
        std::fs::write(&path, b"original generation").unwrap();
        let lock = RuntimeLock::acquire(&path, &data).unwrap();
        std::fs::rename(&path, root.join("old.sqlite3")).unwrap();
        std::fs::write(&path, b"replacement generation").unwrap();
        assert!(lock.verify_original_paths().is_err());
        drop(lock);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ordinary_runtime_locks_require_private_modes_and_stable_named_inodes() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let database = tmp.path().join("db");
        let media = tmp.path().join("media");
        std::fs::create_dir(&media).unwrap();
        for name in [".db.ana-server.lock", ".media.ana-server.lock"] {
            let path = tmp.path().join(name);
            let lock = RuntimeLock::acquire(&database, &media).unwrap();
            std::fs::rename(&path, tmp.path().join(format!("{name}.old"))).unwrap();
            std::fs::write(&path, []).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(lock.verify_original_paths().is_err());
            drop(lock);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).unwrap();
            assert!(RuntimeLock::acquire(&database, &media).is_err());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn runtime_lock_rejects_a_symlink_in_the_parent_chain() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, root.join("linked-parent")).unwrap();
        let database = root.join("app.sqlite3");
        assert!(RuntimeLock::acquire(&database, &root.join("linked-parent/data")).is_err());
        assert!(!root.join("linked-parent/.data.ana-server.lock").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_lock_rejects_symlinked_database_and_data_resources() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        let real_data = root.join("real-data");
        std::fs::create_dir_all(&real_data).unwrap();
        let real_database = root.join("real.sqlite3");
        std::fs::write(&real_database, b"not-opened-by-lock-test").unwrap();
        let linked_database = root.join("linked.sqlite3");
        let linked_data = root.join("linked-data");
        symlink(&real_database, &linked_database).unwrap();
        symlink(&real_data, &linked_data).unwrap();

        assert!(RuntimeLock::acquire(&linked_database, &real_data).is_err());
        assert!(RuntimeLock::acquire(&real_database, &linked_data).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_lock_rejects_database_and_lock_file_hardlink_aliases() {
        let root = std::env::temp_dir().join(format!("media-runtime-lock-{}", Uuid::new_v4()));
        let data_a = root.join("data-a");
        let data_b = root.join("data-b");
        std::fs::create_dir_all(&data_a).unwrap();
        std::fs::create_dir_all(&data_b).unwrap();
        let database = root.join("app.sqlite3");
        let database_alias = root.join("alias.sqlite3");
        std::fs::write(&database, b"hardlink-identity-test").unwrap();
        std::fs::hard_link(&database, &database_alias).unwrap();
        assert!(RuntimeLock::acquire(&database, &data_a).is_err());
        assert!(RuntimeLock::acquire(&database_alias, &data_b).is_err());

        std::fs::remove_file(&database_alias).unwrap();
        let disposable = root.join("disposable.sqlite3");
        RuntimeLock::acquire(&disposable, &data_a).unwrap();
        let lock = root.join(".disposable.sqlite3.ana-server.lock");
        let aliased_database = root.join("lock-alias.sqlite3");
        let lock_alias = root.join(".lock-alias.sqlite3.ana-server.lock");
        std::fs::hard_link(lock, lock_alias).unwrap();
        assert!(RuntimeLock::acquire(&aliased_database, &data_b).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
