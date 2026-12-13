use std::path::{Path, PathBuf};

use ana_protocol::UploadPartSpec;
use anyhow::Context as _;
use axum::{body::Body, http::StatusCode};
use futures_util::TryStreamExt as _;
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
};
use uuid::Uuid;

use crate::{error::AppError, rooted_fs::RootedFs};

mod placement;

#[derive(Debug, Clone)]
pub struct LocalStorage {
    files: RootedFs,
    #[cfg(all(test, target_os = "linux"))]
    root_path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectState {
    Missing,
    Matches,
    Mismatch,
}

#[derive(Debug, Clone)]
pub(crate) struct CommitKeys {
    pub staged: String,
    pub final_blob: String,
}

pub(crate) struct UploadCommitGuard {
    _file: std::fs::File,
}

impl LocalStorage {
    pub fn open_existing(root: PathBuf) -> anyhow::Result<Self> {
        let files = RootedFs::new(&root)
            .map_err(|error| anyhow::anyhow!("open media storage {}: {error}", root.display()))?;
        for directory in ["uploads", "blobs"] {
            files
                .require_directory(Path::new(directory))
                .map_err(|error| {
                    anyhow::anyhow!(
                        "open media directory {}: {error}",
                        root.join(directory).display()
                    )
                })?;
        }
        Ok(Self {
            files,
            #[cfg(all(test, target_os = "linux"))]
            root_path: root,
        })
    }

    #[cfg(test)]
    pub async fn new(root: PathBuf) -> Result<Self, AppError> {
        fs::create_dir_all(&root).await?;
        let files = RootedFs::new(&root)?;
        files.ensure_dir(Path::new("uploads"))?;
        files.ensure_dir(Path::new("blobs"))?;
        Ok(Self {
            files,
            #[cfg(all(test, target_os = "linux"))]
            root_path: root,
        })
    }

    fn upload_dir(&self, upload_id: Uuid) -> PathBuf {
        PathBuf::from("uploads").join(upload_id.to_string())
    }

    fn part_path(&self, upload_id: Uuid, index: u32) -> PathBuf {
        self.upload_dir(upload_id).join(format!("{index:08}.part"))
    }

    pub(crate) async fn lock_upload_commit(
        &self,
        upload_id: Uuid,
    ) -> Result<UploadCommitGuard, AppError> {
        let directory = self.upload_dir(upload_id);
        let file = self.files.open_lock_file(&directory.join("commit.lock"))?;
        let file = tokio::task::spawn_blocking(move || {
            RootedFs::lock_exclusive(&file)?;
            Ok::<_, std::io::Error>(file)
        })
        .await
        .map_err(|error| {
            tracing::error!(?error, "upload commit lock task failed");
            AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage lock failed")
        })??;
        Ok(UploadCommitGuard { _file: file })
    }

    pub(crate) fn commit_keys(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        content_blake3: &str,
    ) -> Result<CommitKeys, AppError> {
        if content_blake3.len() != 64
            || !content_blake3.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(AppError::bad_request("invalid content hash"));
        }
        let account = StorageKey::parse(configured_path)?;
        let staged = account
            .as_path()
            .join("staging")
            .join(format!("commit-{upload_id}-{}.stage", Uuid::new_v4()));
        let final_blob = account
            .as_path()
            .join("objects")
            .join(&content_blake3[..2])
            .join(content_blake3.to_ascii_lowercase());
        Ok(CommitKeys {
            staged: path_to_key(&staged)?,
            final_blob: path_to_key(&final_blob)?,
        })
    }

    #[cfg(test)]
    pub async fn put_part(
        &self,
        upload_id: Uuid,
        spec: &UploadPartSpec,
        body: Body,
        max_part_bytes: usize,
    ) -> Result<(), AppError> {
        let temporary = self
            .stage_part(upload_id, spec, body, max_part_bytes)
            .await?;
        self.publish_part(upload_id, spec, temporary).await
    }

    pub(crate) async fn stage_part(
        &self,
        upload_id: Uuid,
        spec: &UploadPartSpec,
        body: Body,
        max_part_bytes: usize,
    ) -> Result<TemporaryPart, AppError> {
        let directory = self.upload_dir(upload_id);
        let temporary_path = directory.join(format!(
            ".{index:08}.{request_id}.tmp",
            index = spec.index,
            request_id = Uuid::new_v4()
        ));
        let (mut temporary, mut file) = TemporaryPart::create(self.files.clone(), temporary_path)
            .map_err(AppError::from_upload_write)?;
        let max_part_bytes = u64::try_from(max_part_bytes).unwrap_or(u64::MAX);
        let mut body = body.into_data_stream();
        let write_result = async {
            let mut remaining_budget = max_part_bytes;
            let mut proof = ContentProof::new(spec.size);
            while let Some(chunk) = body.try_next().await.map_err(|error| {
                tracing::warn!(?error, "failed to read upload part body");
                AppError::bad_request("failed to read part body")
            })? {
                remaining_budget = remaining_budget
                    .checked_sub(chunk.len() as u64)
                    .ok_or_else(|| {
                        AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "part exceeds server limit")
                    })?;
                if !proof.update(&chunk) {
                    return Err(AppError::bad_request("part size does not match manifest"));
                }
                write_upload_chunk(&mut file, &chunk).await?;
            }
            if proof.remaining != 0 {
                return Err(AppError::bad_request("part size does not match manifest"));
            }
            if !proof.matches(&spec.blake3) {
                return Err(AppError::bad_request("part hash does not match manifest"));
            }
            file.sync_all().await.map_err(AppError::from_upload_write)?;
            Ok::<(), AppError>(())
        }
        .await;
        drop(file);

        if let Err(error) = write_result {
            temporary.remove_best_effort();
            return Err(error);
        }
        Ok(temporary)
    }

    pub(crate) async fn publish_part(
        &self,
        upload_id: Uuid,
        spec: &UploadPartSpec,
        mut temporary: TemporaryPart,
    ) -> Result<(), AppError> {
        let final_path = self.part_path(upload_id, spec.index);
        if self
            .files
            .rename_no_replace(temporary.path(), &final_path)?
        {
            temporary.remove_on_drop = false;
            return Ok(());
        }
        let existing = self
            .inspect_file(&final_path, spec.size, &spec.blake3)
            .await;
        temporary.remove()?;
        match existing? {
            ObjectState::Matches => Ok(self.files.sync_parent(&final_path)?),
            ObjectState::Missing | ObjectState::Mismatch => Err(AppError::conflict(
                "stored part conflicts with upload manifest",
            )),
        }
    }

    #[cfg(test)]
    pub async fn finalize(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        parts: &[UploadPartSpec],
        _filename: &str,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<(String, u64), AppError> {
        let _guard = self.lock_upload_commit(upload_id).await?;
        let keys = self.commit_keys(configured_path, upload_id, expected_blake3)?;
        self.assemble_commit(
            configured_path,
            upload_id,
            parts,
            &keys.staged,
            expected_size,
            expected_blake3,
        )
        .await?;
        self.publish_commit(
            configured_path,
            upload_id,
            &keys.staged,
            &keys.final_blob,
            expected_size,
            expected_blake3,
        )
        .await?;
        self.remove_commit_stage(configured_path, upload_id, &keys.staged)?;
        Ok((keys.final_blob, expected_size))
    }

    pub(crate) async fn inspect_object(
        &self,
        configured_path: &str,
        storage_path: &str,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<ObjectState, AppError> {
        let key = scoped_blob_key(configured_path, storage_path)?;
        self.inspect_file(key.as_path(), expected_size, expected_blake3)
            .await
    }

    pub(crate) async fn inspect_durable_object(
        &self,
        configured_path: &str,
        storage_path: &str,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<ObjectState, AppError> {
        let key = scoped_blob_key(configured_path, storage_path)?;
        self.inspect_file_with_sync(key.as_path(), expected_size, expected_blake3, true)
            .await
    }

    async fn inspect_file(
        &self,
        path: &Path,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<ObjectState, AppError> {
        self.inspect_file_with_sync(path, expected_size, expected_blake3, false)
            .await
    }

    async fn inspect_file_with_sync(
        &self,
        path: &Path,
        expected_size: u64,
        expected_blake3: &str,
        durable: bool,
    ) -> Result<ObjectState, AppError> {
        let (file, size) = match self.files.open_read_std(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ObjectState::Missing);
            }
            Err(error) => return Err(error.into()),
        };
        if size != expected_size {
            return Ok(ObjectState::Mismatch);
        }
        let mut file = fs::File::from_std(file);
        let mut proof = ContentProof::new(expected_size);
        let mut buffer = vec![0_u8; 1024 * 1024];
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            if !proof.update(&buffer[..read]) {
                return Ok(ObjectState::Mismatch);
            }
        }
        if proof.matches(expected_blake3) {
            if durable {
                // Use the same descriptor whose full content we just verified.
                file.sync_all().await.map_err(AppError::from_upload_write)?;
                self.files
                    .sync_parent(path)
                    .map_err(AppError::from_upload_write)?;
            }
            Ok(ObjectState::Matches)
        } else {
            Ok(ObjectState::Mismatch)
        }
    }

    pub(crate) async fn assemble_commit(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        parts: &[UploadPartSpec],
        staged_key: &str,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<(), AppError> {
        let staged = commit_stage_key(configured_path, upload_id, staged_key)?;
        match self
            .inspect_file_with_sync(staged.as_path(), expected_size, expected_blake3, true)
            .await?
        {
            ObjectState::Matches => return Ok(()),
            ObjectState::Mismatch => {
                self.files.remove_file(staged.as_path())?;
            }
            ObjectState::Missing => {}
        }
        // This scratch name belongs only to this persisted stage key and the
        // caller holds the upload commit lock. A crash may leave it incomplete.
        let assembling = staged.as_path().with_extension("assembling");
        self.files
            .remove_file(&assembling)
            .map_err(AppError::from_upload_write)?;
        let (mut temporary, mut output) = TemporaryPart::create(self.files.clone(), assembling)
            .map_err(AppError::from_upload_write)?;
        let result = async {
            let mut content = ContentProof::new(expected_size);
            let invalid_content =
                || AppError::conflict("assembled content does not match upload manifest");
            let mut buffer = vec![0_u8; 1024 * 1024];
            for part in parts {
                let part_path = self.part_path(upload_id, part.index);
                let (input, size) = match self.files.open_read_std(&part_path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Err(AppError::conflict(format!(
                            "part {} is missing from storage",
                            part.index
                        )));
                    }
                    Err(error) => return Err(error.into()),
                };
                let invalid_part = || {
                    AppError::conflict(format!(
                        "part {} no longer matches its manifest",
                        part.index
                    ))
                };
                if size != part.size {
                    return Err(invalid_part());
                }
                let mut input = fs::File::from_std(input);
                let mut proof = ContentProof::new(part.size);
                loop {
                    let read = input.read(&mut buffer).await?;
                    if read == 0 {
                        break;
                    }
                    let bytes = &buffer[..read];
                    if !proof.update(bytes) {
                        return Err(invalid_part());
                    }
                    if !content.update(bytes) {
                        return Err(invalid_content());
                    }
                    write_upload_chunk(&mut output, bytes).await?;
                }
                if !proof.matches(&part.blake3) {
                    return Err(invalid_part());
                }
            }
            if !content.matches(expected_blake3) {
                return Err(invalid_content());
            }
            output
                .sync_all()
                .await
                .map_err(AppError::from_upload_write)?;
            Ok::<(), AppError>(())
        }
        .await;
        drop(output);
        match result {
            Ok(()) => {
                if self
                    .files
                    .rename_no_replace(temporary.path(), staged.as_path())
                    .map_err(AppError::from_upload_write)?
                {
                    temporary.remove_on_drop = false;
                    Ok(())
                } else if self
                    .inspect_file_with_sync(staged.as_path(), expected_size, expected_blake3, true)
                    .await?
                    == ObjectState::Matches
                {
                    temporary.remove()
                } else {
                    Err(AppError::conflict(
                        "staged blob conflicts with upload manifest",
                    ))
                }
            }
            Err(error) => {
                temporary.remove_best_effort();
                Err(error)
            }
        }
    }

    pub(crate) fn commit_stage_exists(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        staged_key: &str,
    ) -> Result<bool, AppError> {
        let staged = commit_stage_key(configured_path, upload_id, staged_key)?;
        match self.files.open_read_std(staged.as_path()) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) async fn publish_commit(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        staged_key: &str,
        final_key: &str,
        expected_size: u64,
        expected_blake3: &str,
    ) -> Result<(), AppError> {
        let staged = commit_stage_key(configured_path, upload_id, staged_key)?;
        let final_blob = scoped_blob_key(configured_path, final_key)?;
        match self
            .inspect_file_with_sync(staged.as_path(), expected_size, expected_blake3, true)
            .await?
        {
            ObjectState::Matches => {}
            ObjectState::Missing => return Err(AppError::conflict("staged blob is missing")),
            ObjectState::Mismatch => return Err(AppError::conflict("staged blob is corrupt")),
        }
        let parent = final_blob
            .as_path()
            .parent()
            .ok_or_else(invalid_storage_key)?;
        self.files.ensure_dir(parent)?;
        let renamed = self
            .files
            .rename_no_replace(staged.as_path(), final_blob.as_path())?;
        if self
            .inspect_file_with_sync(
                final_blob.as_path(),
                expected_size,
                expected_blake3,
                !renamed,
            )
            .await?
            != ObjectState::Matches
        {
            return Err(AppError::conflict(
                "final blob conflicts with upload manifest",
            ));
        }
        Ok(())
    }

    pub(crate) fn remove_commit_stage(
        &self,
        configured_path: &str,
        upload_id: Uuid,
        staged_key: &str,
    ) -> Result<bool, AppError> {
        let staged = commit_stage_key(configured_path, upload_id, staged_key)?;
        let removed = self.files.remove_file(staged.as_path())?;
        let scratch_removed = self
            .files
            .remove_file(&staged.as_path().with_extension("assembling"))?;
        Ok(removed || scratch_removed)
    }

    pub(crate) fn upload_directories(
        &self,
    ) -> Result<Box<dyn Iterator<Item = Result<Uuid, AppError>> + Send>, AppError> {
        let entries = self.files.directory_names(Path::new("uploads"))?;
        Ok(Box::new(entries.filter_map(|entry| match entry {
            Err(error) => Some(Err(error.into())),
            Ok(name) => {
                let name = name.to_str()?;
                let id = Uuid::parse_str(name).ok()?;
                (id.to_string() == name).then_some(Ok(id))
            }
        })))
    }

    fn upload_part_paths(
        &self,
        upload_id: Uuid,
    ) -> Result<impl Iterator<Item = PathBuf>, AppError> {
        let directory = self.upload_dir(upload_id);
        Ok(self
            .files
            .list_matching_regular_files(&directory, is_upload_part_name)?
            .into_iter()
            .map(move |name| directory.join(name)))
    }

    pub(crate) fn has_upload_parts(&self, upload_id: Uuid) -> Result<bool, AppError> {
        Ok(self.upload_part_paths(upload_id)?.next().is_some())
    }

    // Call under the upload commit lock after a terminal transition or upload removal.
    // Leave its lock inode and in-flight temporary files alone.
    pub(crate) fn remove_upload_parts(&self, upload_id: Uuid) -> Result<u64, AppError> {
        let mut removed = 0;
        for path in self.upload_part_paths(upload_id)? {
            if self.files.remove_file(&path)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Run before accepting requests, under the exclusive storage runtime lock.
    /// Request bodies stream before taking the per-upload commit lock.
    pub(crate) fn remove_abandoned_upload_temporaries(&self) -> Result<u64, AppError> {
        let mut removed = 0;
        for upload_id in self.upload_directories()? {
            let directory = self.upload_dir(upload_id?);
            for name in self
                .files
                .list_matching_regular_files(&directory, is_upload_temporary_name)?
            {
                if self.files.remove_file(&directory.join(name))? {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    pub(crate) fn commit_stages(
        &self,
        configured_path: &str,
    ) -> Result<Vec<(Uuid, String)>, AppError> {
        let account = StorageKey::parse(configured_path)?;
        let directory = account.as_path().join("staging");
        let mut stages = Vec::new();
        for name in self
            .files
            .list_matching_regular_files(&directory, is_commit_stage_artifact)?
        {
            let upload_id = Uuid::parse_str(&name[7..43]).map_err(|_| invalid_storage_key())?;
            let staged = directory.join(name).with_extension("stage");
            stages.push((upload_id, path_to_key(&staged)?));
        }
        stages.sort_unstable();
        stages.dedup();
        Ok(stages)
    }

    pub(crate) fn open_blob(
        &self,
        configured_account_path: &str,
        storage_path: &str,
    ) -> Result<(std::fs::File, u64), AppError> {
        let key = scoped_blob_key(configured_account_path, storage_path)?;
        Ok(self.files.open_read_std(key.as_path())?)
    }

    pub async fn remove_blob(
        &self,
        configured_account_path: &str,
        storage_path: &str,
    ) -> Result<(), AppError> {
        let key = scoped_blob_key(configured_account_path, storage_path)?;
        self.files.remove_file(key.as_path())?;
        Ok(())
    }

    /// Validate the media filesystem before accepting requests, independently
    /// for upload parts and the default object tree.
    pub(crate) async fn verify_publication(&self, storage_root: &Path) -> anyhow::Result<()> {
        for directory in ["uploads", "blobs"] {
            self.probe_publication(Path::new(directory), Path::new(directory))
                .await
                .map_err(|error| {
                    anyhow::anyhow!(
                        "media storage {} cannot safely publish files: {error:#}",
                        storage_root.join(directory).display()
                    )
                })?;
        }
        Ok(())
    }

    async fn probe_publication(&self, from: &Path, to: &Path) -> anyhow::Result<()> {
        let nonce = Uuid::new_v4();
        let source = from.join(format!(".ana-server-publication-{nonce}.tmp"));
        let destination = to.join(format!(".ana-server-publication-{nonce}.check"));
        let (mut temporary, mut file) =
            TemporaryPart::create(self.files.clone(), source).context("create temporary file")?;
        let (mut existing, mut checked_file) =
            TemporaryPart::create(self.files.clone(), destination)
                .context("create no-clobber sentinel")?;
        file.write_all(b"ana-publication-source")
            .await
            .context("write temporary file")?;
        checked_file
            .write_all(b"ana-publication-sentinel")
            .await
            .context("write sentinel")?;
        file.sync_all().await.context("sync temporary file")?;
        checked_file.sync_all().await.context("sync sentinel")?;
        drop(file);
        drop(checked_file);
        anyhow::ensure!(
            !self
                .files
                .rename_no_replace(temporary.path(), existing.path())
                .context("try renameat2(RENAME_NOREPLACE) against existing file")?,
            "no-replace rename accepted an existing destination"
        );
        self.files
            .remove_file(existing.path())
            .context("remove sentinel and sync directory")?;
        existing.remove_on_drop = false;
        anyhow::ensure!(
            self.files
                .rename_no_replace(temporary.path(), existing.path())
                .context("renameat2(RENAME_NOREPLACE) and sync directory")?,
            "temporary publication destination was unexpectedly recreated"
        );
        temporary.remove_on_drop = false;
        existing.remove_on_drop = true;
        self.files
            .remove_file(existing.path())
            .context("remove published probe and sync directory")?;
        existing.remove_on_drop = false;
        Ok(())
    }

    /// Exercise the same local create/write/fsync/remove path required by uploads.
    pub async fn probe_readiness(&self) -> Result<(), AppError> {
        let probe = PathBuf::from(format!(".ana-server-readiness-{}", Uuid::new_v4()));
        self.probe_write(probe, b"ana-server-readiness-v1").await
    }

    async fn probe_write(&self, probe: PathBuf, contents: &[u8]) -> Result<(), AppError> {
        let (mut temporary, mut file) = TemporaryPart::create(self.files.clone(), probe)?;
        let operation = async {
            file.write_all(contents).await?;
            file.sync_all().await?;
            Ok::<(), AppError>(())
        }
        .await;
        drop(file);
        let cleanup = temporary.remove();
        operation?;
        cleanup
    }

    #[cfg(all(test, target_os = "linux"))]
    fn test_path(&self, relative: &Path) -> PathBuf {
        self.root_path.join(relative)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn inject_before_rooted_operation_once(&self, hook: impl FnOnce() + Send + 'static) {
        self.files.inject_before_operation_once(hook);
    }
}

fn is_upload_part_name(name: &str) -> bool {
    name.strip_suffix(".part")
        .is_some_and(|index| index.len() == 8 && index.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_upload_temporary_name(name: &str) -> bool {
    let Some((index, id)) = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"))
        .and_then(|name| name.split_once('.'))
    else {
        return false;
    };
    index.len() == 8
        && index.bytes().all(|byte| byte.is_ascii_digit())
        && Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

struct ContentProof {
    remaining: u64,
    digest: blake3::Hasher,
}

impl ContentProof {
    fn new(size: u64) -> Self {
        Self {
            remaining: size,
            digest: blake3::Hasher::new(),
        }
    }

    fn update(&mut self, chunk: &[u8]) -> bool {
        let Some(remaining) = self.remaining.checked_sub(chunk.len() as u64) else {
            return false;
        };
        self.remaining = remaining;
        self.digest.update(chunk);
        true
    }

    fn matches(&self, expected_blake3: &str) -> bool {
        self.remaining == 0 && self.digest.finalize().to_hex().as_str() == expected_blake3
    }
}

async fn write_upload_chunk(
    writer: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> Result<(), AppError> {
    writer
        .write_all(bytes)
        .await
        .map_err(AppError::from_upload_write)
}

pub(crate) struct TemporaryPart {
    files: RootedFs,
    path: PathBuf,
    remove_on_drop: bool,
}

impl TemporaryPart {
    fn create(files: RootedFs, path: PathBuf) -> std::io::Result<(Self, fs::File)> {
        let file = files.create_new(&path)?;
        Ok((
            Self {
                files,
                path,
                remove_on_drop: true,
            },
            file,
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn remove(&mut self) -> Result<(), AppError> {
        self.files.remove_file(&self.path)?;
        self.remove_on_drop = false;
        Ok(())
    }

    fn remove_best_effort(&mut self) {
        if let Err(error) = self.remove() {
            tracing::warn!(?error, "failed to durably clean temporary upload part");
        }
    }
}

impl Drop for TemporaryPart {
    fn drop(&mut self) {
        if self.remove_on_drop
            && let Err(error) = self.files.remove_file(&self.path)
        {
            tracing::warn!(
                ?error,
                path = %self.path.display(),
                "failed to clean temporary upload part"
            );
        }
    }
}

#[derive(Debug, Clone)]
struct StorageKey(String);

impl StorageKey {
    fn parse(raw: &str) -> Result<Self, AppError> {
        if raw.is_empty()
            || raw.len() > 4096
            || raw.trim() != raw
            || raw.starts_with('/')
            || raw.contains(['\\', ':', '\0'])
            || raw.chars().any(char::is_control)
        {
            return Err(invalid_storage_key());
        }
        for component in raw.split('/') {
            if component.is_empty()
                || component == "."
                || component == ".."
                || component.starts_with('.')
                || component.trim() != component
            {
                return Err(invalid_storage_key());
            }
        }
        let path = Path::new(raw);
        if path.is_absolute() {
            return Err(invalid_storage_key());
        }
        Ok(Self(raw.to_owned()))
    }

    fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    fn join(&self, component: &str) -> PathBuf {
        self.as_path().join(component)
    }

    fn first_component(&self) -> Option<&str> {
        self.0.split('/').next()
    }

    fn is_strict_descendant_of(&self, parent: &Self) -> bool {
        self.as_path()
            .strip_prefix(parent.as_path())
            .is_ok_and(|relative| !relative.as_os_str().is_empty())
    }
}

fn scoped_blob_key(account_path: &str, storage_path: &str) -> Result<StorageKey, AppError> {
    let account = StorageKey::parse(account_path)?;
    let storage = StorageKey::parse(storage_path)?;
    if !storage.is_strict_descendant_of(&account) {
        return Err(AppError::bad_request(
            "blob key is outside the account storage directory",
        ));
    }
    Ok(storage)
}

fn commit_stage_key(
    account_path: &str,
    upload_id: Uuid,
    staged_key: &str,
) -> Result<StorageKey, AppError> {
    let account = StorageKey::parse(account_path)?;
    let staged = StorageKey::parse(staged_key)?;
    let expected_parent = account.as_path().join("staging");
    let name = staged
        .as_path()
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(invalid_storage_key)?;
    if staged.as_path().parent() != Some(expected_parent.as_path())
        || !name.starts_with(&format!("commit-{upload_id}-"))
        || !is_commit_stage_name(name)
    {
        return Err(AppError::bad_request(
            "staged blob key is outside its upload account",
        ));
    }
    Ok(staged)
}

fn is_commit_stage_artifact(name: &str) -> bool {
    is_commit_stage_name(name)
        || name
            .strip_suffix(".assembling")
            .is_some_and(|stem| is_commit_stage_name(&format!("{stem}.stage")))
}

fn is_commit_stage_name(name: &str) -> bool {
    let Some(value) = name
        .strip_prefix("commit-")
        .and_then(|value| value.strip_suffix(".stage"))
    else {
        return false;
    };
    // UUID strings themselves contain dashes, so validate the two fixed-width UUID fields.
    value.is_ascii()
        && value.len() == 73
        && value.as_bytes().get(36) == Some(&b'-')
        && Uuid::parse_str(&value[..36]).is_ok()
        && Uuid::parse_str(&value[37..]).is_ok()
}

fn path_to_key(path: &Path) -> Result<String, AppError> {
    let value = path.to_str().ok_or_else(invalid_storage_key)?.to_owned();
    StorageKey::parse(&value)?;
    Ok(value)
}

fn invalid_storage_key() -> AppError {
    AppError::bad_request("storage key must use normal relative components under DATA_DIR")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, time::Duration};
    use tokio::{io::AsyncReadExt, task::JoinSet};
    use tokio_util::io::ReaderStream;

    #[tokio::test]
    async fn publication_probe_preserves_files_and_leaves_no_temporary_entries() {
        let root = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(root.path().to_path_buf()).await.unwrap();
        std::fs::write(root.path().join("uploads/keep"), b"existing").unwrap();
        storage.verify_publication(root.path()).await.unwrap();
        assert_eq!(
            std::fs::read(root.path().join("uploads/keep")).unwrap(),
            b"existing"
        );
        assert_eq!(
            std::fs::read_dir(root.path().join("uploads"))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_dir(root.path().join("blobs"))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn interrupted_upload_chunk_retries_only_when_storage_is_full() {
        use axum::{body::to_bytes, response::IntoResponse};
        use std::{
            io,
            pin::Pin,
            task::{Context, Poll},
        };

        struct PartWriter {
            failure: Option<io::ErrorKind>,
            written: Vec<u8>,
        }

        impl AsyncWrite for PartWriter {
            fn poll_write(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
                bytes: &[u8],
            ) -> Poll<io::Result<usize>> {
                if let Some(kind) = self.failure.take() {
                    return Poll::Ready(Err(kind.into()));
                }
                self.written.extend_from_slice(bytes);
                Poll::Ready(Ok(bytes.len()))
            }

            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        assert_eq!(
            io::Error::from(rustix::io::Errno::NOSPC).kind(),
            io::ErrorKind::StorageFull
        );
        let chunk = b"ordinary photo part";
        for (kind, retryable) in [
            (io::ErrorKind::StorageFull, true),
            (io::ErrorKind::PermissionDenied, false),
        ] {
            let mut writer = PartWriter {
                failure: Some(kind),
                written: Vec::new(),
            };
            let response = write_upload_chunk(&mut writer, chunk)
                .await
                .unwrap_err()
                .into_response();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let json: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 1024).await.unwrap())
                    .unwrap();
            assert_eq!(json["code"], "internal_error");
            assert_eq!(json["message"], "storage error");
            assert_eq!(json["retryable"], retryable, "{kind:?}");
            assert!(writer.written.is_empty());
            if retryable {
                write_upload_chunk(&mut writer, chunk).await.unwrap();
                assert_eq!(writer.written.as_slice(), chunk);
            }
        }

        // The generic I/O classification used by final publication is unchanged.
        let response = AppError::from(io::Error::from(io::ErrorKind::StorageFull)).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "internal_error");
        assert_eq!(json["retryable"], false);
    }

    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("ana-server-parts-{}", Uuid::new_v4()));
            Self { path }
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn part_spec(index: u32, content: &[u8]) -> UploadPartSpec {
        UploadPartSpec {
            index,
            size: content.len() as u64,
            blake3: blake3::hash(content).to_hex().to_string(),
        }
    }

    fn chunked_body(byte: u8, size: usize, frame_size: usize) -> Body {
        let reader = tokio::io::repeat(byte).take(size as u64);
        Body::from_stream(ReaderStream::with_capacity(reader, frame_size))
    }

    async fn entry_names(directory: &Path) -> Vec<String> {
        let mut entries = match fs::read_dir(directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => panic!("read test upload directory: {error}"),
        };
        let mut names = Vec::new();
        while let Some(entry) = entries.next_entry().await.expect("read test entry") {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        names
    }

    async fn assert_no_temporary_parts(storage: &LocalStorage, upload_id: Uuid) {
        let names = entry_names(&storage.test_path(&storage.upload_dir(upload_id))).await;
        assert!(
            names.iter().all(|name| !name.ends_with(".tmp")),
            "temporary parts were not cleaned: {names:?}"
        );
    }

    #[test]
    fn cleanup_lists_only_regular_candidates_from_the_opened_directory() {
        let root = TestRoot::new();
        let outside = TestRoot::new();
        let uploads = root.path.join("uploads");
        let moved = root.path.join("moved-uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::create_dir(&outside.path).unwrap();
        std::fs::write(uploads.join("00000000.part"), b"kept").unwrap();
        std::fs::write(uploads.join("00000001.part"), b"disappears").unwrap();
        std::fs::write(outside.path.join("00000002.part"), b"outside").unwrap();
        symlink(
            outside.path.join("00000002.part"),
            uploads.join("00000002.part"),
        )
        .unwrap();
        std::fs::create_dir(uploads.join("00000003.part")).unwrap();
        std::fs::write(uploads.join("commit.lock"), b"ignore").unwrap();

        let files = RootedFs::new(&root.path).unwrap();
        let mut swapped = false;
        let names = files
            .list_matching_regular_files(Path::new("uploads"), |name| {
                if !is_upload_part_name(name) {
                    return false;
                }
                if !swapped {
                    std::fs::rename(&uploads, &moved).unwrap();
                    symlink(&outside.path, &uploads).unwrap();
                    swapped = true;
                }
                if name == "00000001.part" {
                    std::fs::remove_file(moved.join(name)).unwrap();
                }
                true
            })
            .unwrap();
        assert_eq!(names, ["00000000.part"]);
    }

    #[tokio::test]
    async fn streams_large_multiframe_part_and_cleans_rejected_temporary_files() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");

        let upload_id = Uuid::new_v4();
        let size = 256 * 1024 + 17;
        let content = vec![0x5a; size];
        let spec = part_spec(0, &content);
        storage
            .put_part(upload_id, &spec, chunked_body(0x5a, size, 4096), size)
            .await
            .expect("store multi-frame part");
        assert_eq!(
            fs::read(storage.test_path(&storage.part_path(upload_id, spec.index)))
                .await
                .expect("read stored multi-frame part"),
            content
        );
        assert_no_temporary_parts(&storage, upload_id).await;

        let rejected_upload_id = Uuid::new_v4();
        let rejected = storage
            .put_part(
                rejected_upload_id,
                &spec,
                chunked_body(0x5b, size, 4096),
                size,
            )
            .await
            .expect_err("reject part with mismatched hash");
        assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
        assert!(
            !fs::try_exists(storage.test_path(&storage.part_path(rejected_upload_id, spec.index)))
                .await
                .expect("check rejected final part")
        );
        assert_no_temporary_parts(&storage, rejected_upload_id).await;

        let limited_upload_id = Uuid::new_v4();
        let limited = storage
            .put_part(
                limited_upload_id,
                &spec,
                chunked_body(0x5a, size, 4096),
                size / 2,
            )
            .await
            .expect_err("reject part above server limit");
        assert_eq!(limited.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            !fs::try_exists(storage.test_path(&storage.part_path(limited_upload_id, spec.index)))
                .await
                .expect("check limited final part")
        );
        assert_no_temporary_parts(&storage, limited_upload_id).await;
    }

    #[tokio::test]
    async fn concurrent_identical_parts_are_idempotent() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        let upload_id = Uuid::new_v4();
        let content = vec![0x31; 128 * 1024];
        let spec = part_spec(7, &content);
        let mut uploads = JoinSet::new();
        for _ in 0..16 {
            let storage = storage.clone();
            let spec = spec.clone();
            let content = content.clone();
            uploads.spawn(async move {
                storage
                    .put_part(upload_id, &spec, Body::from(content), 128 * 1024)
                    .await
            });
        }
        while let Some(result) = uploads.join_next().await {
            result
                .expect("join concurrent upload")
                .expect("identical upload succeeds");
        }

        assert_eq!(
            fs::read(storage.test_path(&storage.part_path(upload_id, spec.index)))
                .await
                .expect("read concurrently stored part"),
            content
        );
        assert_eq!(
            entry_names(&storage.test_path(&storage.upload_dir(upload_id))).await,
            vec![format!("{:08}.part", spec.index)]
        );
    }

    #[tokio::test]
    async fn concurrent_conflicting_parts_never_replace_the_winner() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        let upload_id = Uuid::new_v4();
        let first_content = vec![0x41; 128 * 1024];
        let second_content = vec![0x42; 128 * 1024];
        let first_spec = part_spec(3, &first_content);
        let second_spec = part_spec(3, &second_content);

        let first = storage.put_part(
            upload_id,
            &first_spec,
            Body::from(first_content.clone()),
            first_content.len(),
        );
        let second = storage.put_part(
            upload_id,
            &second_spec,
            Body::from(second_content.clone()),
            second_content.len(),
        );
        let (first_result, second_result) = tokio::join!(first, second);
        let results = [first_result, second_result];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter_map(|result| result.as_ref().err())
                .filter(|error| error.status == StatusCode::CONFLICT)
                .count(),
            1
        );

        let final_key = storage.part_path(upload_id, first_spec.index);
        let final_path = storage.test_path(&final_key);
        let winner = fs::read(&final_path).await.expect("read winning part");
        let (losing_spec, losing_content) = if winner == first_content {
            (&second_spec, second_content)
        } else {
            assert_eq!(winner, second_content);
            (&first_spec, first_content)
        };
        let retry = storage
            .put_part(
                upload_id,
                losing_spec,
                Body::from(losing_content),
                128 * 1024,
            )
            .await
            .expect_err("conflicting retry must not replace winner");
        assert_eq!(retry.status, StatusCode::CONFLICT);
        assert_eq!(
            fs::read(&final_path).await.expect("reread winning part"),
            winner
        );
        assert_eq!(
            entry_names(&storage.test_path(&storage.upload_dir(upload_id))).await,
            vec![format!("{:08}.part", first_spec.index)]
        );
    }

    #[tokio::test]
    async fn cancelling_a_streaming_upload_removes_its_temporary_file() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        let upload_id = Uuid::new_v4();
        let spec = part_spec(9, &[0x61; 1024]);
        let (sender, receiver) = tokio::io::duplex(1024);
        let upload_storage = storage.clone();
        let upload = tokio::spawn(async move {
            upload_storage
                .put_part(
                    upload_id,
                    &spec,
                    Body::from_stream(ReaderStream::new(receiver)),
                    1024,
                )
                .await
        });

        let directory = storage.test_path(&storage.upload_dir(upload_id));
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if entry_names(&directory)
                    .await
                    .iter()
                    .any(|name| name.ends_with(".tmp"))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("streaming upload creates its temporary file");
        upload.abort();
        let _ = upload.await;
        drop(sender);
        assert_no_temporary_parts(&storage, upload_id).await;
        assert!(
            !fs::try_exists(storage.test_path(&storage.part_path(upload_id, 9)))
                .await
                .expect("check cancelled final part")
        );
    }

    #[tokio::test]
    async fn rejects_non_relative_and_special_storage_keys() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        for invalid in [
            "/tmp/outside",
            "../outside",
            "blobs/../outside",
            "blobs/./account",
            "blobs//account",
            "blobs/account/",
            "C:/outside",
            "blobs\\outside",
            "blobs/.hidden",
        ] {
            let error = storage
                .validate_account_path(invalid)
                .await
                .expect_err("reject invalid storage key");
            assert_eq!(error.status, StatusCode::BAD_REQUEST, "key {invalid:?}");
        }
        storage
            .validate_account_path("blobs/account-a")
            .await
            .expect("accept normal relative account directory");
        for invalid_object in [
            "/tmp/outside.bin",
            "blobs/account-a/../outside.bin",
            "blobs/account-a//outside.bin",
        ] {
            let open_error = storage
                .open_blob("blobs/account-a", invalid_object)
                .expect_err("reject invalid object key on open");
            assert_eq!(open_error.status, StatusCode::BAD_REQUEST);
            let remove_error = storage
                .remove_blob("blobs/account-a", invalid_object)
                .await
                .expect_err("reject invalid object key on remove");
            assert_eq!(remove_error.status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn symlinks_and_parent_swaps_never_reach_outside_data_dir() {
        let root = TestRoot::new();
        let outside = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        storage
            .validate_account_path("blobs/account-a")
            .await
            .expect("create account directory");
        std::fs::create_dir_all(&outside.path).expect("create outside directory");
        std::fs::write(outside.path.join("secret.bin"), b"outside-secret")
            .expect("write outside secret");
        symlink(&outside.path, root.path.join("blobs/linked-account"))
            .expect("create account directory symlink");
        assert!(
            storage
                .validate_account_path("blobs/linked-account")
                .await
                .is_err(),
            "account creation followed a directory symlink"
        );
        symlink(
            outside.path.join("secret.bin"),
            root.path.join("blobs/account-a/direct-link"),
        )
        .expect("create direct object symlink");

        assert!(
            storage
                .open_blob("blobs/account-a", "blobs/account-a/direct-link")
                .is_err(),
            "direct blob symlink was opened"
        );
        assert!(
            storage
                .remove_blob("blobs/account-a", "blobs/account-a/direct-link")
                .await
                .is_err(),
            "direct blob symlink was accepted for deletion"
        );
        assert_eq!(
            std::fs::read(outside.path.join("secret.bin")).expect("read outside secret"),
            b"outside-secret"
        );

        let original_account = root.path.join("blobs/account-a");
        let displaced_account = root.path.join("blobs/account-a-displaced");
        std::fs::write(original_account.join("inside.bin"), b"inside")
            .expect("write original account object");
        let outside_for_swap = outside.path.clone();
        storage.inject_before_rooted_operation_once(move || {
            std::fs::rename(&original_account, &displaced_account)
                .expect("displace account directory");
            symlink(&outside_for_swap, &original_account)
                .expect("swap account for outside symlink");
        });
        assert!(
            storage
                .open_blob("blobs/account-a", "blobs/account-a/secret.bin")
                .is_err(),
            "symlink swap escaped DATA_DIR"
        );
        assert_eq!(
            std::fs::read(outside.path.join("secret.bin")).expect("reread outside secret"),
            b"outside-secret"
        );

        storage
            .validate_account_path("blobs/account-b")
            .await
            .expect("create second account directory");
        let second_account = root.path.join("blobs/account-b");
        let displaced_second = root.path.join("blobs/account-b-displaced");
        std::fs::write(second_account.join("secret.bin"), b"inside-delete")
            .expect("write second account object");
        let outside_for_delete = outside.path.clone();
        storage.inject_before_rooted_operation_once(move || {
            std::fs::rename(&second_account, &displaced_second)
                .expect("displace second account directory");
            symlink(&outside_for_delete, &second_account)
                .expect("swap second account for outside symlink");
        });
        assert!(
            storage
                .remove_blob("blobs/account-b", "blobs/account-b/secret.bin")
                .await
                .is_err(),
            "delete followed a swapped account directory"
        );
        assert_eq!(
            std::fs::read(outside.path.join("secret.bin"))
                .expect("outside secret survives delete swap"),
            b"outside-secret"
        );
    }

    #[tokio::test]
    async fn cross_account_delete_is_component_scoped() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        storage
            .validate_account_path("blobs/account")
            .await
            .expect("create first account directory");
        storage
            .validate_account_path("blobs/account-other")
            .await
            .expect("create second account directory");
        let other_blob = root.path.join("blobs/account-other/blob.bin");
        std::fs::write(&other_blob, b"other-account").expect("write other account blob");

        let error = storage
            .remove_blob("blobs/account", "blobs/account-other/blob.bin")
            .await
            .expect_err("cross-account delete must fail");
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(
            storage
                .open_blob("blobs/account", "blobs/account-other/blob.bin")
                .is_err(),
            "cross-account read must fail"
        );
        assert_eq!(
            std::fs::read(other_blob).expect("other account blob survives"),
            b"other-account"
        );
    }

    #[tokio::test]
    async fn normal_relative_blob_round_trip_uses_object_keys() {
        let root = TestRoot::new();
        let storage = LocalStorage::new(root.path.clone())
            .await
            .expect("create test storage");
        let account_path = "blobs/account-a";
        storage
            .validate_account_path(account_path)
            .await
            .expect("create account directory");
        let upload_id = Uuid::new_v4();
        let content = b"rooted storage round trip";
        let spec = part_spec(0, content);
        storage
            .put_part(
                upload_id,
                &spec,
                Body::from(content.as_slice()),
                content.len(),
            )
            .await
            .expect("write rooted part");
        let (object_key, stored_size) = storage
            .finalize(
                account_path,
                upload_id,
                std::slice::from_ref(&spec),
                "photo.jpg",
                content.len() as u64,
                &spec.blake3,
            )
            .await
            .expect("finalize rooted blob");
        assert!(object_key.starts_with("blobs/account-a/"));
        assert!(!Path::new(&object_key).is_absolute());
        assert_eq!(stored_size, content.len() as u64);

        let (blob, size) = storage
            .open_blob(account_path, &object_key)
            .expect("open rooted blob");
        assert_eq!(size, stored_size);
        let mut restored = Vec::new();
        fs::File::from_std(blob)
            .read_to_end(&mut restored)
            .await
            .expect("read rooted blob");
        assert_eq!(restored, content);
        storage
            .remove_blob(account_path, &object_key)
            .await
            .expect("remove rooted blob");
        assert!(
            storage.open_blob(account_path, &object_key).is_err(),
            "removed blob remained readable"
        );
    }
}
