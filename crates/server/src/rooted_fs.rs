type DirectoryNames = Box<dyn Iterator<Item = std::io::Result<std::ffi::OsString>> + Send>;
type MountChild<'a> = (&'a str, Option<fn(&[u8]) -> bool>);

#[cfg(target_os = "linux")]
mod platform {
    use rustix::{
        fd::OwnedFd,
        fs::{
            AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, RenameFlags, ResolveFlags, Stat,
            flock, fstat, fsync, mkdirat, openat2, renameat_with, statat, unlinkat,
        },
        io::{Errno, dup},
    };
    use std::{
        fmt,
        fs::File,
        os::unix::ffi::OsStrExt,
        path::{Component, Path},
        sync::Arc,
    };

    #[cfg(test)]
    use std::sync::Mutex;

    #[derive(Clone)]
    pub(crate) struct RootedFs {
        inner: Arc<RootedFsInner>,
    }

    struct RootedFsInner {
        root: File,
        resolve: ResolveFlags,
        #[cfg(test)]
        before_operation: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    struct OpenedParent {
        fd: OwnedFd,
        name: std::ffi::OsString,
    }

    impl fmt::Debug for RootedFs {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.debug_struct("RootedFs").finish_non_exhaustive()
        }
    }

    impl RootedFs {
        #[cfg(test)]
        pub(crate) fn new(root_path: &Path) -> std::io::Result<Self> {
            let root = rustix::fs::open(
                root_path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            Ok(Self::from_directory(File::from(root)))
        }

        pub(crate) fn from_directory(root: File) -> Self {
            Self {
                inner: Arc::new(RootedFsInner {
                    root,
                    resolve: ResolveFlags::BENEATH
                        | ResolveFlags::NO_MAGICLINKS
                        | ResolveFlags::NO_SYMLINKS,
                    #[cfg(test)]
                    before_operation: Mutex::new(None),
                }),
            }
        }

        pub(crate) fn verify_root(&self, path: &Path) -> std::io::Result<()> {
            use std::os::unix::fs::MetadataExt as _;
            let held = self.inner.root.metadata()?;
            let named = std::fs::symlink_metadata(path)?;
            if !named.is_dir() || (held.dev(), held.ino()) != (named.dev(), named.ino()) {
                return Err(unsafe_entry(
                    "the media directory was replaced or unmounted",
                ));
            }
            Ok(())
        }

        pub(crate) fn ensure_dir(&self, path: &Path) -> std::io::Result<()> {
            validate_relative(path)?;
            self.run_before_operation_hook();
            self.open_directory(path, true).map(drop)
        }

        pub(crate) fn require_directory(&self, path: &Path) -> std::io::Result<()> {
            validate_relative(path)?;
            self.open_directory(path, false).map(drop)
        }

        /// Resolve existing prefixes without creating the unassigned tail. Identity
        /// comparisons are local to this check, never persisted across mounts.
        pub(crate) fn existing_directory_chain(
            &self,
            path: &Path,
        ) -> std::io::Result<Vec<(u64, u64)>> {
            validate_relative(path)?;
            let mut current = dup(&self.inner.root).map_err(std::io::Error::from)?;
            let mut identities = Vec::new();
            for component in path.components() {
                current = match openat2(
                    &current,
                    component.as_os_str(),
                    OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                    self.inner.resolve,
                ) {
                    Ok(directory) => directory,
                    Err(Errno::NOENT) => break,
                    Err(error) => return Err(error.into()),
                };
                let stat = fstat(&current).map_err(std::io::Error::from)?;
                identities.push((stat.st_dev, stat.st_ino));
            }
            Ok(identities)
        }

        /// The account root may be its own mount. A nested mount underneath
        /// it would break publication between staging and an object shard.
        pub(crate) fn require_same_mount(
            &self,
            root: &Path,
            children: &[super::MountChild<'_>],
        ) -> std::io::Result<()> {
            let account = self.open_directory(root, false)?;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let resolve = self.inner.resolve | ResolveFlags::NO_XDEV;
            for &(child, subdirectories) in children {
                validate_relative(Path::new(child))?;
                let check = || -> std::io::Result<()> {
                    let directory = openat2(&account, child, flags, Mode::empty(), resolve)?;
                    if let Some(include) = subdirectories {
                        // Check the matching names even if d_type isn't a directory.
                        let mut entries = Dir::new(directory)?;
                        while let Some(entry) = entries.read() {
                            let entry = entry?;
                            let name = entry.file_name();
                            if include(name.to_bytes()) {
                                openat2(entries.fd()?, name, flags, Mode::empty(), resolve)
                                    .map_err(|error| {
                                        std::io::Error::other(format!("{name:?}: {error}"))
                                    })?;
                            }
                        }
                    }
                    Ok(())
                };
                check().map_err(|error| {
                    std::io::Error::new(
                        error.kind(),
                        format!("invalid {child} directory or nested mount: {error}"),
                    )
                })?;
            }
            Ok(())
        }

        pub(crate) fn create_new(&self, path: &Path) -> std::io::Result<tokio::fs::File> {
            self.create_new_std(path).map(tokio::fs::File::from_std)
        }

        pub(crate) fn create_new_std(&self, path: &Path) -> std::io::Result<File> {
            validate_relative(path)?;
            let parent = path.parent().unwrap_or_else(|| Path::new(""));
            if !parent.as_os_str().is_empty() {
                self.open_directory(parent, true)?;
            }
            self.run_before_operation_hook();
            let fd = openat2(
                &self.inner.root,
                path,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
                self.inner.resolve,
            )
            .map_err(std::io::Error::from)?;
            require_regular(&fd)?;
            Ok(File::from(fd))
        }

        pub(crate) fn open_read_std(&self, path: &Path) -> std::io::Result<(File, u64)> {
            validate_relative(path)?;
            self.run_before_operation_hook();
            let fd = openat2(
                &self.inner.root,
                path,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                self.inner.resolve,
            )
            .map_err(std::io::Error::from)?;
            let stat = require_regular(&fd)?;
            let size = u64::try_from(stat.st_size).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "negative file size")
            })?;
            Ok((File::from(fd), size))
        }

        pub(crate) fn open_lock_file(&self, path: &Path) -> std::io::Result<File> {
            validate_relative(path)?;
            let parent = path.parent().unwrap_or_else(|| Path::new(""));
            if !parent.as_os_str().is_empty() {
                self.open_directory(parent, true)?;
            }
            self.run_before_operation_hook();
            let fd = openat2(
                &self.inner.root,
                path,
                OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
                self.inner.resolve,
            )
            .map_err(std::io::Error::from)?;
            require_regular(&fd)?;
            Ok(File::from(fd))
        }

        pub(crate) fn lock_exclusive(file: &File) -> std::io::Result<()> {
            flock(file, FlockOperation::LockExclusive).map_err(std::io::Error::from)
        }

        pub(crate) fn sync_parent(&self, path: &Path) -> std::io::Result<()> {
            validate_relative(path)?;
            self.run_before_operation_hook();
            let parent = self.open_parent(path, false)?;
            fsync(&parent.fd).map_err(std::io::Error::from)
        }

        pub(crate) fn directory_names(
            &self,
            directory: &Path,
        ) -> std::io::Result<super::DirectoryNames> {
            validate_relative(directory)?;
            self.run_before_operation_hook();
            let fd = self.open_directory(directory, false)?;
            let mut entries = Dir::new(fd).map_err(std::io::Error::from)?;
            Ok(Box::new(std::iter::from_fn(move || {
                loop {
                    let entry = match entries.next()? {
                        Ok(entry) => entry,
                        Err(error) => return Some(Err(error.into())),
                    };
                    let name = entry.file_name();
                    if name.to_bytes() == b"." || name.to_bytes() == b".." {
                        continue;
                    }
                    // Directory entry types guide discovery. Storage opens the
                    // selected directory through the rooted resolver before use.
                    match entry.file_type() {
                        FileType::Directory => {}
                        FileType::Unknown => {
                            let metadata = match entries
                                .fd()
                                .and_then(|fd| statat(fd, name, AtFlags::SYMLINK_NOFOLLOW))
                            {
                                Ok(metadata) => metadata,
                                Err(Errno::NOENT) => continue,
                                Err(error) => return Some(Err(error.into())),
                            };
                            if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory {
                                continue;
                            }
                        }
                        _ => continue,
                    }
                    return Some(Ok(std::ffi::OsString::from(std::ffi::OsStr::from_bytes(
                        name.to_bytes(),
                    ))));
                }
            })))
        }

        pub(crate) fn list_matching_regular_files(
            &self,
            directory: &Path,
            mut matches_name: impl FnMut(&str) -> bool,
        ) -> std::io::Result<Vec<String>> {
            validate_relative(directory)?;
            self.run_before_operation_hook();
            let fd = match self.open_directory(directory, false) {
                Ok(fd) => fd,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error),
            };
            let mut directory = Dir::new(fd).map_err(std::io::Error::from)?;
            let mut entries = Vec::new();
            while let Some(entry) = directory.read() {
                let entry = entry.map_err(std::io::Error::from)?;
                let name = entry.file_name();
                let Ok(candidate) = name.to_str() else {
                    continue;
                };
                if !matches_name(candidate) {
                    continue;
                }
                let metadata = match statat(directory.fd()?, name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(metadata) => metadata,
                    Err(Errno::NOENT) => continue,
                    Err(error) => return Err(error.into()),
                };
                if FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile {
                    entries.push(candidate.to_owned());
                }
            }
            Ok(entries)
        }

        pub(crate) fn remove_file(&self, path: &Path) -> std::io::Result<bool> {
            validate_relative(path)?;
            self.run_before_operation_hook();
            let parent = match self.open_parent(path, false) {
                Ok(parent) => parent,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            };
            let metadata = match statat(&parent.fd, &parent.name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => metadata,
                Err(Errno::NOENT) => return Ok(false),
                Err(error) => return Err(std::io::Error::from(error)),
            };
            if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
                return Err(unsafe_entry("refusing to remove a non-regular object"));
            }
            match unlinkat(&parent.fd, &parent.name, AtFlags::empty()) {
                Ok(()) => {
                    fsync(&parent.fd).map_err(std::io::Error::from)?;
                    Ok(true)
                }
                Err(Errno::NOENT) => Ok(false),
                Err(error) => Err(std::io::Error::from(error)),
            }
        }

        /// Atomically publish a complete file without clobbering an existing name.
        /// The source name is consumed on success, retained if the target exists.
        pub(crate) fn rename_no_replace(
            &self,
            source: &Path,
            destination: &Path,
        ) -> std::io::Result<bool> {
            validate_relative(source)?;
            validate_relative(destination)?;
            self.run_before_operation_hook();
            let source_parent = self.open_parent(source, false)?;
            let destination_parent = self.open_parent(destination, false)?;
            // Retain an inode reference across rename and verify the published name.
            let source_inode = openat2(
                &source_parent.fd,
                &source_parent.name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                self.inner.resolve,
            )
            .map_err(std::io::Error::from)?;
            let source_metadata = require_regular(&source_inode)?;
            match renameat_with(
                &source_parent.fd,
                &source_parent.name,
                &destination_parent.fd,
                &destination_parent.name,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => {}
                Err(Errno::EXIST) => return Ok(false),
                Err(error) => return Err(std::io::Error::from(error)),
            }
            let published = statat(
                &destination_parent.fd,
                &destination_parent.name,
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(std::io::Error::from)?;
            if FileType::from_raw_mode(published.st_mode) != FileType::RegularFile
                || published.st_dev != source_metadata.st_dev
                || published.st_ino != source_metadata.st_ino
            {
                // Do not remove anything at an unexpected identity.
                return Err(unsafe_entry("published object identity changed"));
            }
            fsync(&destination_parent.fd).map_err(std::io::Error::from)?;
            if source.parent() != destination.parent() {
                fsync(&source_parent.fd).map_err(std::io::Error::from)?;
            }
            Ok(true)
        }

        fn open_parent(&self, path: &Path, create: bool) -> std::io::Result<OpenedParent> {
            validate_relative(path)?;
            let name = path
                .file_name()
                .ok_or_else(|| invalid_path("path must name an object"))?
                .to_os_string();
            let parent = path.parent().unwrap_or_else(|| Path::new(""));
            let fd = self.open_directory(parent, create)?;
            Ok(OpenedParent { fd, name })
        }

        fn open_directory(&self, path: &Path, create: bool) -> std::io::Result<OwnedFd> {
            if path.as_os_str().is_empty() {
                // A dup shares the directory cursor with the pinned root. Enumeration
                // needs its own open file description so retries and concurrent lists
                // always start at the beginning of the same anchored directory.
                return openat2(
                    &self.inner.root,
                    ".",
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                    self.inner.resolve,
                )
                .map_err(std::io::Error::from);
            }
            validate_relative(path)?;
            if !create {
                return openat2(
                    &self.inner.root,
                    path,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                    self.inner.resolve,
                )
                .map_err(std::io::Error::from);
            }

            let mut current = dup(&self.inner.root).map_err(std::io::Error::from)?;
            for component in path.components() {
                let Component::Normal(component) = component else {
                    return Err(invalid_path("path contains a non-normal component"));
                };
                current = match openat2(
                    &current,
                    component,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                    self.inner.resolve,
                ) {
                    Ok(directory) => directory,
                    Err(Errno::NOENT) => {
                        match mkdirat(&current, component, Mode::from_raw_mode(0o700)) {
                            Ok(()) | Err(Errno::EXIST) => {
                                fsync(&current).map_err(std::io::Error::from)?;
                            }
                            Err(error) => return Err(std::io::Error::from(error)),
                        }
                        openat2(
                            &current,
                            component,
                            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                            Mode::empty(),
                            self.inner.resolve,
                        )
                        .map_err(std::io::Error::from)?
                    }
                    Err(error) => return Err(std::io::Error::from(error)),
                };
            }
            Ok(current)
        }

        #[cfg(test)]
        pub(crate) fn inject_before_operation_once(&self, hook: impl FnOnce() + Send + 'static) {
            let previous = self
                .inner
                .before_operation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(Box::new(hook));
            assert!(
                previous.is_none(),
                "a rooted filesystem hook is already set"
            );
        }

        fn run_before_operation_hook(&self) {
            #[cfg(test)]
            if let Some(hook) = self
                .inner
                .before_operation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                hook();
            }
        }
    }

    fn validate_relative(path: &Path) -> std::io::Result<()> {
        if path.as_os_str().is_empty()
            || path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(invalid_path(
                "path must contain only normal relative components",
            ));
        }
        Ok(())
    }

    fn require_regular(fd: &OwnedFd) -> std::io::Result<Stat> {
        let metadata = fstat(fd).map_err(std::io::Error::from)?;
        if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
            return Err(unsafe_entry("object is not a regular file"));
        }
        Ok(metadata)
    }

    fn invalid_path(message: &'static str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, message)
    }

    fn unsafe_entry(message: &'static str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, message)
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::path::Path;

    #[derive(Clone, Debug)]
    pub(crate) struct RootedFs;

    impl RootedFs {
        #[cfg(test)]
        pub(crate) fn new(_root_path: &Path) -> std::io::Result<Self> {
            Err(unsupported())
        }

        pub(crate) fn from_directory(_root: std::fs::File) -> Self {
            Self
        }

        pub(crate) fn ensure_dir(&self, _path: &Path) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn verify_root(&self, _path: &Path) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn require_directory(&self, _path: &Path) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn existing_directory_chain(
            &self,
            _path: &Path,
        ) -> std::io::Result<Vec<(u64, u64)>> {
            Err(unsupported())
        }

        pub(crate) fn require_same_mount(
            &self,
            _root: &Path,
            _children: &[super::MountChild<'_>],
        ) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn create_new(&self, _path: &Path) -> std::io::Result<tokio::fs::File> {
            Err(unsupported())
        }

        pub(crate) fn create_new_std(&self, _path: &Path) -> std::io::Result<std::fs::File> {
            Err(unsupported())
        }

        pub(crate) fn open_read_std(&self, _path: &Path) -> std::io::Result<(std::fs::File, u64)> {
            Err(unsupported())
        }

        pub(crate) fn open_lock_file(&self, _path: &Path) -> std::io::Result<std::fs::File> {
            Err(unsupported())
        }

        pub(crate) fn lock_exclusive(_file: &std::fs::File) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn sync_parent(&self, _path: &Path) -> std::io::Result<()> {
            Err(unsupported())
        }

        pub(crate) fn directory_names(
            &self,
            _directory: &Path,
        ) -> std::io::Result<super::DirectoryNames> {
            Err(unsupported())
        }

        pub(crate) fn list_matching_regular_files(
            &self,
            _directory: &Path,
            _matches_name: impl FnMut(&str) -> bool,
        ) -> std::io::Result<Vec<String>> {
            Err(unsupported())
        }

        pub(crate) fn remove_file(&self, _path: &Path) -> std::io::Result<bool> {
            Err(unsupported())
        }

        pub(crate) fn rename_no_replace(
            &self,
            _source: &Path,
            _destination: &Path,
        ) -> std::io::Result<bool> {
            Err(unsupported())
        }
    }

    fn unsupported() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "secure media storage requires Linux openat2",
        )
    }
}

pub(crate) use platform::RootedFs;
