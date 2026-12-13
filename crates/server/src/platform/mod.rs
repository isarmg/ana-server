//! Ana HTTP, persistence and local system adapters. See ORIGIN.md for derived components.

pub mod admin_auth;
pub(crate) mod admin_axum;
pub mod admin_core;
pub mod admin_sqlite;
pub mod contracts;
pub mod error;
pub(crate) mod fs_safety;
pub(crate) mod log;
pub mod platform_db;
pub mod schema_identity;
pub(crate) mod server_http;
pub(crate) mod server_runtime;
pub mod sqlite;
pub(crate) mod state_file;
#[cfg(test)]
mod testkit;
pub(crate) mod web_assets;
