//! Database definitions shared by installation generation and runtime validation.

#[path = "installation_contract.rs"]
mod installation_contract;
pub use installation_contract::installation_contract;

pub const ADMIN_PERSISTENT_DDL: &str = include_str!("../schemas/admin/persistent-v1.sql");
pub const ADMINISTRATOR_INSERT_SQL: &str = "INSERT INTO _common_administrators(administrator_id, username, password_hash, active, session_version, created_at_micros, updated_at_micros, last_login_at_micros) VALUES(?, ?, ?, ?, ?, ?, ?, ?)";
pub const ADMINISTRATOR_PASSWORD_RESET_SQL: &str = "UPDATE _common_administrators SET password_hash=?, session_version=session_version+1, updated_at_micros=? WHERE administrator_id=?";
pub const ADMINISTRATOR_SESSIONS_REVOKE_SQL: &str = "UPDATE _common_admin_sessions SET revoked_at_micros=? WHERE administrator_id=? AND revoked_at_micros IS NULL";
pub const SECURITY_AUDIT_INSERT_SQL: &str = "INSERT INTO _common_security_audit_events(event_id, action, outcome, actor_administrator_id, subject_digest, request_id, detail_json, occurred_at_micros) VALUES(?, ?, ?, ?, ?, ?, ?, ?)";
pub const ADMINISTRATORS_QUERY_SQL: &str = "SELECT administrator_id, username, password_hash, active, session_version, created_at_micros, updated_at_micros, last_login_at_micros FROM _common_administrators ORDER BY administrator_id LIMIT 2";
pub const ADMIN_SESSIONS_QUERY_SQL: &str = "SELECT session_id, administrator_id, token_hash, csrf_hash, administrator_session_version, created_at_micros, last_seen_at_micros, idle_expires_at_micros, absolute_expires_at_micros, revoked_at_micros FROM _common_admin_sessions";
