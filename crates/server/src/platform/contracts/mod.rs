//! Administrator request/response wire types used by Ana.
use crate::platform::admin_auth::{
    ADMINISTRATOR_USERNAME_MAX_BYTES, is_token_shape, require_canonical_administrator_username,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::Error as _,
    ser::{Error as _, SerializeStruct},
};
use thiserror::Error;

pub use crate::platform::error::{ErrorCode, ErrorEnvelope, RequestId};

pub const ADMINISTRATOR_ROLE: &str = "admin";

pub const ADMIN_LOGIN_PATH: &str = "/api/v1/auth/login";
pub const ADMIN_SESSION_PATH: &str = "/api/v1/auth/session";
pub const ADMIN_LOGOUT_PATH: &str = "/api/v1/auth/logout";

mod administrators;
pub use administrators::{ADMIN_ACCOUNT_PATH, ADMINISTRATORS_PATH, AdministratorAccountRequest};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AdministratorRole {
    #[serde(rename = "admin")]
    Admin,
}

#[derive(Clone, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdministratorLoginRequest {
    // These are deliberately bounded untrusted candidates, not persisted
    // identities or credentials. `platform::admin_auth` owns canonical username
    // normalization and the one current password/hash policy at admission.
    #[serde(deserialize_with = "deserialize_administrator_username_candidate")]
    pub username: String,
    #[serde(deserialize_with = "deserialize_secret_text")]
    pub password: String,
}

impl std::fmt::Debug for AdministratorLoginRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdministratorLoginRequest")
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl Serialize for AdministratorLoginRequest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.validate().map_err(S::Error::custom)?;
        let mut state = serializer.serialize_struct("AdministratorLoginRequest", 2)?;
        state.serialize_field("username", &self.username)?;
        state.serialize_field("password", &self.password)?;
        state.end()
    }
}

impl AdministratorLoginRequest {
    pub fn validate(&self) -> Result<(), ValidationError> {
        validate_administrator_username_candidate(&self.username)?;
        validate_credential_text("password", &self.password, 1_024)
    }
}

#[derive(Clone, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdministratorSession {
    #[serde(deserialize_with = "deserialize_authenticated_true")]
    pub authenticated: bool,
    #[serde(deserialize_with = "deserialize_identifier")]
    pub user_id: String,
    #[serde(deserialize_with = "deserialize_canonical_administrator_username")]
    pub username: String,
    pub role: AdministratorRole,
    #[serde(deserialize_with = "deserialize_authentication_token")]
    pub csrf_token: String,
}

impl std::fmt::Debug for AdministratorSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AdministratorSession")
            .field("authenticated", &self.authenticated)
            .field("user_id", &self.user_id)
            .field("username", &self.username)
            .field("role", &self.role)
            .field("csrf_token", &"[REDACTED]")
            .finish()
    }
}

impl Serialize for AdministratorSession {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.validate().map_err(S::Error::custom)?;
        let mut state = serializer.serialize_struct("AdministratorSession", 5)?;
        state.serialize_field("authenticated", &true)?;
        state.serialize_field("user_id", &self.user_id)?;
        state.serialize_field("username", &self.username)?;
        state.serialize_field("role", &self.role)?;
        state.serialize_field("csrf_token", &self.csrf_token)?;
        state.end()
    }
}

impl AdministratorSession {
    pub fn new(
        user_id: impl Into<String>,
        username: impl Into<String>,
        csrf_token: impl Into<String>,
    ) -> Result<Self, ValidationError> {
        let value = Self {
            authenticated: true,
            user_id: user_id.into(),
            username: username.into(),
            role: AdministratorRole::Admin,
            csrf_token: csrf_token.into(),
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if !self.authenticated {
            return Err(ValidationError::NotAuthenticated);
        }
        validate_identifier("user_id", &self.user_id)?;
        require_canonical_administrator_username(&self.username)
            .map_err(|_| ValidationError::InvalidAdministratorUsername)?;
        if !is_token_shape(&self.csrf_token) {
            return Err(ValidationError::InvalidAuthenticationToken {
                field: "csrf_token",
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ValidationError {
    #[error("{field} must contain 1 to 128 ASCII letters, digits, '.', '_', ':' or '-'")]
    InvalidIdentifier { field: &'static str },
    #[error("authenticated must be true in an administrator session")]
    NotAuthenticated,
    #[error("administrator session username must use the canonical current administrator identity")]
    InvalidAdministratorUsername,
    #[error(
        "administrator login username must contain 1 to {ADMINISTRATOR_USERNAME_MAX_BYTES} non-control ASCII bytes"
    )]
    InvalidAdministratorUsernameCandidate,
    #[error("{field} must be one current 256-bit unpadded base64url authentication token")]
    InvalidAuthenticationToken { field: &'static str },
    #[error("{field} must contain 1 to {maximum} non-control Unicode code points")]
    InvalidCredentialText { field: &'static str, maximum: usize },
}

fn validate_identifier(field: &'static str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return Err(ValidationError::InvalidIdentifier { field });
    }
    Ok(())
}

fn validate_credential_text(
    field: &'static str,
    value: &str,
    maximum: usize,
) -> Result<(), ValidationError> {
    let mut length = 0usize;
    for character in value.chars() {
        if character.is_ascii_control() {
            return Err(ValidationError::InvalidCredentialText { field, maximum });
        }
        length += 1;
        if length > maximum {
            return Err(ValidationError::InvalidCredentialText { field, maximum });
        }
    }
    if length == 0 {
        return Err(ValidationError::InvalidCredentialText { field, maximum });
    }
    Ok(())
}

fn validate_administrator_username_candidate(value: &str) -> Result<(), ValidationError> {
    if value.is_empty()
        || value.len() > ADMINISTRATOR_USERNAME_MAX_BYTES
        || !value.is_ascii()
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(ValidationError::InvalidAdministratorUsernameCandidate);
    }
    Ok(())
}

fn deserialize_identifier<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    validate_identifier("identifier", &value).map_err(D::Error::custom)?;
    Ok(value)
}

fn deserialize_authenticated_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let value = bool::deserialize(deserializer)?;
    if !value {
        return Err(D::Error::custom(ValidationError::NotAuthenticated));
    }
    Ok(value)
}

fn deserialize_administrator_username_candidate<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    validate_administrator_username_candidate(&value).map_err(D::Error::custom)?;
    Ok(value)
}

fn deserialize_canonical_administrator_username<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    require_canonical_administrator_username(&value)
        .map_err(|_| D::Error::custom(ValidationError::InvalidAdministratorUsername))?;
    Ok(value)
}

fn deserialize_authentication_token<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    if !is_token_shape(&value) {
        return Err(D::Error::custom(
            ValidationError::InvalidAuthenticationToken {
                field: "authentication token",
            },
        ));
    }
    Ok(value)
}

fn deserialize_secret_text<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    validate_credential_text("secret", &value, 1_024).map_err(D::Error::custom)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn administrator_debug_does_not_log_password_or_csrf_credentials() {
        let login = AdministratorLoginRequest {
            username: "admin@example.test".into(),
            password: "DO_NOT_LOG_PASSWORD".into(),
        };
        assert!(!format!("{login:?}").contains("DO_NOT_LOG_PASSWORD"));
        let token = "A".repeat(43);
        let session = AdministratorSession::new("admin-1", "admin@example.test", &token).unwrap();
        assert!(!format!("{session:?}").contains(&token));
        assert!(format!("{session:?}").contains("[REDACTED]"));
    }

    const ERROR_FIXTURES: &str = include_str!("../fixtures/error-envelope.fixtures.json");
    const ADMIN_AUTH_FIXTURES: &str = include_str!("../fixtures/administrator-auth.fixtures.json");
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FixtureSet {
        valid: Vec<Value>,
        invalid: Vec<Value>,
    }

    #[test]
    fn error_envelope_matches_every_shared_fixture() {
        assert_fixtures(ERROR_FIXTURES, |bytes| {
            serde_json::from_slice::<ErrorEnvelope>(bytes)
        });
    }

    #[test]
    fn administrator_auth_matches_every_shared_fixture() {
        let fixtures: FixtureSet =
            serde_json::from_str(ADMIN_AUTH_FIXTURES).expect("fixture JSON is valid");
        for (index, value) in fixtures.valid.into_iter().enumerate() {
            let accepted = serde_json::from_value::<AdministratorLoginRequest>(value.clone())
                .is_ok()
                || serde_json::from_value::<AdministratorSession>(value).is_ok();
            assert!(accepted, "rejected valid administrator fixture {index}");
        }
        for (index, value) in fixtures.invalid.into_iter().enumerate() {
            let accepted = serde_json::from_value::<AdministratorLoginRequest>(value.clone())
                .is_ok()
                || serde_json::from_value::<AdministratorSession>(value).is_ok();
            assert!(!accepted, "accepted invalid administrator fixture {index}");
        }
    }

    #[test]
    fn administrator_session_cannot_serialize_an_invalid_public_value() {
        let mut session = AdministratorSession::new(
            "018f1f4b-7a5d-7b5f-8d31-123456789abc",
            "admin@example.test",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&session).unwrap()["role"],
            json!(ADMINISTRATOR_ROLE)
        );

        session.authenticated = false;
        assert!(serde_json::to_value(&session).is_err());

        session.authenticated = true;
        session.username = "Admin@example.test".to_owned();
        assert!(serde_json::to_value(&session).is_err());

        session.username = "admin@example.test".to_owned();
        session.csrf_token = "noncanonical-token-shape".to_owned();
        assert!(serde_json::to_value(&session).is_err());
    }

    #[test]
    fn administrator_login_cannot_serialize_an_invalid_public_value() {
        let mut login = AdministratorLoginRequest {
            username: " Admin ".to_owned(),
            password: "bounded wire candidate".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&login).unwrap(),
            json!({
                "username": " Admin ",
                "password": "bounded wire candidate"
            })
        );

        login.username = "管理员".to_owned();
        assert!(serde_json::to_value(&login).is_err());

        login.username = "admin".to_owned();
        login.password.clear();
        assert!(serde_json::to_value(&login).is_err());
    }

    fn assert_fixtures<T, E>(fixtures: &str, parse: impl Fn(&[u8]) -> Result<T, E>)
    where
        E: std::fmt::Display,
    {
        let fixtures: FixtureSet = serde_json::from_str(fixtures).expect("fixture JSON is valid");
        for (index, value) in fixtures.valid.into_iter().enumerate() {
            let bytes = serde_json::to_vec(&value).expect("fixture value serializes");
            if let Err(error) = parse(&bytes) {
                panic!("rejected valid shared fixture {index}: {error}");
            }
        }
        for (index, value) in fixtures.invalid.into_iter().enumerate() {
            let bytes = serde_json::to_vec(&value).expect("fixture value serializes");
            assert!(
                parse(&bytes).is_err(),
                "accepted invalid shared fixture {index}"
            );
        }
    }
}
