//! The build script uses the current server definitions and asset reader directly.
//! Keep SQLite, HTTP serving and other runtime-only modules out of its module tree.
#![allow(dead_code, unused_imports)]

#[path = "src/platform/admin_auth/mod.rs"]
pub(crate) mod admin_auth;
#[path = "src/platform/admin_sqlite/definition.rs"]
pub(crate) mod admin_sqlite;
#[path = "src/platform/fs_safety/mod.rs"]
pub(crate) mod fs_safety;
#[path = "src/platform/platform_db/definition.rs"]
pub(crate) mod platform_db;
#[path = "src/platform/schema_identity/mod.rs"]
pub(crate) mod schema_identity;
#[path = "src/platform/web_assets/mod.rs"]
pub(crate) mod web_assets;
#[path = "src/platform/web_assets/build.rs"]
pub(crate) mod web_assets_build;
