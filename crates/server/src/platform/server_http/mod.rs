//! HTTP request contracts and service identification shared by the API routes.

mod extractors;
#[cfg(test)]
pub use extractors::request_context_middleware;
pub use extractors::{ContractJson, ContractPath, ContractQuery};

mod context;
pub(crate) use context::request_service;
