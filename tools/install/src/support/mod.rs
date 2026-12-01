//! Linux installation safeguards and release identity validation.

pub(super) mod contracts;
pub(super) mod fs_safety;
#[path = "../../../../crates/server/src/platform/schema_identity/mod.rs"]
#[allow(
    dead_code,
    reason = "The server also uses this module to export its installation contract."
)]
pub(super) mod schema_identity;
pub(super) mod secret;
pub(super) mod sqlite;
