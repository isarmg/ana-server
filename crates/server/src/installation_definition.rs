//! Source-bound current installation materials generated at build time.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use xcss::contracts::{ReleaseIdentity, SchemaIdentity};
const PRODUCT: &str = crate::database_definition::APPLICATION;
fn root_path(value: &str) -> Value {
    json!({"base":"root","value":value,"fallback":null,"suffix":"","encoding":"path"})
}
fn data_file(value: &str) -> Value {
    let mut path = crate::config_definition::data_path_spec();
    path["suffix"] = json!(value);
    path
}
fn asset(directory: &Path, name: &str, bytes: &[u8]) -> Value {
    std::fs::write(directory.join(name), bytes).expect("write current contract asset");
    json!({"path":format!("share/contracts/{name}"),"sha256":hex::encode(Sha256::digest(bytes))})
}
fn relocate(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some(suffix) = text.strip_prefix(&format!("/opt/isarmg/{PRODUCT}/")) {
                *text = format!("$ROOT/{suffix}")
            }
        }
        Value::Object(values) => values.values_mut().for_each(relocate),
        Value::Array(values) => values.iter_mut().for_each(relocate),
        _ => {}
    }
}
fn expand(value: &mut Value, root: &str) {
    match value {
        Value::String(text) => {
            if text.starts_with("$ROOT/") {
                *text = text.replacen("$ROOT", root, 1)
            }
        }
        Value::Object(values) => values.values_mut().for_each(|v| expand(v, root)),
        Value::Array(values) => values.iter_mut().for_each(|v| expand(v, root)),
        _ => {}
    }
}
fn config_cases(defaults: &Value) -> Vec<Value> {
    let mut cases = vec![
        json!({"name":"current-defaults","value":defaults,"valid":true}),
        json!({"name":"omitted-fields-current-defaults","value":{},"valid":true}),
    ];
    for (name, field, value, valid) in [
        (
            "unknown-property",
            "removed_timezone",
            json!("local"),
            false,
        ),
        ("unknown-log-level", "log_level", json!("invalid"), false),
        ("invalid-bind", "bind", json!("invalid"), false),
        (
            "invalid-administrator-http",
            "administrator_http",
            json!("true"),
            false,
        ),
        ("data-required", "data_dir", Value::Null, false),
        ("relative-state", "data_dir", json!("relative"), false),
        (
            "protected-state",
            "data_dir",
            json!("$ROOT/maintenance/private"),
            false,
        ),
        (
            "bound-release-web",
            "development_web_dir",
            json!("$ROOT/external-web"),
            false,
        ),
        (
            "part-exceeds-bound",
            "max_part_bytes",
            json!(crate::config_definition::MAXIMUM_PART_BYTES + 1),
            false,
        ),
        (
            "per-instance-exceeds-global",
            "upload_per_instance_concurrency",
            json!(17),
            false,
        ),
        (
            "valid-business-subtree",
            "storage_dir",
            json!("$ROOT/state/media/archive"),
            true,
        ),
        (
            "business-exposes-database",
            "storage_dir",
            json!("$ROOT/state/ana-server.sqlite3.private"),
            false,
        ),
    ] {
        let mut value_case = defaults.clone();
        value_case[field] = value;
        cases.push(json!({"name":name,"value":value_case,"valid":valid}));
    }
    let mut development = defaults.clone();
    development["development"] = json!(true);
    development["bind"] = json!("0.0.0.0:8080");
    cases.push(json!({"name":"development-loopback-required","value":development,"valid":false}));
    let mut wireguard = defaults.clone();
    wireguard["bind"] = json!("10.112.0.1:8080");
    cases.push(json!({"name":"wireguard-administrator-http","value":wireguard,"valid":true}));
    cases.push(json!({"name":"legacy-administrator-http","value":{"administrator_http":false},"valid":true}));

    for case in &cases {
        let mut value = defaults.clone();
        for (key, setting) in case["value"].as_object().unwrap() {
            value[key] = setting.clone();
        }
        expand(&mut value, "/installation-vector");
        let valid = serde_json::from_value::<crate::config_definition::Settings>(value)
            .ok()
            .is_some_and(|settings| {
                crate::config_definition::validate(
                    &settings,
                    Path::new("/installation-vector"),
                    true,
                    xcss::config::ConfigSource::File,
                )
                .is_ok()
            });
        assert_eq!(
            valid,
            case["valid"].as_bool().unwrap(),
            "runtime configuration contradicts installation vector {}",
            case["name"]
        );
    }
    cases
}
pub(crate) fn emit(
    destination: &Path,
    identity: &ReleaseIdentity,
    schema: &SchemaIdentity,
    ddl: &str,
) {
    let directory = destination.join("contracts");
    std::fs::create_dir_all(&directory).expect("create current materials directory");
    let mut material =
        xcss::installation_material::common(identity, schema, Some("server-control-plane"))
            .expect("public installation authority");
    let definitions = material
        .as_object_mut()
        .unwrap()
        .remove("definitions")
        .unwrap();
    asset(
        &directory,
        "common-definitions.json",
        &serde_json::to_vec(&definitions).unwrap(),
    );
    let mut database = material
        .as_object_mut()
        .unwrap()
        .remove("database")
        .unwrap();
    database["name"] = json!(PRODUCT);
    database["path"] = data_file(&format!("{PRODUCT}.sqlite3"));
    database["ddl"] = asset(&directory, "current-schema.sql", ddl.as_bytes());

    material["databases"] = json!([database]);
    let mut config = xcss::configuration_contract::generate::<crate::config_definition::Settings>()
        .expect("current owned configuration data");
    config["schema"].as_object_mut().unwrap().remove("required");
    relocate(&mut config["defaults"]);
    config["data_dir"] = crate::config_definition::data_path_spec();
    config["bind_pointer"] = json!("/bind");
    config["rules"] = crate::config_definition::current_rules(true);
    config["cases"] = json!(config_cases(&config["defaults"]));
    material["config"] = config;
    material["secrets"] = json!([]);
    let state = crate::config_definition::data_path_spec();
    let instance = data_file(".state-instance.lock");
    let database_lock = data_file(".ana-server.sqlite3.ana-server.lock");
    let storage = crate::config_definition::storage_path_spec();
    let mut storage_lock = storage.clone();
    storage_lock["encoding"] = json!("sibling-lock");
    storage_lock["suffix"] = json!(".ana-server.lock");
    let mut uploads = storage.clone();
    uploads["suffix"] = json!("uploads");
    let mut blobs = storage.clone();
    blobs["suffix"] = json!("blobs");
    material["resources"] = json!({"state_paths":[state,storage,root_path("config")],"writable_paths":[state,storage,storage_lock,root_path("logs"),root_path("run")],"readonly_paths":[root_path("config/config.json")],"shared_paths":[],"business_paths":[storage],"business_directories":[uploads,blobs],"config_write_paths":[],"private_directories":[state,root_path("logs"),root_path("run")],"runtime_locks":[{"path":instance,"kind":"file"},{"path":database_lock,"kind":"file"},{"path":storage_lock,"kind":"file"}]});
    material["writers"] = json!([{"role":"server","service":format!("{PRODUCT}.service"),"configuration_paths":[root_path("config/config.json")]}]);
    material["media"] = Value::Null;
    for (path, bytes) in [
        (
            "crates/server/src/database_definition.rs",
            include_bytes!("database_definition.rs").as_slice(),
        ),
        (
            "crates/server/src/config_definition.rs",
            include_bytes!("config_definition.rs").as_slice(),
        ),
        (
            "crates/server/src/installation_definition.rs",
            include_bytes!("installation_definition.rs").as_slice(),
        ),
        (
            "schema/product.sql",
            include_bytes!("../../../schema/product.sql").as_slice(),
        ),
    ] {
        material["authority_sources"].as_array_mut().unwrap().push(json!({"path":path,"sha256":hex::encode(Sha256::digest(bytes)),"generator":format!("{PRODUCT}/crates/server/build.rs@{}",identity.source_revision)}));
    }
    asset(
        &directory,
        "install.json",
        &serde_json::to_vec(&material).unwrap(),
    );
}
