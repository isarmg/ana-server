//! SQLite fixtures with explicit creation and pool limits. Not part of the
//! runtime open path or available to the installed binary.
use super::*;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::{path::Path, time::Duration};

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
/// Pool settings used by the database and authentication fixtures.
///
/// Durability and correctness PRAGMAs are not configurable: every connection
/// uses WAL, foreign keys, a five-second busy timeout and FULL synchronous.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolOptions {
    max_connections: u32,
    min_connections: u32,
    acquire_timeout: Duration,
    connection_limits: Option<ConnectionLimits>,
}

impl PoolOptions {
    pub const fn new(max_connections: u32) -> Self {
        Self {
            max_connections,
            min_connections: 0,
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
            connection_limits: None,
        }
    }

    pub const fn with_min_connections(mut self, min_connections: u32) -> Self {
        self.min_connections = min_connections;
        self
    }

    pub const fn with_acquire_timeout(mut self, acquire_timeout: Duration) -> Self {
        self.acquire_timeout = acquire_timeout;
        self
    }

    /// Apply native limits before product statements on every new connection,
    /// including connections replacing closed or failed pool members.
    pub const fn with_connection_limits(mut self, limits: ConnectionLimits) -> Self {
        self.connection_limits = Some(limits);
        self
    }

    pub const fn max_connections(&self) -> u32 {
        self.max_connections
    }

    pub const fn min_connections(&self) -> u32 {
        self.min_connections
    }

    pub const fn acquire_timeout(&self) -> Duration {
        self.acquire_timeout
    }

    pub fn validate(&self) -> Result<(), PoolOptionsError> {
        if self.max_connections == 0 {
            return Err(PoolOptionsError::ZeroMaxConnections);
        }
        if self.min_connections > self.max_connections {
            return Err(PoolOptionsError::MinConnectionsExceedMax {
                min_connections: self.min_connections,
                max_connections: self.max_connections,
            });
        }
        if self.acquire_timeout.is_zero() {
            return Err(PoolOptionsError::ZeroAcquireTimeout);
        }
        if let Some(limits) = self.connection_limits {
            limits
                .validate()
                .map_err(|_| PoolOptionsError::InvalidConnectionLimits)?;
        }
        Ok(())
    }
}

impl Default for PoolOptions {
    fn default() -> Self {
        Self::new(10)
    }
}

/// Open an existing SQLite file. This operation never asks SQLite to create a
/// missing file and reports an initially missing path as a typed error.
pub async fn open_existing(
    database_path: impl AsRef<Path>,
    options: PoolOptions,
) -> Result<SqlitePool, Error> {
    options.validate()?;
    let database_path = database_path.as_ref();
    match database_path.try_exists() {
        Ok(true) => {}
        Ok(false) => {
            return Err(Error::DatabaseDoesNotExist {
                path: database_path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(Error::InspectDatabase {
                path: database_path.to_path_buf(),
                source,
            });
        }
    }
    connect(database_path, false, options).await
}

/// Open a SQLite file, explicitly allowing SQLite to create it when missing.
/// This is not a schema initializer and may also open an already-existing file.
pub async fn create_if_missing(
    database_path: impl AsRef<Path>,
    options: PoolOptions,
) -> Result<SqlitePool, Error> {
    options.validate()?;
    connect(database_path.as_ref(), true, options).await
}

async fn connect(
    database_path: &Path,
    create_if_missing: bool,
    options: PoolOptions,
) -> Result<SqlitePool, Error> {
    let connect_options = SqliteConnectOptions::new()
        .filename(database_path)
        .create_if_missing(create_if_missing)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
        .synchronous(SqliteSynchronous::Full);
    let pool = SqlitePoolOptions::new()
        .max_connections(options.max_connections)
        .min_connections(options.min_connections)
        .acquire_timeout(options.acquire_timeout)
        .after_connect(move |connection, _| {
            Box::pin(async move {
                if let Some(limits) = options.connection_limits {
                    apply_connection_limits(connection, limits)
                        .await
                        .map_err(|error| sqlx::Error::Io(io::Error::other(error)))?;
                }
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .map_err(pool_connect_error)?;
    Ok(pool)
}

pub(super) fn pool_connect_error(error: sqlx::Error) -> Error {
    if let sqlx::Error::Io(source) = error {
        let kind = source.kind();
        if let Some(inner) = source.into_inner() {
            return match inner.downcast::<ConnectionLimitError>() {
                Ok(error) => Error::ConnectionLimits(*error),
                Err(inner) => Error::Sqlx(sqlx::Error::Io(io::Error::new(kind, inner))),
            };
        }
        return Error::Sqlx(sqlx::Error::Io(io::Error::from(kind)));
    }
    Error::Sqlx(error)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum PoolOptionsError {
    #[error("max_connections must be greater than zero")]
    ZeroMaxConnections,
    #[error(
        "min_connections ({min_connections}) must not exceed max_connections ({max_connections})"
    )]
    MinConnectionsExceedMax {
        min_connections: u32,
        max_connections: u32,
    },
    #[error("acquire_timeout must be greater than zero")]
    ZeroAcquireTimeout,
    #[error("connection limits are outside the supported bounds")]
    InvalidConnectionLimits,
}
