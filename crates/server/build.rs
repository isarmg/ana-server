#[path = "src/admin_policy.rs"]
#[allow(dead_code)]
mod admin_policy;
#[path = "src/database_definition.rs"]
mod database_definition;
#[path = "src/installation_definition.rs"]
mod installation_definition;
#[path = "src/installation_plan.rs"]
mod installation_plan;
#[path = "build_platform.rs"]
mod platform;
use std::{env, path::PathBuf};

use installation_plan::SERVER_TARGET;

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
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build output"));
    let release = std::env::var_os("ANA_SERVER_BUILD_METADATA_DIR").map(PathBuf::from);
    let destination = release
        .as_ref()
        .map_or_else(|| output.join("native-material"), PathBuf::clone);
    if release.is_some() {
        assert!(
            destination.is_absolute() && destination.is_dir(),
            "explicit metadata destination must exist and be absolute"
        );
        assert_ne!(
            revision, "unbound",
            "release metadata requires a source-bound build"
        );
    } else {
        std::fs::create_dir_all(&destination).expect("create native material directory");
    }
    let revision = if revision == "unbound" {
        "0000000000000000000000000000000000000000"
    } else {
        revision
    };
    let plan = installation_plan::Release::new(revision, env!("CARGO_PKG_VERSION"))
        .expect("valid Ana release identity");
    for (name, bytes) in [
        (
            "ana-server-identity.json",
            serde_json::to_vec(&plan.identity).unwrap(),
        ),
        (
            "ana-server-schema.json",
            serde_json::to_vec(&plan.schema).unwrap(),
        ),
        ("ana-server-state-contract.json", plan.state),
    ] {
        std::fs::write(destination.join(name), bytes).expect("write Ana release metadata");
    }
    if release.is_some() {
        let generated = output.join("ana-server-web-assets.rs.manifest.json");
        std::fs::copy(generated, destination.join("ana-server-web-assets.json"))
            .expect("copy exact embedded Web manifest");
    }
    installation_definition::emit(
        &destination,
        &plan.identity,
        &plan.schema,
        include_str!("../../schema/generated/current_schema.sql"),
    );
    use sha2::{Digest, Sha256};
    let lifecycle = std::fs::read(destination.join("contracts/install.json"))
        .expect("read the exact emitted Ana installation contract");
    std::fs::write(output.join("ana-native-install.json"), &lifecycle)
        .expect("embed the exact Ana lifecycle contract");
    println!(
        "cargo:rustc-env=ANA_SERVER_INSTALL_CONTRACT_SHA256={}",
        hex::encode(Sha256::digest(lifecycle)),
    );
}
