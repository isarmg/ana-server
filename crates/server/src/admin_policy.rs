//! Persistent Ana login, session and audit policy, shared with the installation plan.
use std::time::Duration;
pub const POLICY_REVISION: u32 = 2;
pub const SESSION_IDLE_MICROS: u64 = 30 * 60 * 1_000_000;
pub const SESSION_ABSOLUTE_MICROS: u64 = 12 * 60 * 60 * 1_000_000;
pub const SESSIONS_PER_ADMINISTRATOR: usize = 32;
pub const SESSIONS_GLOBAL: usize = 1_024;
pub const ARGON2_CONCURRENCY: usize = 2;
pub const LOGIN_ATTEMPTS_MAX: u32 = 60;
pub const LOGIN_ATTEMPTS_WINDOW: Duration = Duration::from_secs(60);
pub const LOGIN_ATTEMPTS_SCOPES_MAX: usize = 256;
pub const LOGIN_ATTEMPTS_ERROR_CODE: &str = "auth.login_attempts_exceeded";
pub const ARGON2_ACQUIRE_TIMEOUT_MICROS: u64 = 2 * 1_000_000;
pub const SESSION_LAST_SEEN_WRITE_INTERVAL_MICROS: u64 = 60 * 1_000_000;
pub const DIGEST_BYTES: usize = 32;
pub const IDENTIFIER_MAX_BYTES: usize = 64;
pub const ADMIN_BODY_MAX_BYTES: usize = 16 * 1024;
pub const ADMIN_BODY_TIMEOUT: Duration = Duration::from_secs(10);
pub const ADMIN_BODY_READERS_GLOBAL: usize = 32;
pub const ADMINISTRATORS_REQUIRED: usize = 1;
pub const AUDIT_DETAILS_MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuditOutcome {
    Success,
    Failure,
}

impl AuditOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecurityAction {
    AdministratorCreated,
    AdministratorPasswordChanged,
    AdministratorAccountUpdated,
    AdministratorSessionsRevoked,
    SessionCreated,
    SessionRevoked,
    LoginSucceeded,
}

impl SecurityAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdministratorCreated => "administrator.created",
            Self::AdministratorAccountUpdated => "administrator.account_updated",
            Self::AdministratorPasswordChanged => "administrator.password_changed",
            Self::AdministratorSessionsRevoked => "administrator.sessions_revoked",
            Self::SessionCreated => "session.created",
            Self::SessionRevoked => "session.revoked",
            Self::LoginSucceeded => "login.succeeded",
        }
    }
}
