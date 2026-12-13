//! Linux exFAT synthesizes owner and modes at mount time. Only the declared
//! external media layout can use this rule, never private database or state.
use crate::contracts::{ContextData, normalized};
use anyhow::{Context, ensure};
use rustix::fs::{Mode, OFlags, fstatfs, open};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const EXFAT: i64 = 0x2011_bab0;

fn account_file(path: &str) -> anyhow::Result<String> {
    const MAX: u64 = 4 * 1024 * 1024;
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.uid() == 0 && info.mode() & 0o022 == 0,
        "local account records must be managed by root"
    );
    let mut text = String::new();
    file.take(MAX + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= MAX,
        "local account records exceed limit"
    );
    Ok(text)
}

/// Compare IDs as seen inside the running container, not the host's shifted
/// mount options. A lookup by group name alone would miss numeric aliases.
fn private_group(passwd: &str, groups: &str, uid: u32, gid: u32) -> anyhow::Result<()> {
    ensure!(
        uid != 0 && gid != 0,
        "a non-root service account is required"
    );
    let records = |line: &&str| !line.is_empty() && !line.starts_with('#');
    let mut service = None;
    for line in passwd.lines().filter(records) {
        let mut fields = line.split(':');
        let name = fields.next().context("missing local user")?;
        let user = fields.nth(1).context("missing local UID")?.parse::<u32>()?;
        let primary = fields
            .next()
            .context("missing primary GID")?
            .parse::<u32>()?;
        if user == uid || primary == gid {
            ensure!(
                user == uid && primary == gid && !name.is_empty() && service.is_none(),
                "exFAT requires a unique service UID and private primary GID"
            );
            service = Some(name);
        }
    }
    let name = service.context("exFAT needs a dedicated local service account")?;
    ensure!(
        passwd
            .lines()
            .filter(|line| line.split(':').next() == Some(name))
            .count()
            == 1,
        "ambiguous local service account"
    );
    let mut found = false;
    for line in groups.lines().filter(records) {
        let mut fields = line.split(':');
        if fields.nth(2).context("missing local GID")?.parse::<u32>()? == gid {
            let members = fields.next().context("missing group member list")?;
            ensure!(
                !found && fields.next().is_none() && (members.is_empty() || members == name),
                "exFAT service GID has an alias or other members"
            );
            found = true;
        }
    }
    ensure!(found, "exFAT needs a dedicated local service group");
    Ok(())
}

pub(crate) struct Media {
    root: PathBuf,
    lock: PathBuf,
    directories: Vec<PathBuf>,
    uid: u32,
    gid: u32,
    device: Option<u64>,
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
        normalized(&root)?;
        let directory = File::from(open(
            &root,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let device = if fstatfs(&directory)?.f_type == EXFAT {
            let parent = root.parent().context("media parent missing")?;
            let device = directory.metadata()?.dev();
            ensure!(
                !root.starts_with(&context.data_dir)
                    && fs::symlink_metadata(parent)?.dev() == device,
                "pre-create storage_dir as a dedicated external exFAT subdirectory, not a mount root"
            );
            private_group(
                &account_file("/etc/passwd")?,
                &account_file("/etc/group")?,
                uid,
                gid,
            )?;
            Some(device)
        } else {
            None
        };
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
        let media = Self {
            root,
            lock,
            directories,
            uid,
            gid,
            device,
        };
        if device.is_some() {
            for path in &media.directories {
                ensure!(
                    Self::fixed(Some(&media), path, &fs::symlink_metadata(path)?)?,
                    "exFAT media directories must share the verified storage device"
                );
            }
        }
        Ok(Some(media))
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
        if fstatfs(&file)?.f_type != EXFAT {
            ensure!(media.device.is_none(), "exFAT media device changed");
            return Ok(false);
        }
        ensure!(
            media.device == Some(opened.dev()),
            "unverified exFAT media device"
        );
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
    fn container_visible_service_ids_must_be_private() {
        let users = "root:x:0:0::/:/bin/sh\nana:x:1000:1000::/:/bin/false\n";
        let groups = "root:x:0:\nana:x:1000:\n";
        let valid = |u: &str, g: &str| private_group(u, g, 1000, 1000).is_ok();
        assert!(valid(users, groups));
        assert!(valid(users, "ana:x:1000:ana"));
        assert!(!valid(users, "ana:x:1000:ana,other"));
        assert!(!valid(users, "ana:x:1000:\nalias:x:1000:"));
        assert!(!valid(users, "ana:x:101000:"));
        for extra in ["other:x:42:1000", "alias:x:1000:42", "ana:x:42:42"] {
            assert!(!valid(&format!("{users}{extra}"), groups));
        }
        assert!(private_group(users, groups, 0, 0).is_err());
    }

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
            device: None,
        };
        assert!(!Media::fixed(Some(&media), &lock, &held).unwrap());
        assert!(!Media::fixed(Some(&media), &uploads, &fs::metadata(&uploads).unwrap()).unwrap());
        fs::rename(&lock, tmp.path().join("replaced")).unwrap();
        File::create_new(&lock).unwrap();
        assert!(Media::fixed(Some(&media), &lock, &held).is_err());
    }
}
