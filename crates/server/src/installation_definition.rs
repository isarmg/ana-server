//! Source-bound current installation materials generated at build time.
use crate::{
    installation_plan::{self, ReleaseIdentity},
    platform::schema_identity::SchemaIdentity,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
fn data_path_spec() -> serde_json::Value {
    serde_json::json!({"base":"config","value":"/data_dir","fallback":null,"suffix":"","encoding":"path"})
}
fn storage_path_spec() -> serde_json::Value {
    let mut fallback = data_path_spec();
    fallback["suffix"] = serde_json::json!("media");
    serde_json::json!({"base":"config","value":"/storage_dir","fallback":fallback,"suffix":"","encoding":"path"})
}
const PRODUCT: &str = crate::database_definition::APPLICATION;
fn root_path(value: &str) -> Value {
    json!({"base":"root","value":value,"fallback":null,"suffix":"","encoding":"path"})
}
fn data_file(value: &str) -> Value {
    let mut path = data_path_spec();
    path["suffix"] = json!(value);
    path
}
fn asset(directory: &Path, name: &str, bytes: &[u8]) -> Value {
    std::fs::write(directory.join(name), bytes).expect("write current contract asset");
    json!({"path":format!("share/contracts/{name}"),"sha256":hex::encode(Sha256::digest(bytes))})
}
pub(crate) fn emit(
    destination: &Path,
    identity: &ReleaseIdentity,
    schema: &SchemaIdentity,
    ddl: &str,
) {
    let directory = destination.join("contracts");
    std::fs::create_dir_all(&directory).expect("create current materials directory");
    let definitions = installation_plan::definitions().expect("current credential fixtures");
    let mut material = json!({
       "contract_version":2,
       "identity":identity,
       "schema_identity":schema,
       "credentials":installation_plan::credentials(&definitions["administrator"]),
       "authority_sources":authority_sources(identity.source_revision),
    });
    let mut database = installation_plan::database();
    database["name"] = json!(PRODUCT);
    database["path"] = data_file(&format!("{PRODUCT}.sqlite3"));
    database["ddl"] = asset(&directory, "current-schema.sql", ddl.as_bytes());

    material["databases"] = json!([database]);
    let state = data_path_spec();
    let instance = data_file(".state-instance.lock");
    let database_lock = data_file(".ana-server.sqlite3.ana-server.lock");
    let storage = storage_path_spec();
    let mut storage_lock = storage.clone();
    storage_lock["encoding"] = json!("sibling-lock");
    storage_lock["suffix"] = json!(".ana-server.lock");
    let mut uploads = storage.clone();
    uploads["suffix"] = json!("uploads");
    let mut blobs = storage.clone();
    blobs["suffix"] = json!("blobs");
    material["resources"] = json!({"state_paths":[state,storage,root_path("config")],"writable_paths":[state,storage,storage_lock,root_path("logs"),root_path("run")],"readonly_paths":[root_path("config/config.json")],"shared_paths":[],"business_paths":[storage],"business_directories":[uploads,blobs],"config_write_paths":[],"private_directories":[state,root_path("logs"),root_path("run")],"runtime_locks":[{"path":instance,"kind":"file"},{"path":database_lock,"kind":"file"},{"path":storage_lock,"kind":"file"}]});
    material["writers"] = json!([{"role":"server","service":format!("{PRODUCT}.service"),"configuration_paths":[root_path("config/config.json")]}]);
    asset(
        &directory,
        "install.json",
        &serde_json::to_vec(&material).unwrap(),
    );
}

/// Bind the sources which actually define the checked release. Include paths
/// are also Cargo inputs: a changed SQL file invalidates the build script.
fn authority_sources(revision: &str) -> Vec<Value> {
    macro_rules! assets {
        ($($path:literal),* $(,)?) => {
            vec![$({
                let bytes=include_bytes!(concat!("../../../",$path));
                json!({"path":$path,"sha256":hex::encode(Sha256::digest(bytes)),"generator":format!("{PRODUCT}/crates/server/build.rs@{revision}")})
            }),*]
        }
    }
    assets!(
        "crates/server/build.rs",
        "crates/server/src/config_definition.rs",
        "crates/server/src/database_definition.rs",
        "crates/server/src/installation_definition.rs",
        "crates/server/src/installation_plan.rs",
        "crates/server/src/admin_policy.rs",
        "crates/server/src/platform/admin_auth/mod.rs",
        "crates/server/src/platform/admin_sqlite/definition.rs",
        "crates/server/src/platform/admin_sqlite/installation_contract.rs",
        "crates/server/src/platform/schema_identity/mod.rs",
        "crates/server/src/platform/schema_identity/fixtures/schema-fingerprint-v1.json",
        "crates/server/src/platform/platform_db/definition.rs",
        "schema/generated/current_schema.sql",
        "crates/server/src/platform/schemas/platform/v1.sql",
        "crates/server/src/platform/schemas/admin/persistent-v1.sql",
        "schema/product.sql",
    )
}
