//! Descriptor-bound access to existing private directories.

use rustix::fs::{Mode, OFlags, fstat, open, openat};
use rustix::process::geteuid;
use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub(super) const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn open_directory(path: &Path) -> Result<File, Error> {
    if !path.is_absolute() {
        return Err(Error::AbsolutePathRequired(path.to_path_buf()));
    }
    let mut descriptor = open("/", DIRECTORY_FLAGS, Mode::empty()).map_err(io::Error::from)?;
    for component in path.components() {
        match component {
            Component::RootDir => (),
            Component::Normal(name) => {
                descriptor = openat(&descriptor, name, DIRECTORY_FLAGS, Mode::empty())
                    .map_err(io::Error::from)?;
            }
            _ => return Err(Error::UnsafePath(path.to_path_buf())),
        }
    }
    Ok(File::from(descriptor))
}

pub struct PrivateDirectory {
    path: PathBuf,
    directory: File,
}

impl PrivateDirectory {
    /// Hold the existing inode without creating the directory or changing its permissions.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let directory = open_directory(path)?;
        let stat = fstat(&directory).map_err(io::Error::from)?;
        check_private(path, stat.st_uid, stat.st_mode)?;
        Ok(Self {
            path: path.to_path_buf(),
            directory,
        })
    }

    /// Confirm the named path still refers to the same, privately owned directory.
    pub fn verify_identity(&self) -> Result<(), Error> {
        let named = fs::symlink_metadata(&self.path)?;
        let held = self.directory.metadata()?;
        if !named.is_dir()
            || named.file_type().is_symlink()
            || (named.dev(), named.ino()) != (held.dev(), held.ino())
        {
            return Err(Error::UnsafePath(self.path.clone()));
        }
        check_private(&self.path, named.uid(), named.mode())
    }

    #[cfg(test)]
    pub(super) fn create(path: &Path) -> Result<Self, Error> {
        use std::os::unix::fs::DirBuilderExt;

        fs::DirBuilder::new().mode(0o700).create(path)?;
        Self::open_existing(path)
    }
}

fn check_private(path: &Path, uid: u32, mode: u32) -> Result<(), Error> {
    if uid != geteuid().as_raw() || mode & 0o7777 != 0o700 {
        return Err(Error::UnsafePermissions(path.to_path_buf()));
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("an absolute path is required: {0:?}")]
    AbsolutePathRequired(PathBuf),
    #[error("unsafe directory path: {0:?}")]
    UnsafePath(PathBuf),
    #[error("path is not privately owned with exact permissions: {0:?}")]
    UnsafePermissions(PathBuf),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn rejects_missing_insecure_replaced_and_linked_directories() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("private");
        assert!(PrivateDirectory::open_existing(&path).is_err());
        assert!(!path.exists());

        let held = PrivateDirectory::create(&path).unwrap();
        held.verify_identity().unwrap();
        let moved = temp.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        PrivateDirectory::create(&moved.join("child")).unwrap();
        symlink(&moved, &path).unwrap();
        assert!(PrivateDirectory::open_existing(&path).is_err());
        assert!(held.verify_identity().is_err());
        assert!(open_directory(&path.join("child")).is_err());

        fs::remove_file(&path).unwrap();
        PrivateDirectory::create(&path).unwrap();
        assert!(held.verify_identity().is_err());

        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            PrivateDirectory::open_existing(&path),
            Err(Error::UnsafePermissions(_))
        ));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
}
