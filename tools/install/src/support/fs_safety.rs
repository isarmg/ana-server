//! Descriptor-relative atomic writes of private Linux installer state.
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{AtFlags, FileType, Mode, OFlags, fstat, open, openat, renameat, statat, unlinkat},
    process::geteuid,
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

// The walk requires search permission on ancestors, not listing permission.
const WALK_FLAGS: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Exactly one canonical directory entry.
pub struct EntryName(PathBuf);
impl EntryName {
    pub fn new(name: impl AsRef<OsStr>) -> Result<Self, Error> {
        let path = Path::new(name.as_ref());
        let mut components = path.components();
        if path.as_os_str().as_encoded_bytes().contains(&0)
            || !matches!(components.next(), Some(Component::Normal(name)) if name == path.as_os_str())
            || components.next().is_some()
        {
            return Err(Error::UnsafeRelativePath(path.into()));
        }
        Ok(Self(path.into()))
    }
}

pub struct PrivateDirectory(File);
impl PrivateDirectory {
    /// Open private state without following links or repairing permissions.
    /// Its owner and root may administer it.
    pub fn open_for_administration(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let directory = open_directory(path)?;
        let stat = fstat(&directory).map_err(io::Error::from)?;
        let uid = geteuid().as_raw();
        if (stat.st_uid != uid && uid != 0) || stat.st_mode & 0o7777 != 0o700 {
            return Err(Error::UnsafePermissions(path.into()));
        }
        Ok(Self(directory))
    }
}

pub struct AtomicFile;
impl AtomicFile {
    pub fn create(
        directory: &PrivateDirectory,
        name: &EntryName,
        bytes: &[u8],
    ) -> Result<(), Error> {
        atomic_write(&directory.0, &name.0, bytes, true)
    }
    pub fn replace(
        directory: &PrivateDirectory,
        name: &EntryName,
        bytes: &[u8],
    ) -> Result<(), Error> {
        atomic_write(&directory.0, &name.0, bytes, false)
    }
}

fn open_directory(path: &Path) -> Result<File, Error> {
    if !path.is_absolute() {
        return Err(Error::AbsolutePathRequired(path.to_path_buf()));
    }
    let mut fd = open("/", WALK_FLAGS, Mode::empty()).map_err(io::Error::from)?;
    for component in path.components() {
        match component {
            Component::RootDir => (),
            Component::Normal(name) => {
                fd = openat(&fd, name, WALK_FLAGS, Mode::empty()).map_err(io::Error::from)?;
            }
            _ => return Err(Error::UnsafeRelativePath(path.to_path_buf())),
        }
    }
    // Return a readable handle anchored to the verified final directory, so
    // fsync is supported without a pathname rewalk.
    let fd = openat(&fd, ".", DIRECTORY_FLAGS, Mode::empty()).map_err(io::Error::from)?;
    Ok(File::from(fd))
}

fn regular_single_link(fd: impl AsFd, path: &Path) -> Result<rustix::fs::Stat, Error> {
    let stat = fstat(fd).map_err(io::Error::from)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Error::UnsafeFileType(path.to_path_buf()));
    }
    if stat.st_nlink != 1 {
        return Err(Error::MultipleLinks(path.to_path_buf()));
    }
    Ok(stat)
}

fn validate_destination(directory: &File, name: &Path) -> Result<(), Error> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                return Err(Error::UnsafeFileType(name.into()));
            }
            if stat.st_nlink != 1 {
                return Err(Error::MultipleLinks(name.into()));
            }
            Ok(())
        }
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(io::Error::from(error).into()),
    }
}

fn atomic_write(
    directory: &File,
    name: &Path,
    bytes: &[u8],
    create_only: bool,
) -> Result<(), Error> {
    validate_destination(directory, name)?;
    let temporary = temporary_name()?;
    let fd: OwnedFd = openat(
        directory,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(io::Error::from)?;
    let mut file = File::from(fd);
    let result = (|| {
        inherit_owner(&file, directory)?;
        let identity = regular_single_link(&file, Path::new(&temporary))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        validate_destination(directory, name)?;
        if create_only {
            no_clobber_publish(directory, Path::new(&temporary), name)?;
        } else {
            renameat(directory, temporary.as_str(), directory, name).map_err(io::Error::from)?;
        }
        let published =
            statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
        if (identity.st_dev, identity.st_ino) != (published.st_dev, published.st_ino) {
            return Err(Error::IdentityChanged(name.into()));
        }
        directory
            .sync_all()
            .map_err(Error::PublishedDurabilityUnknown)
    })();
    if result.is_err() {
        // Our exclusive temporary lives under the held private directory handle.
        let _ = unlinkat(directory, temporary.as_str(), AtFlags::empty());
    }
    result
}

fn inherit_owner(file: &File, parent: &File) -> Result<(), Error> {
    let parent = fstat(parent).map_err(io::Error::from)?;
    let current = fstat(file).map_err(io::Error::from)?;
    if (parent.st_uid, parent.st_gid) != (current.st_uid, current.st_gid) {
        let uid = rustix::process::Uid::from_raw(parent.st_uid);
        let gid = rustix::process::Gid::from_raw(parent.st_gid);
        rustix::fs::fchown(file, Some(uid), Some(gid)).map_err(io::Error::from)?;
    }
    Ok(())
}

fn no_clobber_publish(directory: &File, source: &Path, destination: &Path) -> Result<(), Error> {
    let file = File::from(
        openat(
            directory,
            source,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?,
    );
    let identity = regular_single_link(&file, source)?;
    file.sync_all()?;
    rustix::fs::renameat_with(
        directory,
        source,
        directory,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|error| {
        if error == rustix::io::Errno::EXIST {
            Error::DestinationExists(destination.into())
        } else {
            io::Error::from(error).into()
        }
    })?;
    let current = statat(directory, destination, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| Error::PublishedDurabilityUnknown(error.into()))?;
    if (identity.st_dev, identity.st_ino) != (current.st_dev, current.st_ino) {
        return Err(Error::IdentityChanged(destination.into()));
    }
    directory
        .sync_all()
        .map_err(Error::PublishedDurabilityUnknown)
}

fn temporary_name() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Randomness)?;
    let nonce: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(".xcsc-atomic-{nonce}.tmp"))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("secure randomness unavailable")]
    Randomness,
    #[error("an absolute path is required: {0:?}")]
    AbsolutePathRequired(PathBuf),
    #[error("unsafe relative path: {0:?}")]
    UnsafeRelativePath(PathBuf),
    #[error("path is not a regular unlinked object: {0:?}")]
    UnsafeFileType(PathBuf),
    #[error("path has multiple links: {0:?}")]
    MultipleLinks(PathBuf),
    #[error("path is not privately owned with exact permissions: {0:?}")]
    UnsafePermissions(PathBuf),
    #[error("directory entry identity changed: {0:?}")]
    IdentityChanged(PathBuf),
    #[error("publication happened but durability could not be confirmed: {0}")]
    PublishedDurabilityUnknown(io::Error),
    #[error("destination already exists: {0:?}")]
    DestinationExists(PathBuf),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    };

    #[test]
    fn create_and_replace_keep_private_state() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        fs::DirBuilder::new().mode(0o700).create(&state)?;
        let directory = PrivateDirectory::open_for_administration(&state)?;
        let name = EntryName::new("created.json")?;
        let destination = state.join("created.json");
        AtomicFile::create(&directory, &name, b"old")?;
        assert!(matches!(
            AtomicFile::create(&directory, &name, b"other"),
            Err(Error::DestinationExists(_))
        ));
        assert_eq!(fs::read(&destination)?, b"old");
        AtomicFile::replace(&directory, &name, b"new")?;
        assert_eq!(fs::read(&destination)?, b"new");
        assert_eq!(fs::metadata(&destination)?.mode() & 0o7777, 0o600);
        assert_eq!(fs::read_dir(state)?.count(), 1);
        Ok(())
    }

    #[test]
    fn administrative_writes_reject_aliased_state() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        fs::DirBuilder::new().mode(0o700).create(&state)?;
        let alias = root.path().join("alias");
        symlink(&state, &alias)?;
        assert!(PrivateDirectory::open_for_administration(alias).is_err());
        for path in [
            "",
            ".",
            "../created.json",
            "nested/file",
            "created.json/",
            "/created.json",
        ] {
            assert!(EntryName::new(path).is_err(), "{path:?}");
        }
        let directory = PrivateDirectory::open_for_administration(&state)?;
        let outside = root.path().join("outside");
        fs::write(&outside, b"unchanged")?;
        let destination = state.join("created.json");
        let name = EntryName::new("created.json")?;
        symlink(&outside, &destination)?;
        assert!(matches!(
            AtomicFile::replace(&directory, &name, b"new"),
            Err(Error::UnsafeFileType(_))
        ));
        fs::remove_file(&destination)?;
        fs::hard_link(&outside, &destination)?;
        assert!(matches!(
            AtomicFile::replace(&directory, &name, b"new"),
            Err(Error::MultipleLinks(_))
        ));
        assert_eq!(fs::read(&outside)?, b"unchanged");
        Ok(())
    }
}
