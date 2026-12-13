//! Account directories are storage boundaries, not just distinct SQLite strings.
use std::collections::{BTreeSet, HashSet};

use anyhow::Context as _;
use sqlx::SqlitePool;

use super::{AppError, LocalStorage, Path, PathBuf, StorageKey};

type DirectoryId = (u64, u64);

pub(crate) struct AccountAssignments<'a> {
    storage: &'a LocalStorage,
    roots: HashSet<DirectoryId>,
    ancestors: HashSet<DirectoryId>,
    names: BTreeSet<PathBuf>,
    unresolved: BTreeSet<PathBuf>,
}

struct Placement {
    folded: PathBuf,
    prefixes: Vec<DirectoryId>,
    leaf: Option<DirectoryId>,
}

fn overlaps(names: &BTreeSet<PathBuf>, path: &Path) -> bool {
    path.ancestors().any(|prefix| names.contains(prefix))
        || names
            .range(path.to_owned()..)
            .next()
            .is_some_and(|name| name.starts_with(path))
}

impl AccountAssignments<'_> {
    fn resolve(&self, raw: &str) -> Result<Placement, AppError> {
        let key = StorageKey::parse(raw)?;
        if key.first_component().is_some_and(|name| {
            name.trim_end_matches(['.', ' '])
                .eq_ignore_ascii_case("uploads")
        }) {
            return Err(AppError::bad_request(
                "storage_path uses a reserved server directory",
            ));
        }
        let folded: PathBuf = raw
            .split('/')
            .map(|part| part.trim_end_matches(['.', ' ']).to_uppercase())
            .collect();
        let mut prefixes = self.storage.files.existing_directory_chain(key.as_path())?;
        let leaf = if prefixes.len() == key.as_path().components().count() {
            prefixes.pop()
        } else {
            None
        };
        // The mounted filesystem decides whether two existing spellings alias.
        // Until both exist, reject ambiguous case/dot-equivalent paths instead.
        if prefixes.iter().any(|id| self.roots.contains(id))
            || leaf.is_some_and(|id| self.roots.contains(&id) || self.ancestors.contains(&id))
            || overlaps(&self.unresolved, &folded)
            || (leaf.is_none() && overlaps(&self.names, &folded))
        {
            return Err(AppError::conflict(
                "storage_path overlaps another user's directory",
            ));
        }
        Ok(Placement {
            folded,
            prefixes,
            leaf,
        })
    }

    pub(crate) fn reserve(&mut self, raw: &str) -> Result<bool, AppError> {
        let placement = self.resolve(raw)?;
        self.ancestors.extend(placement.prefixes);
        if let Some(id) = placement.leaf {
            self.roots.insert(id);
        } else {
            self.unresolved.insert(placement.folded.clone());
        }
        self.names.insert(placement.folded);
        Ok(placement.leaf.is_some())
    }

    pub(crate) fn check(&self, raw: &str) -> Result<(), AppError> {
        self.resolve(raw).map(drop)
    }

    pub(crate) async fn prepare(&self, raw: &str) -> Result<(), AppError> {
        let key = StorageKey::parse(raw)?;
        self.storage.files.ensure_dir(key.as_path())?;
        let resolved = self.resolve(raw)?;
        if resolved.leaf.is_none() {
            return Err(AppError::conflict("account directory is unavailable"));
        }
        self.storage
            .verify_account_publication(raw)
            .await
            .map_err(|error| {
                tracing::error!(?error, "account storage publication probe failed");
                AppError::conflict("account storage cannot safely publish files")
            })?;
        if self.resolve(raw)?.leaf != resolved.leaf {
            return Err(AppError::conflict(
                "account directory changed during validation",
            ));
        }
        Ok(())
    }
}

impl LocalStorage {
    pub(crate) fn account_assignments(&self) -> Result<AccountAssignments<'_>, AppError> {
        Ok(AccountAssignments {
            storage: self,
            roots: self
                .files
                .existing_directory_chain(Path::new("uploads"))?
                .into_iter()
                .collect(),
            ancestors: HashSet::new(),
            names: BTreeSet::new(),
            unresolved: BTreeSet::new(),
        })
    }

    pub(crate) async fn verify_account_assignments(&self, pool: &SqlitePool) -> anyhow::Result<()> {
        let paths = sqlx::query_scalar::<_, String>("SELECT storage_path FROM accounts")
            .fetch_all(pool)
            .await?;
        // Reject any conflicting or missing account root before probing any of them.
        let mut assignments = self.account_assignments()?;
        for path in &paths {
            anyhow::ensure!(
                assignments.reserve(path).map_err(|error| {
                    anyhow::anyhow!("invalid account storage {path:?}: {error}")
                })?,
                "account storage {path:?} is missing; check the mounted media before starting"
            );
        }
        for path in paths {
            self.verify_account_publication(&path)
                .await
                .map_err(|error| {
                    anyhow::anyhow!("cannot safely publish account media in {path:?}: {error:#}")
                })?;
        }
        Ok(())
    }

    async fn verify_account_publication(&self, raw: &str) -> anyhow::Result<()> {
        fn is_shard(name: &[u8]) -> bool {
            name.len() == 2 && name.iter().all(u8::is_ascii_hexdigit)
        }

        let key = StorageKey::parse(raw)?;
        // Test one real shard and check the mount boundary of every existing shard.
        // No existing object is opened for writing.
        for child in ["staging", "objects"] {
            self.files.ensure_dir(&key.join(child))?;
            let subdirectories = (child == "objects").then_some(is_shard as fn(&[u8]) -> bool);
            self.files
                .require_same_mount(key.as_path(), Path::new(child), subdirectories)
                .with_context(|| format!("invalid {child} directory or nested mount"))?;
        }
        self.probe_publication(&key.join("staging"), &key.join("objects/00"))
            .await
    }

    #[cfg(test)]
    pub(super) async fn validate_account_path(&self, raw: &str) -> Result<(), AppError> {
        let assignments = self.account_assignments()?;
        assignments.check(raw)?;
        assignments.prepare(raw).await
    }
}
