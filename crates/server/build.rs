#[path = "src/config_definition.rs"]
mod config_definition;
#[path = "src/database_definition.rs"]
mod database_definition;
#[path = "src/installation_definition.rs"]
mod installation_definition;
#[path = "build_platform.rs"]
mod platform;
use std::{env, path::PathBuf};

const SERVER_TARGET: &str = "x86_64-unknown-linux-gnu";

fn main() {
    println!("cargo:rerun-if-env-changed=ANA_SERVER_BUILD_METADATA_DIR");
    println!("cargo:rerun-if-env-changed=ANA_SERVER_WEB_DIST");
    println!("cargo:rerun-if-env-changed=ANA_SERVER_SOURCE_REVISION");
    let target = env::var("TARGET").expect("Cargo provides TARGET to build scripts");
    let revision = env::var("ANA_SERVER_SOURCE_REVISION").unwrap_or_else(|_| "unbound".to_owned());
    if revision != "unbound" && !git_revision(&revision) {
        panic!("ANA_SERVER_SOURCE_REVISION must be 40 lowercase hexadecimal characters");
    }
    if target != SERVER_TARGET {
        panic!("all ana-server server builds require x86_64-unknown-linux-gnu");
    }
    println!("cargo:rustc-env=ANA_SERVER_SOURCE_REVISION={revision}");
    println!("cargo:rustc-env=ANA_SERVER_BUILD_TARGET={target}");
    let imported_revision = include_str!("src/platform/IMPORT_REVISION").trim();
    assert!(
        git_revision(imported_revision),
        "the local XCSS import requires a full lowercase Git revision for provenance",
    );
    let platform_revision = if revision == "unbound" {
        imported_revision
    } else {
        &revision
    };
    println!("cargo:rustc-env=ANA_SERVER_PLATFORM_REVISION={platform_revision}");
    println!("cargo:rerun-if-changed=src/platform/IMPORT_REVISION");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let web_root = env::var_os("ANA_SERVER_WEB_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.parent()
                .and_then(|directory| directory.parent())
                .expect("server crate within workspace")
                .join("web/dist")
        });
    platform::web_assets_build::generate(&web_root).expect("build current embedded Web assets");
    emit_installation_metadata(&revision);
}

fn git_revision(revision: &str) -> bool {
    revision.len() == 40
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn emit_installation_metadata(revision: &str) {
    use platform::contracts::{
        ReleaseIdentity, STATE_CONTRACT_VERSION, SchemaIdentity, StateContract, StateResource,
        StateResourceKind, StateSchemaIdentity,
    };
    use sha2::{Digest, Sha256};
    let Some(destination) = std::env::var_os("ANA_SERVER_BUILD_METADATA_DIR") else {
        return;
    };
    let destination = std::path::PathBuf::from(destination);
    assert!(
        destination.is_absolute() && destination.is_dir(),
        "explicit metadata destination must exist and be absolute"
    );
    assert_ne!(
        revision, "unbound",
        "release metadata requires a source-bound build"
    );
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let hash = database_definition::SCHEMA_SHA256;
    let schema = SchemaIdentity::new(
        database_definition::APPLICATION,
        database_definition::SCHEMA_APPLICATION_VERSION,
        u64::try_from(database_definition::SCHEMA_REVISION)
            .expect("schema revision is non-negative"),
        hash,
    )
    .expect("schema identity");
    let contract = StateContract {
        contract_version: STATE_CONTRACT_VERSION,
        application: database_definition::APPLICATION.into(),
        application_version: version.clone(),
        source_revision: revision.into(),
        schema: Some(StateSchemaIdentity {
            revision: u64::try_from(database_definition::SCHEMA_REVISION)
                .expect("schema revision is non-negative"),
            sha256: hash.into(),
        }),
        maintenance_locks: vec![".state-instance.lock".into()],
        resources: vec![
            StateResource {
                name: "state".into(),
                kind: StateResourceKind::DataTree,
                required: true,
            },
            StateResource {
                name: "media".into(),
                kind: StateResourceKind::DataTree,
                required: true,
            },
            StateResource {
                name: "config".into(),
                kind: StateResourceKind::Configuration,
                required: true,
            },
        ],
        external_requirements: vec![],
        companion_contracts: vec![],
    };
    contract.validate().expect("current state contract");
    let bytes = serde_json::to_vec(&contract).unwrap();
    let digest = hex::encode(Sha256::digest(&bytes));
    let identity = ReleaseIdentity {
        product: database_definition::APPLICATION.into(),
        version,
        source_revision: revision.into(),
        target: SERVER_TARGET.into(),
        state_contract_sha256: digest,
    };
    identity.validate().expect("release identity");
    std::fs::write(
        destination.join("ana-server-identity.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    std::fs::write(
        destination.join("ana-server-schema.json"),
        serde_json::to_vec(&schema).unwrap(),
    )
    .unwrap();
    std::fs::write(destination.join("ana-server-state-contract.json"), bytes).unwrap();
    let generated = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
        .join("ana-server-web-assets.rs.manifest.json");
    std::fs::copy(generated, destination.join("ana-server-web-assets.json"))
        .expect("copy exact embedded Web manifest");
    installation_definition::emit(
        &destination,
        &identity,
        &schema,
        include_str!("../../schema/generated/current_schema.sql"),
    );
}
