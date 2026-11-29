#[cfg(test)]
use crate::config_definition::DEFAULT_BIND;
use std::{
    collections::BTreeMap,
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
};
#[cfg(test)]
use xcss::config::Override;
use xcss::config::{ConfigSource, EnvMapping, EnvValueKind};

use anyhow::{Context, Result};

#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
    pub database_url: String,
    pub data_dir: PathBuf,
    pub storage_dir: PathBuf,
    pub log_level: String,
    pub bind: SocketAddr,
    pub max_part_bytes: usize,
    pub upload_global_concurrency: usize,
    pub upload_per_instance_concurrency: usize,
    pub metrics_token: Option<String>,
    pub development: bool,
    pub development_web_dir: Option<PathBuf>,
    pub sources: BTreeMap<String, ConfigSource>,
}

impl Config {
    pub fn from_root_sources(root: &Path, config: &Path) -> Result<Self> {
        anyhow::ensure!(
            root.is_absolute()
                && root != Path::new("/")
                && root.components().all(|part| matches!(
                    part,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )),
            "root must be a normalized absolute directory"
        );
        let defaults = Settings {
            data_dir: Some(root.join("state")),
            ..Settings::default()
        };

        let config = normalize_config_path(config)?;
        let file = xcss::config::read_managed_file(
            &config,
            cfg!(debug_assertions) && env!("ANA_SERVER_SOURCE_REVISION") == "unbound",
        )?;
        let environment = xcss::config::read_environment(ENVIRONMENT, |name| env::var(name).ok())?;
        let loaded = xcss::config::resolve_validated(
            &defaults,
            Some(&file),
            &environment,
            &[],
            |settings, source| {
                crate::config_definition::validate(
                    settings,
                    root,
                    env!("ANA_SERVER_SOURCE_REVISION") != "unbound",
                    source,
                )
            },
        )?;
        let settings = loaded.value;
        let data_dir = settings.data_dir.context("data_dir is required")?;
        let database_url = format!("sqlite://{}", data_dir.join("ana-server.sqlite3").display());
        crate::database::database_path(&database_url)?;
        let storage_dir = settings
            .storage_dir
            .unwrap_or_else(|| data_dir.join("media"));
        let bind = settings.bind;
        validate_security_mode(bind, settings.development)?;
        if let Some(path) = &settings.development_web_dir {
            anyhow::ensure!(
                settings.development && env!("ANA_SERVER_SOURCE_REVISION") == "unbound",
                "development_web_dir requires an unbound development build"
            );
            anyhow::ensure!(path.is_absolute(), "development_web_dir must be absolute");
            xcss::web_assets::DirectoryAssets::new(path)?;
        }
        Ok(Self {
            root: root.to_path_buf(),
            database_url,
            data_dir,
            storage_dir,
            log_level: settings.log_level,
            bind,
            max_part_bytes: settings.max_part_bytes,
            upload_global_concurrency: settings.upload_global_concurrency,
            upload_per_instance_concurrency: settings.upload_per_instance_concurrency,
            metrics_token: settings.metrics_token,
            development: settings.development,
            development_web_dir: settings.development_web_dir,
            sources: loaded.sources,
        })
    }
}

use crate::config_definition::Settings;
#[cfg(test)]
use crate::config_definition::validate_intrinsic;

const ENVIRONMENT: &[EnvMapping<'static>] = &[
    EnvMapping {
        variable: "ANA_SERVER_STORAGE_DIR",
        path: "/storage_dir",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_LOG_LEVEL",
        path: "/log_level",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_DEVELOPMENT_WEB_DIR",
        path: "/development_web_dir",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_DATA_DIR",
        path: "/data_dir",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_BIND",
        path: "/bind",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_MAX_PART_BYTES",
        path: "/max_part_bytes",
        kind: EnvValueKind::UnsignedInteger,
    },
    EnvMapping {
        variable: "ANA_SERVER_UPLOAD_GLOBAL_CONCURRENCY",
        path: "/upload_global_concurrency",
        kind: EnvValueKind::UnsignedInteger,
    },
    EnvMapping {
        variable: "ANA_SERVER_UPLOAD_PER_INSTANCE_CONCURRENCY",
        path: "/upload_per_instance_concurrency",
        kind: EnvValueKind::UnsignedInteger,
    },
    EnvMapping {
        variable: "ANA_SERVER_METRICS_TOKEN",
        path: "/metrics_token",
        kind: EnvValueKind::String,
    },
    EnvMapping {
        variable: "ANA_SERVER_ADMINISTRATOR_HTTP",
        path: "/administrator_http",
        kind: EnvValueKind::Boolean,
    },
    EnvMapping {
        variable: "ANA_SERVER_DEVELOPMENT",
        path: "/development",
        kind: EnvValueKind::Boolean,
    },
];

#[cfg(test)]
fn bind_address(value: Option<String>) -> Result<SocketAddr> {
    value
        .unwrap_or_else(|| DEFAULT_BIND.to_owned())
        .parse()
        .context("BIND must be a socket address")
}

#[cfg(test)]
fn configured_administrator_username(value: String) -> Result<String> {
    xcss::admin_auth::normalize_administrator_username(&value)
        .map_err(|error| anyhow::anyhow!("ADMIN_USERNAME is invalid: {error}"))
}

fn validate_security_mode(bind: SocketAddr, development: bool) -> Result<()> {
    if development && !bind.ip().is_loopback() {
        anyhow::bail!("DEVELOPMENT=true requires a loopback BIND address");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{bind_address, configured_administrator_username, validate_security_mode};

    #[test]
    fn omitted_bind_is_exact_loopback_default() {
        assert_eq!(
            bind_address(None).unwrap(),
            "127.0.0.1:8080".parse().unwrap()
        );
        assert_eq!(
            bind_address(Some("192.0.2.10:8443".to_owned())).unwrap(),
            "192.0.2.10:8443".parse().unwrap()
        );
    }

    #[test]
    fn administrator_username_is_current_normalized_identity() {
        assert_eq!(
            configured_administrator_username(" Admin.Ops ".to_owned()).unwrap(),
            "admin.ops"
        );
        for invalid in ["ad", "admin@example.test", "-admin", "admin-", "管理员"] {
            assert!(configured_administrator_username(invalid.to_owned()).is_err());
        }
    }

    #[test]
    fn development_mode_still_requires_loopback() {
        assert!(validate_security_mode("127.0.0.1:8080".parse().unwrap(), true).is_ok());
        assert!(validate_security_mode("[::1]:8080".parse().unwrap(), true).is_ok());
        assert!(validate_security_mode("0.0.0.0:8080".parse().unwrap(), true).is_err());
        assert!(validate_security_mode("127.0.0.1:8080".parse().unwrap(), false).is_ok());
        assert!(validate_security_mode("0.0.0.0:8080".parse().unwrap(), false).is_ok());
    }
}

#[cfg(test)]
mod precedence_contract_tests {
    use super::*;
    #[test]
    fn mobile_part_budget_is_validated_in_each_configuration_layer() {
        for value in [0, 1, 16 * 1024 * 1024 - 1, 64 * 1024 * 1024 + 1] {
            let settings = Settings {
                max_part_bytes: value,
                ..Settings::default()
            };
            assert_eq!(
                validate_intrinsic(&settings, ConfigSource::File)
                    .unwrap_err()
                    .path,
                "/max_part_bytes"
            );
        }
        for value in [16 * 1024 * 1024, 64 * 1024 * 1024] {
            let settings = Settings {
                max_part_bytes: value,
                ..Settings::default()
            };
            validate_intrinsic(&settings, ConfigSource::File).unwrap();
        }
        let file = serde_json::to_vec(&serde_json::json!({"max_part_bytes": 1})).unwrap();
        let error = xcss::config::resolve_validated(
            &Settings::default(),
            Some(&file),
            &[Override::new(
                "/max_part_bytes",
                serde_json::json!(64 * 1024 * 1024),
            )],
            &[],
            validate_intrinsic,
        )
        .err()
        .unwrap();
        assert_eq!(error.path, "/max_part_bytes");
        assert_eq!(error.source, ConfigSource::File);
    }

    #[test]
    fn a_higher_priority_override_cannot_hide_an_invalid_file_value() {
        let file = serde_json::to_vec(&serde_json::json!({"upload_global_concurrency":0})).unwrap();
        let error = xcss::config::resolve_validated(
            &Settings::default(),
            Some(&file),
            &[Override::new(
                "/upload_global_concurrency",
                serde_json::json!(16),
            )],
            &[],
            validate_intrinsic,
        )
        .err()
        .expect("invalid lower layer must fail");
        assert_eq!(error.path, "/upload_global_concurrency");
        assert_eq!(error.source, ConfigSource::File);
        assert!(
            !serde_json::to_string(&error.envelope())
                .unwrap()
                .contains("private-invalid-secret")
        );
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

#[cfg(test)]
mod unified_configuration_tests {
    use super::*;
    #[test]
    fn explicit_missing_config_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.json");
        assert!(Config::from_root_sources(directory.path(), &missing).is_err());
    }
    #[test]
    fn defaults_and_environment_belong_to_this_server() {
        let settings = Settings::default();
        assert!(!settings.development);
        assert_eq!(
            settings.data_dir.unwrap(),
            PathBuf::from("/opt/isarmg/ana-server/state")
        );
        assert!(
            ENVIRONMENT
                .iter()
                .all(|mapping| mapping.variable.starts_with("ANA_SERVER_"))
        );
        assert!(
            !ENVIRONMENT
                .iter()
                .any(|mapping| mapping.path.contains("bootstrap"))
        );
    }
    #[test]
    fn runtime_configuration_rejects_bootstrap_passwords() {
        let file = br#"{"bootstrap_admin_password":"never-persist-this"}"#;
        assert!(
            xcss::config::resolve_validated(
                &Settings::default(),
                Some(file),
                &[],
                &[],
                validate_intrinsic
            )
            .is_err()
        );
    }
    #[test]
    fn prefixed_environment_overrides_the_required_file() {
        let file = br#"{"bind":"127.0.0.1:19001"}"#;
        let environment = xcss::config::read_environment(ENVIRONMENT, |name| {
            (name == "ANA_SERVER_BIND").then(|| "127.0.0.1:19002".into())
        })
        .unwrap();
        let loaded = xcss::config::resolve_validated(
            &Settings::default(),
            Some(file),
            &environment,
            &[],
            validate_intrinsic,
        )
        .unwrap();
        assert_eq!(
            loaded.value.bind,
            "127.0.0.1:19002".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn legacy_administrator_http_still_loads_and_is_omitted_from_defaults() {
        let defaults = Settings::default();
        let file = br#"{"bind":"10.112.0.1:8080","administrator_http":false}"#;
        let environment = xcss::config::read_environment(ENVIRONMENT, |name| {
            (name == "ANA_SERVER_ADMINISTRATOR_HTTP").then(|| "true".into())
        })
        .unwrap();
        let loaded = xcss::config::resolve_validated(
            &defaults,
            Some(file),
            &environment,
            &[],
            validate_intrinsic,
        )
        .unwrap();
        assert!(!loaded.value.development);
        assert_eq!(loaded.value.bind, "10.112.0.1:8080".parse().unwrap());
        let material = xcss::configuration_contract::generate::<Settings>().unwrap();
        assert!(material["defaults"].get("administrator_http").is_none());
        assert_eq!(
            material["schema"]["properties"]["administrator_http"]["type"],
            "boolean"
        );
    }
}

#[cfg(all(test, unix))]
mod required_configuration_tests {
    use super::*;
    #[test]
    fn a_linked_required_configuration_never_falls_back_to_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.json");
        std::os::unix::fs::symlink(directory.path().join("missing.json"), &path).unwrap();
        assert!(Config::from_root_sources(directory.path(), &path).is_err());
    }
}

#[cfg(test)]
mod state_configuration_tests {
    use super::*;
    #[test]
    fn obsolete_state_and_secret_overrides_are_rejected() {
        for file in [
            br#"{"database_url":"sqlite:///tmp/other.db"}"#.as_slice(),
            br#"{"credentials_key":"old-key"}"#.as_slice(),
            br#"{"trusted_proxy_cidrs":"127.0.0.1"}"#.as_slice(),
        ] {
            assert!(
                xcss::config::resolve_validated(
                    &Settings::default(),
                    Some(file),
                    &[],
                    &[],
                    validate_intrinsic
                )
                .is_err()
            );
        }
    }
    #[test]
    fn log_level_is_a_simple_validated_level() {
        let file = br#"{"log_level":"invalid-secret-level"}"#;
        assert!(
            xcss::config::resolve_validated(
                &Settings::default(),
                Some(file),
                &[],
                &[],
                validate_intrinsic
            )
            .is_err()
        );
    }
}
