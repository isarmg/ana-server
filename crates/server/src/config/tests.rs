use super::*;
use crate::config_definition::{MAXIMUM_PART_BYTES, MINIMUM_PART_BYTES};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

const ROOT: &str = "/opt/isarmg/ana-server";
fn parse(bytes: &[u8], vars: &[(&str, &str)]) -> Result<Settings, ConfigError> {
    load(Path::new(ROOT), bytes, |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    })
}

#[test]
fn moved_root_and_storage_defaults_follow_the_selected_state_directory() {
    let root = Path::new("/srv/ana");
    let settings = load(root, b"{}", |_| None).unwrap();
    assert_eq!(settings.bind, "127.0.0.1:8080".parse().unwrap());
    assert_eq!(settings.media().unwrap(), root.join("state/media"));
    let settings = load(root, br#"{"data_dir":"/mnt/a"}"#, |k| {
        (k == "ANA_SERVER_DATA_DIR").then(|| "/mnt/b".to_owned())
    })
    .unwrap();
    assert_eq!(settings.media().unwrap(), PathBuf::from("/mnt/b/media"));
}

#[test]
fn root_state_and_media_cannot_expose_managed_paths() {
    for name in crate::config_definition::RESERVED {
        for field in ["storage_dir", "data_dir"] {
            let value = json!({field:format!("{ROOT}/{name}/sub")});
            assert!(parse(value.to_string().as_bytes(), &[]).is_err());
        }
    }
    for path in [
        "/",
        "/opt",
        "relative",
        "bad\npath",
        "/data//media",
        "/data/./media",
        "/data/../a",
        "/data/",
        "/data",
        "/data/.state-instance.lock/hidden",
        "/data/ana-server.sqlite3-wal",
    ] {
        let value = json!({"data_dir":"/data","storage_dir":path});
        assert!(parse(value.to_string().as_bytes(), &[]).is_err(), "{path}");
    }
    for path in [
        "/mnt/disk1",
        "/data/media/photos",
        "/data/user/.state-directory",
    ] {
        let value = json!({"data_dir":"/data","storage_dir":path});
        assert!(parse(value.to_string().as_bytes(), &[]).is_ok());
    }
    for root in [
        "/",
        "relative",
        "/srv/./ana",
        "/srv//ana",
        "/srv/../ana",
        "/srv/\nana",
    ] {
        assert!(load(Path::new(root), b"{}", |_| None).is_err());
    }
}

#[test]
fn validate_each_complete_layer_before_accepting_overrides() {
    let env = [
        ("ANA_SERVER_MAX_PART_BYTES", "67108864"),
        ("ANA_SERVER_UPLOAD_GLOBAL_CONCURRENCY", "8"),
        ("ANA_SERVER_UPLOAD_PER_INSTANCE_CONCURRENCY", "8"),
        ("ANA_SERVER_BIND", "127.0.0.1:19002"),
    ];
    for size in [0, 1, MINIMUM_PART_BYTES - 1, MAXIMUM_PART_BYTES + 1] {
        let input = json!({"max_part_bytes":size}).to_string();
        let err = parse(input.as_bytes(), &env).err().unwrap();
        assert_eq!(
            (err.source, err.path.as_str()),
            (ConfigSource::File, "/max_part_bytes")
        );
    }
    for size in [MINIMUM_PART_BYTES, MAXIMUM_PART_BYTES] {
        let input=json!({"max_part_bytes":size,"bind":"127.0.0.1:19001","upload_per_instance_concurrency":16}).to_string();
        let settings = parse(input.as_bytes(), &env).unwrap();
        assert_eq!(settings.max_part_bytes, MAXIMUM_PART_BYTES);
        assert_eq!(settings.bind.port(), 19002);
        assert_eq!(settings.upload_global_concurrency, 8);
        assert_eq!(settings.upload_per_instance_concurrency, 8);
    }
    for input in [
        r#"{"upload_global_concurrency":0}"#,
        r#"{"upload_per_instance_concurrency":17}"#,
        r#"{"data_dir":null}"#,
        r#"{"log_level":"trace,my_module=debug"}"#,
    ] {
        assert_eq!(
            parse(input.as_bytes(), &env).err().unwrap().source,
            ConfigSource::File
        );
    }
}

#[test]
fn environment_is_limited_to_the_current_ana_fields_and_types() {
    let mut names = Vec::new();
    load(Path::new(ROOT), b"{}", |name| {
        names.push(name.to_owned());
        None
    })
    .unwrap();
    assert_eq!(names.len(), 9);
    assert!(names.iter().all(|n| n.starts_with("ANA_SERVER_")));
    for (key, value) in [
        ("ANA_SERVER_DEVELOPMENT", "1"),
        ("ANA_SERVER_UPLOAD_GLOBAL_CONCURRENCY", "-1"),
        ("ANA_SERVER_MAX_PART_BYTES", "secret"),
        ("ANA_SERVER_BIND", "secret"),
        ("ANA_SERVER_LOG_LEVEL", "secret"),
    ] {
        let err = parse(b"{}", &[(key, value)]).err().unwrap();
        assert_eq!(err.source, ConfigSource::Environment);
        assert!(!err.to_string().contains("secret"));
    }
    let settings = parse(
        b"{}",
        &[
            ("ANA_SERVER_METRICS_TOKEN", "007"),
            ("ANA_SERVER_DEVELOPMENT", "true"),
        ],
    )
    .unwrap();
    assert_eq!(settings.metrics_token.as_deref(), Some("007"));
    assert!(settings.development);
}

#[test]
fn development_mode_requires_loopback_even_after_environment_changes() {
    for bind in [
        "[::1]:0",
        "127.0.0.1:8000",
        "0.0.0.0:8080",
        "10.112.0.1:8080",
    ] {
        let file = json!({"bind":bind}).to_string();
        assert!(parse(file.as_bytes(), &[]).is_ok());
        assert_eq!(
            parse(file.as_bytes(), &[("ANA_SERVER_DEVELOPMENT", "true")]).is_ok(),
            bind.parse::<SocketAddr>().unwrap().ip().is_loopback()
        );
    }
}

#[test]
fn invalid_config_does_not_leak_candidate_material() {
    for name in [
        "database_url",
        "bootstrap_admin_password",
        "administrator_http",
        "development_web_dir",
        "trusted_proxy_cidrs",
        "credentials_key",
        "secret\nkey",
    ] {
        let file = json!({name:"secret"}).to_string();
        let err = parse(file.as_bytes(), &[]).err().unwrap();
        assert_eq!(err.reason, Reason::UnknownField);
        assert!(!err.to_string().contains("secret"));
    }
    for input in [
        r#"{"bind":"secret"}"#,
        r#"{"metrics_token":{"secret":true}}"#,
        r#"{"log_level":"secret"}"#,
        r#"{"development":"secret"}"#,
        "[]",
        "null",
        "{} {}",
        "{\"secret\"",
    ] {
        let err = parse(input.as_bytes(), &[]).err().unwrap();
        assert!(!format!("{err:?} {err}").contains("secret"));
    }
    let err = parse(
        br#"{"metrics_token":"secret","metrics_\u0074oken":"other"}"#,
        &[],
    )
    .err()
    .unwrap();
    assert_eq!(err.reason, Reason::DuplicateField);
    assert_eq!(err.path, "/metrics_token");
    assert!(!err.to_string().contains("secret"));
}

#[test]
fn config_is_required_bounded_and_never_follows_links() {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let file = root.path().join("config.json");
    assert!(Config::from_root_sources(root.path(), &file).is_err());
    let link = root.path().join("link");
    symlink(&file, &link).unwrap();
    fs::write(&file, b"{}").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Config::from_root_sources(root.path(), &link).is_err());
    fs::write(&file, vec![0; MAX_CONFIG_BYTES + 1]).unwrap();
    assert_eq!(
        read_managed_file(&file, true).unwrap_err().reason,
        Reason::LimitExceeded
    );
    let huge = "a".repeat(MAX_CONFIG_BYTES + 1);
    assert_eq!(
        parse(b"{}", &[("ANA_SERVER_METRICS_TOKEN", &huge)])
            .err()
            .unwrap()
            .reason,
        Reason::LimitExceeded
    );
}
