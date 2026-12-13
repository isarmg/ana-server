//! Ana administrator authentication and session rules. SQLite is the only backend.

mod login_attempts;
mod management;
use crate::platform::admin_sqlite::{Error as DatabaseError, SqliteAdministratorStore};
pub use login_attempts::{AuthenticationState, AuthenticationStateError};
pub use management::{AdministratorManagementContext, ManagementError};

use crate::platform::admin_auth::{
    AdministratorOriginMode, require_canonical_administrator_username,
    require_current_password_hash,
};
use std::{
    fmt,
    sync::{Arc, OnceLock},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::Semaphore;

pub use crate::admin_policy::*;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Identifier(String);

impl Identifier {
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        let value = value.into();
        if value.is_empty()
            || value.len() > IDENTIFIER_MAX_BYTES
            || !value.is_ascii()
            || value
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err(Error::InvalidIdentifier);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Identifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct AdministratorRecord {
    pub administrator_id: Identifier,
    pub username: String,
    pub password_hash: String,
    pub active: bool,
    pub session_version: u64,
    pub created_at_micros: u64,
    pub updated_at_micros: u64,
    pub last_login_at_micros: Option<u64>,
}

impl fmt::Debug for AdministratorRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdministratorRecord")
            .field("administrator_id", &self.administrator_id)
            .field("username", &self.username)
            .field("active", &self.active)
            .field("password_hash", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl AdministratorRecord {
    pub fn validate(&self) -> Result<(), Error> {
        require_canonical_administrator_username(&self.username)?;
        require_current_password_hash(&self.password_hash)?;
        require_persistable_time(self.created_at_micros)?;
        require_persistable_time(self.updated_at_micros)?;
        if self.session_version == 0
            || self.updated_at_micros < self.created_at_micros
            || self
                .last_login_at_micros
                .is_some_and(|value| value > i64::MAX as u64)
        {
            return Err(Error::InvalidAdministratorRecord);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRecord {
    pub session_id: Identifier,
    pub administrator_id: Identifier,
    pub token_hash: [u8; DIGEST_BYTES],
    pub csrf_hash: [u8; DIGEST_BYTES],
    pub administrator_session_version: u64,
    pub created_at_micros: u64,
    pub last_seen_at_micros: u64,
    pub idle_expires_at_micros: u64,
    pub absolute_expires_at_micros: u64,
    pub revoked_at_micros: Option<u64>,
}

impl SessionRecord {
    pub fn validate(&self) -> Result<(), Error> {
        for value in [
            self.created_at_micros,
            self.last_seen_at_micros,
            self.idle_expires_at_micros,
            self.absolute_expires_at_micros,
        ] {
            require_persistable_time(value)?;
        }
        if self.administrator_session_version == 0
            || self.last_seen_at_micros < self.created_at_micros
            || self.idle_expires_at_micros <= self.created_at_micros
            || self.absolute_expires_at_micros < self.idle_expires_at_micros
            || self
                .revoked_at_micros
                .is_some_and(|value| value > i64::MAX as u64)
        {
            return Err(Error::InvalidSessionRecord);
        }
        Ok(())
    }

    pub fn status(&self, administrator: &AdministratorRecord, now_micros: u64) -> SessionStatus {
        if self.revoked_at_micros.is_some() {
            SessionStatus::Revoked
        } else if !administrator.active {
            SessionStatus::AdministratorInactive
        } else if self.administrator_session_version != administrator.session_version {
            SessionStatus::AdministratorVersionChanged
        } else if now_micros >= self.absolute_expires_at_micros {
            SessionStatus::AbsoluteExpired
        } else if now_micros >= self.idle_expires_at_micros {
            SessionStatus::IdleExpired
        } else {
            SessionStatus::Active
        }
    }

    pub fn should_write_last_seen(&self, now_micros: u64) -> bool {
        now_micros.saturating_sub(self.last_seen_at_micros)
            >= SESSION_LAST_SEEN_WRITE_INTERVAL_MICROS
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionStatus {
    Active,
    Revoked,
    AdministratorInactive,
    AdministratorVersionChanged,
    IdleExpired,
    AbsoluteExpired,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SecurityAuditEvent {
    pub event_id: Identifier,
    pub action: SecurityAction,
    pub outcome: AuditOutcome,
    pub actor_administrator_id: Option<Identifier>,
    pub subject_digest: Option<[u8; DIGEST_BYTES]>,
    pub request_id: Option<String>,
    pub detail_json: String,
    pub occurred_at_micros: u64,
}

impl SecurityAuditEvent {
    pub fn validate(&self) -> Result<(), Error> {
        require_persistable_time(self.occurred_at_micros)?;
        if self.detail_json.len() > AUDIT_DETAILS_MAX_BYTES {
            return Err(Error::InvalidAuditEvent);
        }
        let detail: serde_json::Value =
            serde_json::from_str(&self.detail_json).map_err(|_| Error::InvalidAuditEvent)?;
        if !detail.is_object()
            || self.request_id.as_ref().is_some_and(|value| {
                crate::platform::contracts::RequestId::new(value.clone()).is_err()
            })
        {
            return Err(Error::InvalidAuditEvent);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginSuccess {
    pub session: SessionRecord,
    pub session_created_event: SecurityAuditEvent,
    pub login_succeeded_event: SecurityAuditEvent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionAndAdministrator {
    pub session: SessionRecord,
    pub administrator: AdministratorRecord,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginContext {
    pub request_id: Option<String>,
    pub now_micros: u64,
}

impl LoginContext {
    pub fn validate(&self) -> Result<(), Error> {
        require_persistable_time(self.now_micros)?;
        if let Some(request_id) = &self.request_id {
            crate::platform::contracts::RequestId::new(request_id.clone())
                .map_err(|_| Error::InvalidRequestId)?;
        }
        Ok(())
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct AuthenticatedSession {
    pub administrator: crate::platform::contracts::AdministratorSession,
    pub session_token: String,
}

impl fmt::Debug for AuthenticatedSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthenticatedSession")
            .field("administrator", &self.administrator)
            .field("session_token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedIdentity {
    pub administrator_id: Identifier,
    pub username: String,
    pub session_id: Identifier,
    pub csrf_hash: [u8; DIGEST_BYTES],
}

/// The login limiter is installation-scoped. CPU slots are process-wide,
/// including password changes performed by an already authenticated user.
#[derive(Debug)]
pub struct AdministratorService {
    store: SqliteAdministratorStore,
    argon2_slots: Arc<Semaphore>,
}

impl AdministratorService {
    pub fn new(store: SqliteAdministratorStore) -> Self {
        static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
        let argon2_slots = SLOTS
            .get_or_init(|| Arc::new(Semaphore::new(ARGON2_CONCURRENCY)))
            .clone();
        Self {
            store,
            argon2_slots,
        }
    }

    pub fn store(&self) -> &SqliteAdministratorStore {
        &self.store
    }

    // A cancelled HTTP request must not make a still-running Argon2 worker
    // invisible to the process budget. The worker, not its waiter, owns the slot.
    async fn credential_job<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ServiceError> {
        let permit = tokio::time::timeout(
            Duration::from_micros(ARGON2_ACQUIRE_TIMEOUT_MICROS),
            self.argon2_slots.clone().acquire_owned(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(ServiceError::AuthenticationBusy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| ServiceError::AuthenticationWorkerFailed)
    }

    async fn verify(&self, candidate: &str, hash: &str) -> Result<bool, ServiceError> {
        let (candidate, hash) = (candidate.to_owned(), hash.to_owned());
        self.credential_job(move || crate::platform::admin_auth::verify_password(&candidate, &hash))
            .await
    }

    pub async fn login(
        &self,
        username_candidate: &str,
        password: &str,
        context: &LoginContext,
    ) -> Result<AuthenticatedSession, ServiceError> {
        context.validate()?;
        self.store
            .authentication_state()
            .await
            .and_then(|state| state.admit_login_attempt())
            .map_err(|error| match error {
                AuthenticationStateError::Unavailable => ServiceError::AuthenticationBusy,
                AuthenticationStateError::LoginAttemptsExceeded {
                    retry_after_seconds,
                } => ServiceError::LoginAttemptsExceeded {
                    retry_after_seconds,
                },
            })?;
        let administrator = if require_canonical_administrator_username(username_candidate).is_ok()
        {
            self.store
                .administrator_by_username(username_candidate)
                .await
                .map_err(ServiceError::Store)?
        } else {
            None
        };
        let encoded = administrator
            .as_ref()
            .map_or(DUMMY_PASSWORD_HASH, |value| value.password_hash.as_str());
        let password_matches = self.verify(password, encoded).await?;
        let Some(administrator) = administrator.filter(|value| value.active && password_matches)
        else {
            return Err(ServiceError::InvalidCredentials);
        };

        let session_token = crate::platform::admin_auth::random_token()?;
        let csrf_token = crate::platform::admin_auth::derive_csrf_token(&session_token)?;
        let idle_expires_at_micros = context
            .now_micros
            .checked_add(SESSION_IDLE_MICROS)
            .ok_or(Error::InvalidTimestamp)?;
        let absolute_expires_at_micros = context
            .now_micros
            .checked_add(SESSION_ABSOLUTE_MICROS)
            .ok_or(Error::InvalidTimestamp)?;
        let session = SessionRecord {
            session_id: Identifier::new(crate::platform::admin_auth::random_token()?)?,
            administrator_id: administrator.administrator_id.clone(),
            token_hash: crate::platform::admin_auth::token_hash(&session_token),
            csrf_hash: crate::platform::admin_auth::token_hash(&csrf_token),
            administrator_session_version: administrator.session_version,
            created_at_micros: context.now_micros,
            last_seen_at_micros: context.now_micros,
            idle_expires_at_micros,
            absolute_expires_at_micros,
            revoked_at_micros: None,
        };
        session.validate()?;
        self.store
            .commit_login_success(LoginSuccess {
                session,
                session_created_event: security_event(
                    SecurityAction::SessionCreated,
                    &administrator,
                    context,
                )?,
                login_succeeded_event: security_event(
                    SecurityAction::LoginSucceeded,
                    &administrator,
                    context,
                )?,
            })
            .await
            .map_err(ServiceError::Store)?;
        Ok(AuthenticatedSession {
            administrator: crate::platform::contracts::AdministratorSession::new(
                administrator.administrator_id.as_str(),
                administrator.username,
                &csrf_token,
            )
            .map_err(ServiceError::Contract)?,
            session_token,
        })
    }

    pub async fn restore_session(
        &self,
        session_token: &str,
        now_micros: u64,
    ) -> Result<AuthenticatedSession, ServiceError> {
        let identity = self.authenticate_session(session_token, now_micros).await?;
        let csrf_token = crate::platform::admin_auth::derive_csrf_token(session_token)?;
        Ok(AuthenticatedSession {
            administrator: crate::platform::contracts::AdministratorSession::new(
                identity.administrator_id.as_str(),
                identity.username,
                &csrf_token,
            )
            .map_err(ServiceError::Contract)?,
            session_token: session_token.to_owned(),
        })
    }

    pub async fn authenticate_session(
        &self,
        session_token: &str,
        now_micros: u64,
    ) -> Result<AuthenticatedIdentity, ServiceError> {
        if !crate::platform::admin_auth::is_token_shape(session_token) {
            return Err(ServiceError::InvalidSession);
        }
        require_persistable_time(now_micros)?;
        let Some(mut found) = self
            .store
            .session_by_token_hash(crate::platform::admin_auth::token_hash(session_token))
            .await
            .map_err(ServiceError::Store)?
        else {
            return Err(ServiceError::InvalidSession);
        };
        if found.session.status(&found.administrator, now_micros) != SessionStatus::Active
            || !crate::platform::admin_auth::token_matches_hash(
                &crate::platform::admin_auth::derive_csrf_token(session_token)?,
                &found.session.csrf_hash,
            )
        {
            return Err(ServiceError::InvalidSession);
        }
        if found.session.should_write_last_seen(now_micros) {
            let idle_expires = now_micros
                .checked_add(SESSION_IDLE_MICROS)
                .ok_or(Error::InvalidTimestamp)?
                .min(found.session.absolute_expires_at_micros);
            let updated = self
                .store
                .touch_session(
                    &found.session.session_id,
                    found.session.csrf_hash,
                    now_micros,
                    idle_expires,
                )
                .await
                .map_err(ServiceError::Store)?;
            if !updated {
                // Recheck the current session after an activity update race instead of
                // treating a failed activity write as proof of logout.
                found = self
                    .store
                    .session_by_token_hash(crate::platform::admin_auth::token_hash(session_token))
                    .await
                    .map_err(ServiceError::Store)?
                    .ok_or(ServiceError::InvalidSession)?;
                if found.session.status(&found.administrator, now_micros) != SessionStatus::Active
                    || !crate::platform::admin_auth::token_matches_hash(
                        &crate::platform::admin_auth::derive_csrf_token(session_token)?,
                        &found.session.csrf_hash,
                    )
                {
                    return Err(ServiceError::InvalidSession);
                }
            }
        }
        Ok(AuthenticatedIdentity {
            administrator_id: found.administrator.administrator_id,
            username: found.administrator.username,
            session_id: found.session.session_id,
            csrf_hash: found.session.csrf_hash,
        })
    }

    pub async fn logout(
        &self,
        session_token: &str,
        now_micros: u64,
        request_id: Option<String>,
    ) -> Result<(), ServiceError> {
        if !crate::platform::admin_auth::is_token_shape(session_token) {
            return Err(ServiceError::InvalidSession);
        }
        require_persistable_time(now_micros)?;
        let Some(found) = self
            .store
            .session_by_token_hash(crate::platform::admin_auth::token_hash(session_token))
            .await
            .map_err(ServiceError::Store)?
        else {
            return Err(ServiceError::InvalidSession);
        };
        if found.session.status(&found.administrator, now_micros) != SessionStatus::Active
            || !crate::platform::admin_auth::token_matches_hash(
                &crate::platform::admin_auth::derive_csrf_token(session_token)?,
                &found.session.csrf_hash,
            )
        {
            return Err(ServiceError::InvalidSession);
        }
        self.store
            .revoke_session(
                &found.session.session_id,
                now_micros,
                SecurityAuditEvent {
                    event_id: Identifier::new(crate::platform::admin_auth::random_token()?)?,
                    action: SecurityAction::SessionRevoked,
                    outcome: AuditOutcome::Success,
                    actor_administrator_id: Some(found.administrator.administrator_id),
                    subject_digest: Some(crate::platform::admin_auth::token_hash(
                        &found.administrator.username,
                    )),
                    request_id,
                    detail_json: "{}".into(),
                    occurred_at_micros: now_micros,
                },
            )
            .await
            .map_err(ServiceError::Store)
    }

    pub async fn require_csrf(
        &self,
        session_token: &str,
        csrf_header_values: &[Vec<u8>],
        now_micros: u64,
    ) -> Result<(), ServiceError> {
        if !crate::platform::admin_auth::is_token_shape(session_token) {
            return Err(ServiceError::InvalidSession);
        }
        let Some(found) = self
            .store
            .session_by_token_hash(crate::platform::admin_auth::token_hash(session_token))
            .await
            .map_err(ServiceError::Store)?
        else {
            return Err(ServiceError::InvalidSession);
        };
        if found.session.status(&found.administrator, now_micros) != SessionStatus::Active
            || !crate::platform::admin_auth::token_matches_hash(
                &crate::platform::admin_auth::derive_csrf_token(session_token)?,
                &found.session.csrf_hash,
            )
        {
            return Err(ServiceError::InvalidSession);
        }
        crate::platform::admin_auth::require_csrf_token_matches_hash(
            csrf_header_values,
            &found.session.csrf_hash,
        )
        .map_err(ServiceError::Authentication)
    }
}

const DUMMY_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$5ZQ3RjSgS3eazD2qv8ZO2Cm50ONQ2RplT/MMLbScSMU";

fn security_event(
    action: SecurityAction,
    administrator: &AdministratorRecord,
    context: &LoginContext,
) -> Result<SecurityAuditEvent, Error> {
    Ok(SecurityAuditEvent {
        event_id: Identifier::new(crate::platform::admin_auth::random_token()?)?,
        action,
        outcome: AuditOutcome::Success,
        actor_administrator_id: Some(administrator.administrator_id.clone()),
        subject_digest: Some(crate::platform::admin_auth::token_hash(
            &administrator.username,
        )),
        request_id: context.request_id.clone(),
        detail_json: "{}".into(),
        occurred_at_micros: context.now_micros,
    })
}

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("administrator credentials are invalid")]
    InvalidCredentials,
    #[error("administrator login attempts exceeded; retry after {retry_after_seconds} seconds")]
    LoginAttemptsExceeded { retry_after_seconds: u64 },
    #[error("password verification capacity is temporarily exhausted")]
    AuthenticationBusy,
    #[error("password verification worker exited unexpectedly")]
    AuthenticationWorkerFailed,
    #[error("administrator session is invalid or expired")]
    InvalidSession,
    #[error(transparent)]
    Policy(#[from] Error),
    #[error("administrator store failed: {0}")]
    Store(DatabaseError),
    #[error("administrator response contract failed: {0}")]
    Contract(crate::platform::contracts::ValidationError),
    #[error("authentication primitive failed: {0}")]
    Authentication(#[from] crate::platform::admin_auth::Error),
}

/// Names already persisted by Ana browsers. The scheme-specific namespace
/// prevents a cleartext session from displacing a proxy's secure cookie.
pub const fn session_cookie_name(mode: AdministratorOriginMode) -> &'static str {
    match mode {
        AdministratorOriginMode::ProductionHttps => "__Host-admin-ana-server-session",
        AdministratorOriginMode::PrivateNetworkHttp => "admin-http-ana-server-session",
        AdministratorOriginMode::LoopbackDevelopmentHttp => "admin-ana-server-session",
    }
}

pub fn session_set_cookie(mode: AdministratorOriginMode, token: &str) -> Result<String, Error> {
    if !crate::platform::admin_auth::is_token_shape(token) {
        return Err(Error::InvalidSessionToken);
    }
    Ok(format!(
        "{}={token}{}",
        session_cookie_name(mode),
        session_cookie_attributes(mode)
    ))
}

pub fn session_clear_cookie(mode: AdministratorOriginMode) -> String {
    format!(
        "{}={}; Max-Age=0",
        session_cookie_name(mode),
        session_cookie_attributes(mode)
    )
}

fn session_cookie_attributes(mode: AdministratorOriginMode) -> &'static str {
    match mode {
        AdministratorOriginMode::ProductionHttps => "; Path=/; HttpOnly; Secure; SameSite=Strict",
        AdministratorOriginMode::PrivateNetworkHttp
        | AdministratorOriginMode::LoopbackDevelopmentHttp => "; Path=/; HttpOnly; SameSite=Strict",
    }
}

fn require_persistable_time(value: u64) -> Result<(), Error> {
    if value <= i64::MAX as u64 {
        Ok(())
    } else {
        Err(Error::InvalidTimestamp)
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum Error {
    #[error("identifier must be 1 to 64 visible non-whitespace ASCII bytes")]
    InvalidIdentifier,
    #[error("session token is not a canonical Ana session token")]
    InvalidSessionToken,
    #[error("timestamp does not fit the persisted signed 64-bit representation")]
    InvalidTimestamp,
    #[error("administrator record violates current policy")]
    InvalidAdministratorRecord,
    #[error("session record violates current policy")]
    InvalidSessionRecord,
    #[error("security audit event violates current policy")]
    InvalidAuditEvent,
    #[error("request ID is invalid")]
    InvalidRequestId,
    #[error(transparent)]
    Authentication(#[from] crate::platform::admin_auth::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_exposes_password_hashes_or_session_secrets() {
        let record = AdministratorRecord {
            administrator_id: Identifier::new("admin-1").unwrap(),
            username: "admin@example.test".into(),
            password_hash: "DO_NOT_LOG_PASSWORD_HASH".into(),
            active: true,
            session_version: 1,
            created_at_micros: 1,
            updated_at_micros: 1,
            last_login_at_micros: None,
        };
        assert!(!format!("{record:?}").contains("DO_NOT_LOG_PASSWORD_HASH"));
        let csrf = "A".repeat(43);
        let token = format!("{}E", "B".repeat(42));
        let authenticated = AuthenticatedSession {
            administrator: crate::platform::contracts::AdministratorSession::new(
                "admin-1",
                "admin@example.test",
                &csrf,
            )
            .unwrap(),
            session_token: token.clone(),
        };
        let debug = format!("{authenticated:?}");
        assert!(!debug.contains(&csrf));
        assert!(!debug.contains(&token));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn policy_and_cookie_contract_are_fixed() {
        assert_eq!(SESSION_IDLE_MICROS, 1_800_000_000);
        assert_eq!(SESSIONS_GLOBAL, 1_024);
        let token = "A".repeat(43);
        for (mode, name, secure) in [
            (
                AdministratorOriginMode::ProductionHttps,
                "__Host-admin-ana-server-session",
                true,
            ),
            (
                AdministratorOriginMode::PrivateNetworkHttp,
                "admin-http-ana-server-session",
                false,
            ),
            (
                AdministratorOriginMode::LoopbackDevelopmentHttp,
                "admin-ana-server-session",
                false,
            ),
        ] {
            let attributes = if secure {
                "; Path=/; HttpOnly; Secure; SameSite=Strict"
            } else {
                "; Path=/; HttpOnly; SameSite=Strict"
            };
            assert_eq!(
                session_set_cookie(mode, &token).unwrap(),
                format!("{name}={token}{attributes}")
            );
            assert_eq!(
                session_clear_cookie(mode),
                format!("{name}={attributes}; Max-Age=0")
            );
            assert!(session_set_cookie(mode, "short").is_err());
        }
    }

    #[tokio::test]
    async fn cancelling_a_login_waiter_does_not_release_worker_capacity() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let slots = Arc::new(Semaphore::new(1));
        let service = AdministratorService {
            store: SqliteAdministratorStore::new(pool),
            argon2_slots: slots.clone(),
        };
        let (started, entered) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let waiter = tokio::spawn(async move {
            service
                .credential_job(move || {
                    started.send(()).unwrap();
                    wait.recv().unwrap()
                })
                .await
        });
        entered.await.unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert_eq!(slots.available_permits(), 0);
        release.send(()).unwrap();
        let permit = tokio::time::timeout(Duration::from_secs(2), slots.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);
    }

    #[tokio::test]
    async fn independent_installations_share_cpu_budget_but_not_attempt_counts() {
        let first = AdministratorService::new(
            crate::platform::testkit::administrator_fixture(
                "admin@example.test",
                "correct-horse-battery",
            )
            .await,
        );
        let second = AdministratorService::new(
            crate::platform::testkit::administrator_fixture(
                "admin@example.test",
                "correct-horse-battery",
            )
            .await,
        );
        assert!(Arc::ptr_eq(&first.argon2_slots, &second.argon2_slots));
        let first_state = first.store().authentication_state().await.unwrap();
        let second_state = second.store().authentication_state().await.unwrap();
        assert!(!Arc::ptr_eq(&first_state, &second_state));
        for _ in 0..LOGIN_ATTEMPTS_MAX {
            first_state.admit_login_attempt().unwrap();
        }
        assert!(matches!(
            first_state.admit_login_attempt(),
            Err(AuthenticationStateError::LoginAttemptsExceeded { .. })
        ));
        assert_eq!(second_state.admit_login_attempt(), Ok(()));
    }

    #[test]
    fn audit_input_is_bounded_before_json_parsing_and_uses_canonical_request_ids() {
        let mut event = SecurityAuditEvent {
            event_id: Identifier::new("event-1").unwrap(),
            action: SecurityAction::LoginSucceeded,
            outcome: AuditOutcome::Success,
            actor_administrator_id: None,
            subject_digest: None,
            request_id: Some("valid-request".into()),
            detail_json: "{}".into(),
            occurred_at_micros: 1,
        };
        assert!(event.validate().is_ok());
        event.detail_json = format!(
            "{{\"padding\":\"{}\"}}",
            "x".repeat(AUDIT_DETAILS_MAX_BYTES)
        );
        assert!(event.validate().is_err());
        event.detail_json = "{}".into();
        event.request_id = Some("invalid\nrequest".into());
        assert!(event.validate().is_err());
    }
}
