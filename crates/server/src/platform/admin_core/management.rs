use super::*;

/// The authorization snapshot must be revalidated by the store in the same
/// transaction as the mutation, after any password hashing work has finished.
#[derive(Clone, Debug)]
pub struct AdministratorManagementContext {
    pub identity: AuthenticatedIdentity,
    pub request_id: Option<String>,
    pub now_micros: u64,
}

impl AdministratorManagementContext {
    pub fn validate(&self) -> Result<(), Error> {
        require_persistable_time(self.now_micros)?;
        if let Some(id) = &self.request_id {
            crate::platform::contracts::RequestId::new(id.clone())
                .map_err(|_| Error::InvalidRequestId)?;
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ManagementError {
    #[error("administrator authorization is no longer valid")]
    Unauthorized,
    #[error("administrator already exists or cannot be changed in this state")]
    Conflict,
    #[error("administrator input is invalid")]
    InvalidInput,
    #[error("current administrator password is incorrect")]
    InvalidCurrentPassword,
    #[error("administrator password work is unavailable")]
    Busy,
    #[error("administrator storage failed: {0}")]
    Store(DatabaseError),
}

impl AdministratorService {
    /// Check the old password before preparing a replacement. No password
    /// work holds a writer lock. The write repeats authorization atomically.
    pub async fn update_own_account(
        &self,
        context: &AdministratorManagementContext,
        username: &str,
        current_password: &str,
        new_password: Option<&str>,
    ) -> Result<(), ManagementError> {
        use crate::platform::admin_auth as auth;
        use ManagementError::{Busy, InvalidCurrentPassword, InvalidInput, Store, Unauthorized};
        context.validate().map_err(|_| InvalidInput)?;
        auth::require_canonical_administrator_username(username).map_err(|_| InvalidInput)?;
        if current_password.len() > auth::PASSWORD_MAX_BYTES {
            return Err(InvalidInput);
        }
        let current = self
            .store
            .administrator_by_username(&context.identity.username)
            .await
            .map_err(Store)?
            .filter(|record| {
                record.active && record.administrator_id == context.identity.administrator_id
            })
            .ok_or(Unauthorized)?;
        if !self
            .verify(current_password, &current.password_hash)
            .await
            .map_err(|_| Busy)?
        {
            return Err(InvalidCurrentPassword);
        }
        let hash = if let Some(password) = new_password {
            auth::validate_password(password).map_err(|_| InvalidInput)?;
            let password = password.to_owned();
            let encoded = self
                .credential_job(move || auth::hash_password(&password))
                .await
                .map_err(|_| Busy)?
                .map_err(|_| InvalidInput)?;
            Some(encoded)
        } else {
            None
        };
        self.store
            .update_own_credentials(context, username, &current.password_hash, hash.as_deref())
            .await
    }
}
