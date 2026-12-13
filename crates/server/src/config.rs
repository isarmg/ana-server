//! Ana's nine flat runtime settings. Each complete source must be valid
//! before another layer can take precedence.
mod managed;
#[cfg(test)]
mod managed_tests;
#[cfg(test)]
mod tests;

use crate::config_definition::Settings;
use anyhow::{Context, Result};
use managed::read_managed_file;
use serde::{
    Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{
    fmt,
    net::SocketAddr,
    path::{Path, PathBuf},
};

const MAX_CONFIG_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigSource {
    Default,
    File,
    Environment,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    DuplicateField,
    UnknownField,
    InvalidSyntax,
    TypeMismatch,
    InvalidValue,
    LimitExceeded,
    MissingFile,
    UnsafeFile,
    ReadFailed,
    SourceChanged,
}
#[derive(Debug)]
struct ConfigError {
    reason: Reason,
    path: String,
    source: ConfigSource,
}
impl ConfigError {
    fn new(reason: Reason, path: impl Into<String>, source: ConfigSource) -> Self {
        Self {
            reason,
            path: path.into(),
            source,
        }
    }
}
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "configuration {:?} at {} ({:?})",
            self.reason, self.path, self.source
        )
    }
}
impl std::error::Error for ConfigError {}

#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub storage_dir: PathBuf,
    pub log_level: String,
    pub bind: SocketAddr,
    pub max_part_bytes: usize,
    pub upload_global_concurrency: usize,
    pub upload_per_instance_concurrency: usize,
    pub metrics_token: Option<String>,
    pub development: bool,
}

impl Config {
    pub fn from_root_sources(root: &Path, config: &Path) -> Result<Self> {
        let path = normalize_config_path(config)?;
        let input = read_managed_file(
            &path,
            cfg!(debug_assertions) && env!("ANA_SERVER_SOURCE_REVISION") == "unbound",
        )?;
        let settings = load(root, &input, |name| std::env::var(name).ok())?;
        let storage_dir = settings.media().context("missing media directory")?;
        Ok(Self {
            root: root.to_owned(),
            data_dir: settings.data_dir.context("missing state directory")?,
            storage_dir,
            log_level: settings.log_level,
            bind: settings.bind,
            max_part_bytes: settings.max_part_bytes,
            upload_global_concurrency: settings.upload_global_concurrency,
            upload_per_instance_concurrency: settings.upload_per_instance_concurrency,
            metrics_token: settings.metrics_token,
            development: settings.development,
        })
    }
}

/// Normalize the required configuration path before private reads and reporting.
pub fn normalize_config_path(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !path
            .components()
            .any(|part| part == std::path::Component::ParentDir),
        "config path cannot contain parent traversal"
    );
    Ok(std::path::absolute(path)?)
}

// Unlike a generic JSON merge, only Ana's top-level fields may be set;
// none is an array or a nested record. Read each key before its value so a
// duplicate (including its escaped spelling) cannot replace earlier input.
struct FileFields<'a>(&'a Map<String, Value>);

impl<'de> Visitor<'de> for FileFields<'_> {
    type Value = Result<Map<String, Value>, ConfigError>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an Ana configuration object")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut fields = Map::new();
        let mut failure = None;
        while let Some(key) = map.next_key::<String>()? {
            if !self.0.contains_key(&key) {
                // An arbitrary key may itself contain credentials.
                failure.get_or_insert_with(|| {
                    ConfigError::new(Reason::UnknownField, "", ConfigSource::File)
                });
            } else if fields.contains_key(&key) {
                failure.get_or_insert_with(|| {
                    ConfigError::new(
                        Reason::DuplicateField,
                        format!("/{key}"),
                        ConfigSource::File,
                    )
                });
            }
            if failure.is_some() {
                map.next_value::<serde::de::IgnoredAny>()?;
            } else {
                fields.insert(key, map.next_value()?);
            }
        }
        Ok(failure.map_or(Ok(fields), Err))
    }
}

fn load(
    root: &Path,
    input: &[u8],
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> Result<Settings, ConfigError> {
    let defaults = Settings {
        data_dir: Some(root.join("state")),
        ..Settings::default()
    };
    let validate = |settings: &Settings, source| {
        settings
            .validate(root)
            .map_err(|name| ConfigError::new(Reason::InvalidValue, name, source))
    };
    validate(&defaults, ConfigSource::Default)?;
    let Value::Object(mut fields) = serde_json::to_value(defaults)
        .map_err(|_| ConfigError::new(Reason::InvalidValue, "", ConfigSource::Default))?
    else {
        unreachable!("settings serialize to an object")
    };
    if input.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::new(
            Reason::LimitExceeded,
            "",
            ConfigSource::File,
        ));
    }
    let syntax =
        |_: serde_json::Error| ConfigError::new(Reason::InvalidSyntax, "", ConfigSource::File);
    let mut parser = serde_json::Deserializer::from_slice(input);
    let overlay = parser
        .deserialize_map(FileFields(&fields))
        .map_err(syntax)??;
    parser.end().map_err(syntax)?;
    fields.extend(overlay);
    let decode = |fields: &Map<String, Value>, source| {
        let settings: Settings = serde_path_to_error::deserialize(Value::Object(fields.clone()))
            .map_err(|error| {
                ConfigError::new(Reason::TypeMismatch, format!("/{}", error.path()), source)
            })?;
        validate(&settings, source)?;
        Ok::<_, ConfigError>(settings)
    };
    let file = decode(&fields, ConfigSource::File)?;
    let mut changed = false;
    for (name, value) in &mut fields {
        let Some(raw) = lookup(&format!("ANA_SERVER_{}", name.to_ascii_uppercase())) else {
            continue;
        };
        let invalid =
            |reason| ConfigError::new(reason, format!("/{name}"), ConfigSource::Environment);
        if raw.len() > MAX_CONFIG_BYTES {
            return Err(invalid(Reason::LimitExceeded));
        }
        *value = match name.as_str() {
            "max_part_bytes" | "upload_global_concurrency" | "upload_per_instance_concurrency" => {
                Value::from(
                    raw.parse::<u64>()
                        .map_err(|_| invalid(Reason::TypeMismatch))?,
                )
            }
            "development" => Value::Bool(raw.parse().map_err(|_| invalid(Reason::TypeMismatch))?),
            "data_dir" | "storage_dir" | "log_level" | "bind" | "metrics_token" => {
                Value::String(raw)
            }
            _ => return Err(invalid(Reason::UnknownField)),
        };
        changed = true;
    }
    if changed {
        decode(&fields, ConfigSource::Environment)
    } else {
        Ok(file)
    }
}
