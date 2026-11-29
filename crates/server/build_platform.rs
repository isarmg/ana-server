//! The build script uses the current server definitions and asset reader directly.
//! Keep SQLite, HTTP serving and other runtime-only modules out of its module tree.
#![allow(dead_code, unused_imports)]

#[path = "src/platform/admin_auth/mod.rs"]
pub(crate) mod admin_auth;
#[path = "src/platform/admin_core/mod.rs"]
pub(crate) mod admin_core;
#[path = "src/platform/admin_sqlite/definition.rs"]
pub(crate) mod admin_sqlite;
#[path = "src/platform/config/mod.rs"]
pub(crate) mod config;
#[path = "src/platform/configuration_contract.rs"]
pub(crate) mod configuration_contract;
#[path = "src/platform/contracts/mod.rs"]
pub(crate) mod contracts;
#[path = "src/platform/error/mod.rs"]
pub(crate) mod error;
#[path = "src/platform/fs_safety/mod.rs"]
pub(crate) mod fs_safety;
#[path = "src/platform/installation_material.rs"]
pub(crate) mod installation_material;
#[path = "src/platform/platform_db/definition.rs"]
pub(crate) mod platform_db;
#[path = "src/platform/schema_identity/mod.rs"]
pub(crate) mod schema_identity;
#[path = "src/platform/secret_envelope/definition.rs"]
pub(crate) mod secret_envelope;
#[path = "src/platform/server_layout.rs"]
pub(crate) mod server_layout;
#[path = "src/platform/state_file/mod.rs"]
pub(crate) mod state_file;
#[path = "src/platform/web_assets/mod.rs"]
pub(crate) mod web_assets;
#[path = "src/platform/web_assets/build.rs"]
pub(crate) mod web_assets_build;
