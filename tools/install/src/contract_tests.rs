use crate::contracts::{PathSpec, Rule, RuntimeLock, resolve, validate_rule};
use serde_json::{Value, json};
use std::path::Path;
fn rule(kind: &str, fields: &[&str], arguments: Value) -> Rule {
    Rule {
        kind: kind.into(),
        fields: fields.iter().map(|v| (*v).into()).collect(),
        arguments,
    }
}
#[test]
fn numeric_semantics_reject_overflow_types_and_strict_boundary() {
    let root = Path::new("/tmp/contract-root");
    let scaled = rule(
        "integer-order",
        &["/left", "/right"],
        json!({"relation":"less-than","right_scale":1000}),
    );
    assert!(validate_rule(&scaled, &json!({"left":999,"right":1}), root).is_ok());
    for left in [Value::from(1000), Value::from(u64::MAX), Value::Bool(false)] {
        assert!(validate_rule(&scaled, &json!({"left":left,"right":1}), root).is_err());
    }
    for args in [
        json!({"relation":"less-than","right_scale":0}),
        json!({"relation":"less-than","right_scale":true}),
        json!({"relation":"less-than","unknown":1}),
    ] {
        let bad = rule("integer-order", &["/left", "/right"], args);
        assert!(validate_rule(&bad, &json!({"left":0,"right":1}), root).is_err());
    }
}
#[test]
fn untrusted_material_json_cannot_repeat_fields_or_append_values() {
    for input in [
        br#"{"root":1,"root":2}"#.as_slice(),
        br#"{"nested":{"id":1,"id":2}}"#.as_slice(),
        br#"{"root":1} true"#.as_slice(),
    ] {
        assert!(crate::strict_json::decode::<Value>(input).is_err());
    }
}

#[test]
fn installation_material_requires_one_database_with_current_operations() {
    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    assert_eq!(schema["properties"]["contract_version"]["const"], 2);
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema["properties"].get("secrets").is_none());
    assert!(schema["properties"].get("media").is_none());

    let mut databases = schema["properties"]["databases"].clone();
    databases["$schema"] = schema["$schema"].clone();
    databases["$defs"] = schema["$defs"].clone();
    let validator = jsonschema::validator_for(&databases).unwrap();
    let statement = json!({"sql":"SELECT 1","parameters":[],"expected_changes":1});
    let database = json!({
        "name": "ana-server",
        "path": {"base":"root","value":"state/ana-server.sqlite3","fallback":null,"suffix":"","encoding":"path"},
        "ddl": {"path":"share/contracts/current-schema.sql","sha256":"a".repeat(64)},
        "fingerprint_algorithm": "sqlite-schema-v1",
        "initialize": [statement],
        "reset_administrator": [statement],
        "checks": [{"name":"current-platform-metadata","sql":"SELECT 1","parameters":[],"expect":"true"}]
    });
    assert!(validator.is_valid(&json!([database])));
    assert!(!validator.is_valid(&json!([])));
    assert!(!validator.is_valid(&json!([database, database])));
    for field in ["initialize", "reset_administrator", "checks"] {
        let mut incomplete = database.clone();
        incomplete[field] = json!([]);
        assert!(!validator.is_valid(&json!([incomplete])), "{field}");
    }
    for expectation in ["no-rows", "one-row", "integrity-ok"] {
        let mut unsupported = database.clone();
        unsupported["checks"][0]["expect"] = json!(expectation);
        assert!(!validator.is_valid(&json!([unsupported])), "{expectation}");
    }
    for (field, value) in [
        ("schema_identity", json!({})),
        ("schema_stamp", Value::Null),
        ("validation", json!([])),
    ] {
        let mut retired = database.clone();
        retired[field] = value;
        assert!(!validator.is_valid(&json!([retired])));
        assert!(serde_json::from_value::<crate::contracts::Database>(retired).is_err());
    }

    let validator = jsonschema::validator_for(&schema["$defs"]["parameter"]).unwrap();
    assert!(validator.is_valid(&json!({"source":"schema.application","type":"text","value":null})));
    assert!(
        !validator
            .is_valid(&json!({"source":"schema.application","type":"text","value":"ana-server"}))
    );
    assert!(
        validator
            .is_valid(&json!({"source":"literal","type":"text","value":"server-control-plane"}))
    );
}

#[test]
fn installation_material_accepts_only_file_runtime_locks() {
    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    let mut locks = schema["$defs"]["resources"]["properties"]["runtime_locks"].clone();
    locks["$schema"] = schema["$schema"].clone();
    locks["$defs"] = schema["$defs"].clone();
    let validator = jsonschema::validator_for(&locks).unwrap();
    let file = json!({
        "path": {"base":"root","value":"state/.media.ana-server.lock","fallback":null,
                 "suffix":"","encoding":"path"},
        "kind": "file"
    });
    assert!(validator.is_valid(&json!([file])));
    let decoded: RuntimeLock = serde_json::from_value(file.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), file);

    let mut directory = file;
    directory["kind"] = json!("directory");
    directory["path"]["value"] = json!("state/media");
    assert!(!validator.is_valid(&json!([directory])));
    assert!(serde_json::from_value::<RuntimeLock>(directory).is_err());
}

#[test]
fn installation_paths_use_current_storage_and_sibling_lock_encodings() {
    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    let mut path_schema = schema["$defs"]["path"].clone();
    path_schema["$schema"] = schema["$schema"].clone();
    path_schema["$defs"] = schema["$defs"].clone();
    let validator = jsonschema::validator_for(&path_schema).unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join("installed");
    let state = root.join("state");
    let external = workspace.path().join("external-media");
    let defaults = json!({"data_dir":state});
    let explicit = json!({"data_dir":state,"storage_dir":external});
    let storage_spec = |encoding, suffix| {
        json!({"base":"config","value":"/storage_dir","encoding":encoding,"suffix":suffix,
            "fallback":{"base":"config","value":"/data_dir","encoding":"path","suffix":"media","fallback":null}})
    };
    let lock_suffix = ".ana-server.lock";
    for (encoding, suffix, default_path, external_path) in [
        ("path", "", state.join("media"), external.clone()),
        (
            "sibling-lock",
            lock_suffix,
            state.join(".media.ana-server.lock"),
            external.with_file_name(".external-media.ana-server.lock"),
        ),
    ] {
        let spec = storage_spec(encoding, suffix);
        assert!(validator.is_valid(&spec));
        let spec: PathSpec = serde_json::from_value(spec).unwrap();
        assert_eq!(resolve(&spec, &defaults, &root).unwrap(), default_path);
        assert_eq!(resolve(&spec, &explicit, &root).unwrap(), external_path);
    }
    let legacy_url =
        json!({"data_dir":state,"storage_dir":format!("sqlite://{}",external.display())});
    for (encoding, suffix) in [("sqlite-url", ""), ("sqlite-sibling-lock", lock_suffix)] {
        let spec = storage_spec(encoding, suffix);
        assert!(!validator.is_valid(&spec));
        let spec: PathSpec = serde_json::from_value(spec).unwrap();
        assert!(resolve(&spec, &legacy_url, &root).is_err());
        assert!(resolve(&spec, &defaults, &root).is_err());
    }
}

#[test]
fn rejects_rules_outside_the_ana_server_contract() {
    let rule = rule("distinct-sockets", &["/bind", "/callback"], json!({}));
    let settings = json!({"bind":"127.0.0.1:1234","callback":"127.0.0.1:1235"});
    assert!(validate_rule(&rule, &settings, Path::new("/tmp/contract-root")).is_err());

    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    let validator = jsonschema::validator_for(&schema["$defs"]["rule"]).unwrap();
    for kind in [
        "distinct-sockets",
        "url",
        "string-bytes",
        "string-trim-no-control",
        "object-value-string-bytes",
        "complete-string-set",
        "integer-sum-order",
        "path-equals",
        "token-template",
    ] {
        assert!(
            !validator.is_valid(&json!({"kind":kind,"fields":[],"arguments":{}})),
            "{kind} is outside the current rule set"
        );
    }
}

#[test]
fn installation_schema_rejects_unused_bind_sources_and_keeps_audit_digest() {
    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    let validator = jsonschema::validator_for(&schema["$defs"]["parameter"]).unwrap();
    for source in [
        "root",
        "data_dir",
        "resource_path",
        "resource_device_be",
        "resource_inode_be",
        "metadata_policy_revision",
        "uuid-v4",
    ] {
        assert!(
            !validator.is_valid(&json!({"source":source,"type":"text","value":null})),
            "{source} is outside the current bind sources"
        );
    }
    assert!(validator.is_valid(&json!({"source":"username_sha256","type":"blob","value":null})));
}
