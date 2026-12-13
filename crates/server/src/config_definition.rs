//! Typed configuration shared by service startup and native offline commands.
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

pub(crate) const DEFAULT_BIND: &str = "127.0.0.1:8080";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) storage_dir: Option<PathBuf>,
    pub(crate) log_level: String,
    pub(crate) bind: SocketAddr,
    pub(crate) max_part_bytes: usize,
    pub(crate) upload_global_concurrency: usize,
    pub(crate) upload_per_instance_concurrency: usize,
    pub(crate) metrics_token: Option<String>,
    pub(crate) development: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            data_dir: Some(PathBuf::from("/opt/isarmg/ana-server/state")),
            storage_dir: None,
            log_level: "info".into(),
            bind: DEFAULT_BIND.parse().expect("valid default bind"),
            max_part_bytes: MAXIMUM_PART_BYTES,
            upload_global_concurrency: 16,
            upload_per_instance_concurrency: 4,
            metrics_token: None,
            development: false,
        }
    }
}

pub(crate) const MINIMUM_PART_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAXIMUM_PART_BYTES: usize = 64 * 1024 * 1024;

pub(crate) const RESERVED: [&str; 7] = [
    "bin",
    "libexec",
    "share",
    "config",
    "logs",
    "run",
    "maintenance",
];
pub(crate) const PRIVATE_PREFIXES: [&str; 2] = ["ana-server.sqlite3", ".state-"];
pub(crate) const LOG_LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];
pub(crate) const MAX_CONCURRENT: usize = tokio::sync::Semaphore::MAX_PERMITS;

fn absolute_path(path: &Path) -> bool {
    use std::path::Component::{Normal, RootDir};
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|s| s.len() <= 65536 && !s.chars().any(char::is_control))
        && path.components().all(|c| matches!(c, RootDir | Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

/// All entry points use the same typed Ana settings.
impl Settings {
    pub(crate) fn media(&self) -> Option<PathBuf> {
        self.storage_dir
            .clone()
            .or_else(|| self.data_dir.as_ref().map(|p| p.join("media")))
    }

    /// Only static field names cross this boundary, never credential material.
    pub(crate) fn validate(&self, root: &Path) -> Result<(), &'static str> {
        if !absolute_path(root) || root == Path::new("/") {
            return Err("");
        }
        if !LOG_LEVELS.contains(&self.log_level.as_str()) {
            return Err("/log_level");
        }
        if self.development && !self.bind.ip().is_loopback() {
            return Err("/bind");
        }
        let data = self.data_dir.as_deref().ok_or("/data_dir")?;
        let media = self.media().ok_or("/storage_dir")?;
        for (name, path) in [("/data_dir", data), ("/storage_dir", media.as_path())] {
            if !absolute_path(path)
                || path == root
                || path == Path::new("/")
                || RESERVED.iter().any(|name| {
                    let private = root.join(name);
                    path.starts_with(&private) || private.starts_with(path)
                })
            {
                return Err(name);
            }
        }
        // Media is allowed on a separate mount or below state, never above
        // state or below a private SQLite / runtime-lock namespace.
        if data.starts_with(&media)
            || media
                .strip_prefix(data)
                .ok()
                .and_then(|suffix| suffix.iter().next())
                .and_then(|part| part.to_str())
                .is_some_and(|first| {
                    PRIVATE_PREFIXES
                        .iter()
                        .any(|prefix| first.starts_with(prefix))
                })
        {
            return Err("/storage_dir");
        }
        if !(MINIMUM_PART_BYTES..=MAXIMUM_PART_BYTES).contains(&self.max_part_bytes) {
            return Err("/max_part_bytes");
        }
        if !(1..=MAX_CONCURRENT).contains(&self.upload_global_concurrency) {
            return Err("/upload_global_concurrency");
        }
        if !(1..=self.upload_global_concurrency).contains(&self.upload_per_instance_concurrency) {
            return Err("/upload_per_instance_concurrency");
        }
        Ok(())
    }
}
