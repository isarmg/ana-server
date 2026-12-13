mod account_login;
mod admin;
mod admin_policy;
mod api_access;
mod audit;
mod auth;
pub mod config;
mod config_definition;
mod database;
mod database_definition;
mod error;
#[cfg(test)]
mod installation_plan;
mod library;
mod login_admission;
mod media_delivery;
mod metrics;
#[doc(hidden)]
pub mod platform;
mod rooted_fs;
mod routes;
mod runtime_lock;
mod runtime_validation;
mod startup;
mod storage;
mod upload_commit;
mod upload_records;
mod web_assets;

#[cfg(test)]
extern crate self as ana_server;
#[cfg(test)]
mod database_tests;

pub use startup::serve;

#[cfg(test)]
#[path = "../tests/support/administrator.rs"]
mod test_support;
