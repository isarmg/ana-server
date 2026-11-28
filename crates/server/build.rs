#[path = "src/config_definition.rs"]
mod config_definition;
#[path = "src/database_definition.rs"]
mod database_definition;
#[path = "src/installation_definition.rs"]
mod installation_definition;
use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=ANA_SERVER_BUILD_METADATA_DIR");
    println!("cargo:rerun-if-env-changed=XCSS_WEB_DIST");
    println!("cargo:rerun-if-env-changed=ANA_SERVER_SOURCE_REVISION");
    let target = env::var("TARGET").expect("Cargo provides TARGET to build scripts");
    let revision = env::var("ANA_SERVER_SOURCE_REVISION").unwrap_or_else(|_| "unbound".to_owned());
    if revision != "unbound"
        && (revision.len() != 40
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    {
        panic!("ANA_SERVER_SOURCE_REVISION must be 40 lowercase hexadecimal characters");
    }
    if target != "x86_64-unknown-linux-gnu" {
        panic!("all ana-server server builds require x86_64-unknown-linux-gnu");
    }
    println!("cargo:rustc-env=ANA_SERVER_SOURCE_REVISION={revision}");
    println!("cargo:rustc-env=ANA_SERVER_BUILD_TARGET={target}");
    let source = include_str!("../server-foundation/IMPORT_REVISION").trim();
    assert!(
        source.len() == 40
            && source
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "the local XCSS import requires a full lowercase Git revision for provenance",
    );
    println!("cargo:rustc-env=XCSS_REVISION={source}");
    println!("cargo:rerun-if-changed=../server-foundation/IMPORT_REVISION");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let web_root = env::var_os("XCSS_WEB_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.parent()
                .and_then(|directory| directory.parent())
                .expect("server crate within workspace")
                .join("web/dist")
        });
    xcss::web_assets::build::generate(&web_root).expect("build current embedded Web assets");
    emit_installation_metadata();
}

fn emit_installation_metadata() {
    use sha2::{Digest, Sha256};
    use xcss::contracts::{StateContract, StateResource, StateResourceKind, StateSchemaIdentity};
    let Some(destination) = std::env::var_os("ANA_SERVER_BUILD_METADATA_DIR") else {
        return;
    };
    let destination = std::path::PathBuf::from(destination);
    assert!(
        destination.is_absolute() && destination.is_dir(),
        "explicit metadata destination must exist and be absolute"
    );
    let revision = std::env::var("ANA_SERVER_SOURCE_REVISION")
        .expect("release metadata requires a source-bound build");
    let hash = database_definition::SCHEMA_SHA256;
    let schema = xcss::contracts::SchemaIdentity::new(
        database_definition::APPLICATION,
        database_definition::SCHEMA_APPLICATION_VERSION,
        u64::try_from(database_definition::SCHEMA_REVISION)
            .expect("schema revision is non-negative"),
        hash,
    )
    .expect("schema identity");
    let contract = StateContract {
        contract_version: xcss::contracts::STATE_CONTRACT_VERSION,
        application: database_definition::APPLICATION.into(),
        application_version: std::env::var("CARGO_PKG_VERSION").unwrap(),
        source_revision: revision.clone(),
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
    let digest = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let identity = xcss::contracts::ReleaseIdentity {
        product: database_definition::APPLICATION.into(),
        version: std::env::var("CARGO_PKG_VERSION").unwrap(),
        source_revision: revision,
        target: xcss::server_target::SERVER_TARGET_TRIPLE.into(),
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
        .join("xcss-web-assets.rs.manifest.json");
    std::fs::copy(generated, destination.join("ana-server-web-assets.json"))
        .expect("copy exact embedded Web manifest");
    installation_definition::emit(
        &destination,
        &identity,
        &schema,
        include_str!("../../schema/generated/current_schema.sql"),
    );
}
