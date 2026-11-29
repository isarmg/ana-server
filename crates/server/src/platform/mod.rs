//! Shared server mechanisms imported from XCSS. Product routes and state live in the enclosing crate.

pub mod admin_auth;
pub(crate) mod admin_axum;
pub mod admin_core;
pub mod admin_sqlite;
pub(crate) mod config;
pub(crate) mod configuration_contract;
pub mod contracts;
pub mod error;
pub(crate) mod fs_safety;
#[cfg(test)]
mod installation_material;
pub(crate) mod log;
pub mod platform_db;
pub mod schema_identity;
#[cfg(test)]
#[path = "secret_envelope/definition.rs"]
mod secret_envelope;
pub(crate) mod server_http;
pub(crate) mod server_layout;
pub(crate) mod server_runtime;
pub mod sqlite;
pub(crate) mod state_file;
#[cfg(test)]
mod testkit;
pub(crate) mod web_assets;
